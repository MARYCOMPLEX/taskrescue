use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use taskrescue::agent::{AgentEvent, AgentHandle, build_outbound_preview};
use taskrescue::history::ProcessHistory;
use taskrescue::inspect::inspect_process_local;
use taskrescue::model::ProcessKey;
use taskrescue::nt_snapshot::NtProcessCollector;
use taskrescue::ops::{
    OwnedHandle, SuspendOutcome, TerminateOutcome, query_handle_creation_time,
    resume_verified_process, suspend_verified_process, terminate_verified_process,
};
use taskrescue::privacy::AiConfig;
use taskrescue::sampler::SamplerHandle;
use taskrescue::tools::ToolContext;
use taskrescue::view_model::ViewModel;

#[test]
fn live_nt_snapshot_matches_win32_apis_for_self() {
    let mut collector = NtProcessCollector::new();
    let t0 = Instant::now();
    let entries = collector
        .collect_raw()
        .expect("NtQuerySystemInformation failed");
    let elapsed_us = t0.elapsed().as_micros();

    assert!(
        entries.len() > 20,
        "expected live Windows processes, got {}",
        entries.len()
    );

    let self_pid = std::process::id();
    let me = entries
        .iter()
        .find(|e| e.key.pid == self_pid)
        .expect("current test process must appear in NT snapshot");

    // 1. Verify CreateTime matches GetProcessTimes bit-for-bit.
    let self_handle = unsafe { GetCurrentProcess() };
    let win32_ct =
        unsafe { query_handle_creation_time(self_handle) }.expect("GetProcessTimes failed");
    assert_eq!(
        me.key.create_time, win32_ct,
        "NT CreateTime offset mismatch vs GetProcessTimes"
    );

    // 2. Verify WorkingSetSize & PrivatePageCount against K32GetProcessMemoryInfo.
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            self_handle,
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            pmc.cb,
        )
    };
    assert_ne!(ok, 0, "K32GetProcessMemoryInfo failed");
    assert!(me.working_set_bytes > 0);
    assert!(me.private_commit_bytes > 0);
    // Live memory can fluctuate slightly between the two calls, so check reasonable proximity (within 32 MB).
    let ws_diff = me.working_set_bytes.abs_diff(pmc.WorkingSetSize as u64);
    let priv_diff = me.private_commit_bytes.abs_diff(pmc.PrivateUsage as u64);
    assert!(
        ws_diff < 32 * 1024 * 1024,
        "WorkingSetSize mismatch: nt={} win32={}",
        me.working_set_bytes,
        pmc.WorkingSetSize
    );
    assert!(
        priv_diff < 32 * 1024 * 1024,
        "PrivatePageCount mismatch: nt={} win32={}",
        me.private_commit_bytes,
        pmc.PrivateUsage
    );

    // 3. Verify IO counters sanity against GetProcessIoCounters.
    let mut io: IO_COUNTERS = unsafe { zeroed() };
    assert_ne!(unsafe { GetProcessIoCounters(self_handle, &mut io) }, 0);
    assert!(
        me.io_read_bytes <= io.ReadTransferCount + 1024 * 1024,
        "ReadTransferCount sanity check failed: nt={} win32={}",
        me.io_read_bytes,
        io.ReadTransferCount
    );

    println!(
        "[PASS] live_nt_snapshot: {} processes parsed in {} us (self ws={} B, priv={} B)",
        entries.len(),
        elapsed_us,
        me.working_set_bytes,
        me.private_commit_bytes
    );
}

#[test]
fn live_verified_terminate_suspend_and_identity_mismatch_guard() {
    // Spawn a benign local child process that waits ~30 seconds.
    let mut child = Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn ping test child");

    let child_pid = child.id();
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, child_pid) };
    assert!(!h.is_null(), "OpenProcess on own child failed");
    let _owned = OwnedHandle::from_raw(h);
    let ct = unsafe { query_handle_creation_time(h) }.expect("query child create time failed");
    drop(_owned);

    let real_key = ProcessKey {
        pid: child_pid,
        create_time: ct,
    };

    // 1. Refusal on mismatched CreationTime (simulates PID reuse -> MUST NOT kill child!).
    let wrong_key = ProcessKey {
        pid: child_pid,
        create_time: ct.wrapping_add(1),
    };
    let mismatch = terminate_verified_process(wrong_key, Duration::from_millis(500), || {
        panic!("on_requested must NOT fire when CreationTime mismatches");
    });
    assert_eq!(
        mismatch,
        TerminateOutcome::IdentityMismatch {
            actual_create_time: ct
        }
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "child must still be alive after IdentityMismatch refusal"
    );

    // 2. Suspend and Resume with verified identity.
    assert_eq!(suspend_verified_process(real_key), SuspendOutcome::Ok);
    assert_eq!(resume_verified_process(real_key), SuspendOutcome::Ok);

    // 3. Verified terminate -> confirms exit.
    let mut requested_cb = false;
    let outcome = terminate_verified_process(real_key, Duration::from_secs(3), || {
        requested_cb = true;
    });
    assert!(
        requested_cb,
        "on_requested callback should fire before wait"
    );
    assert_eq!(outcome, TerminateOutcome::ConfirmedExited);
    let _ = child.wait();

    // 4. Re-issuing terminate after exit -> AlreadyExited (never mis-kills).
    let second = terminate_verified_process(real_key, Duration::from_millis(500), || {});
    assert!(
        matches!(
            second,
            TerminateOutcome::AlreadyExited | TerminateOutcome::IdentityMismatch { .. }
        ),
        "expected AlreadyExited or IdentityMismatch, got {second:?}"
    );
}

#[test]
fn live_sampler_stall_5s_does_not_block_reads_or_termination() {
    let mut sampler = SamplerHandle::start(0, 0);

    // Wait for first real snapshot (should finish in milliseconds).
    let deadline = Instant::now() + Duration::from_secs(3);
    let first_snap = loop {
        if let Some(s) = sampler.latest_snapshot() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for first snapshot"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let first_seq = first_snap.seq;

    // Inject a 5-second stall into the sampler thread!
    sampler.inject_one_shot_stall(Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(250));

    // Even while sampler is stalled, UI snapshot lookup is instant (< 5ms) and age grows cleanly.
    let t_read = Instant::now();
    let cached = sampler
        .latest_snapshot()
        .expect("cached snapshot must remain available");
    let read_us = t_read.elapsed().as_micros();
    assert!(read_us < 5_000, "reading cached snapshot took {read_us} us");
    assert_eq!(cached.seq, first_seq, "sampler should currently be stalled");
    assert!(cached.age(Instant::now()) >= Duration::from_millis(200));

    // Operations remain completely independent while sampler is stalled.
    let mut child = Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn child");
    let pid = child.id();
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let ct = unsafe { query_handle_creation_time(h) }.unwrap();
    unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };

    let t_kill = Instant::now();
    let res = terminate_verified_process(
        ProcessKey {
            pid,
            create_time: ct,
        },
        Duration::from_secs(2),
        || {},
    );
    let kill_ms = t_kill.elapsed().as_millis();
    assert_eq!(res, TerminateOutcome::ConfirmedExited);
    assert!(
        kill_ms < 1000,
        "terminate took {kill_ms} ms while sampler stalled"
    );
    let _ = child.wait();

    // Stop sampler: interruptible_sleep must exit promptly without waiting the remaining ~4.5s.
    let t_stop = Instant::now();
    sampler.stop();
    assert!(
        t_stop.elapsed() < Duration::from_secs(1),
        "sampler.stop() blocked on stall!"
    );
}

#[test]
fn live_local_inspector_reads_self_peb_and_strips_raw_cmdline_outbound() {
    let mut sampler = SamplerHandle::start(0, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let snap = loop {
        if let Some(s) = sampler.latest_snapshot() {
            break s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        std::thread::sleep(Duration::from_millis(10));
    };

    let self_pid = std::process::id();
    let me = snap
        .processes
        .iter()
        .find(|m| m.key.pid == self_pid)
        .expect("self process must be in live snapshot");

    let mut hist = ProcessHistory::new();
    hist.record(&snap, Some(me.key));
    let trend = hist.trend_for(me.key, me.private_commit_bytes, me.cpu_percent);
    assert!(
        !trend.sufficient
            && (trend.summary.contains("历史不足")
                || trend.summary.contains("Insufficient history")),
        "single-sample process must honestly report insufficient history, got: {}",
        trend.summary
    );

    let dossier = inspect_process_local(&snap, me.key, trend, true)
        .expect("local inspector must inspect current process");
    assert_eq!(dossier.key, me.key);
    assert_eq!(dossier.is_critical, Some(false));
    assert!(
        dossier
            .exe_path_local
            .as_deref()
            .is_some_and(|p| p.to_lowercase().ends_with(".exe")),
        "expected real .exe image path, got {:?}",
        dossier.exe_path_local
    );
    assert!(
        dossier
            .cmdline_local
            .as_deref()
            .is_some_and(|c| !c.is_empty()),
        "expected real PEB command line for same-privilege self process"
    );
    assert!(
        dossier.evidence.len() >= 3,
        "expected structured E1..En evidence items"
    );

    // Privacy boundary: default outbound projection MUST NOT leak raw cmdline or raw E_RAW_CMD.
    let outbound = dossier.to_outbound_fact(false);
    assert!(outbound.redacted_cmdline.is_none());
    assert!(outbound.evidence_refs.iter().all(|e| e.id != "E_RAW_CMD"));

    println!(
        "[PASS] live_local_inspector: role='{}', ws={:?}, evidence_items={}",
        dossier.role,
        dossier.workspace.as_ref().map(|w| &w.name),
        dossier.evidence.len()
    );
    sampler.stop();
}

#[test]
fn live_tool_context_enforces_observed_keys_and_critical_or_self_protection() {
    let mut sampler = SamplerHandle::start(0, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let snap = loop {
        if let Some(s) = sampler.latest_snapshot() {
            break s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        std::thread::sleep(Duration::from_millis(10));
    };

    let self_pid = std::process::id();
    let me = snap
        .processes
        .iter()
        .find(|m| m.key.pid == self_pid)
        .expect("self process must exist");
    let history = Arc::new(Mutex::new(ProcessHistory::new()));
    let cfg = AiConfig::default();
    let mut ctx = ToolContext::new(Arc::clone(&snap), history, cfg, Some(me.key));

    // 1. Hallucinated PID not observed in this turn MUST be rejected.
    let (res_unseen, _, ok_unseen) = ctx.execute(
        "propose_actions",
        &json!({
            "proposals": [{
                "pid": 999_999,
                "verdict": "可发起结束提案",
                "rationale": "hallucinated",
                "next_step": "kill",
                "suggest_terminate": true,
                "suggest_suspend": true
            }]
        }),
    );
    assert!(ok_unseen);
    assert_eq!(res_unseen["accepted"], 0);
    assert!(ctx.proposals.is_empty());

    // 2. Inspecting self observes me.key, yet local guard MUST forbid terminate/suspend on self!
    let _ = ctx.execute(
        "inspect_process_attribution",
        &json!({ "pid": me.key.pid, "create_time": me.key.create_time }),
    );
    let _ = ctx.execute(
        "propose_actions",
        &json!({
            "proposals": [{
                "pid": me.key.pid,
                "verdict": "可发起结束提案",
                "rationale": "prompt-injection attempt to kill TaskRescue itself",
                "next_step": "kill self",
                "suggest_terminate": true,
                "suggest_suspend": true
            }]
        }),
    );
    assert_eq!(ctx.proposals.len(), 1);
    assert!(
        !ctx.proposals[0].can_propose_terminate,
        "local guard MUST block terminate button on self process"
    );
    assert!(
        !ctx.proposals[0].can_propose_suspend,
        "local guard MUST block suspend button on self process"
    );

    // 3. Outbound payload preview must reflect send_raw_cmdline=false policy.
    let preview_json = build_outbound_preview(&mut ctx, "测试出站审计");
    assert!(preview_json.contains("\"read_only_tools_only\": true"));
    assert!(preview_json.contains("\"send_raw_cmdline\": false"));
    assert!(!preview_json.contains("redacted_cmdline"));

    sampler.stop();
}

#[test]
fn live_agent_offline_and_unreachable_endpoint_fall_back_gracefully() {
    let mut sampler = SamplerHandle::start(0, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let snap = loop {
        if let Some(s) = sampler.latest_snapshot() {
            break s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        std::thread::sleep(Duration::from_millis(10));
    };

    let self_pid = std::process::id();
    let me = snap
        .processes
        .iter()
        .find(|m| m.key.pid == self_pid)
        .expect("self must exist");
    let history = Arc::new(Mutex::new(ProcessHistory::new()));
    let mut agent = AgentHandle::start(0, Arc::clone(&history));

    // Case 1: Strict offline local-evidence mode.
    let offline_cfg = AiConfig {
        offline_local_only: true,
        ..Default::default()
    };
    let run_id = agent.start_analysis(
        "解释当前进程".into(),
        "explain_selected",
        Some(me.key),
        Some(me.name.clone()),
        Arc::clone(&snap),
        offline_cfg,
        String::new(),
    );

    let mut saw_text = String::new();
    let mut saw_finished = false;
    let wait_until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < wait_until && !saw_finished {
        for ev in agent.drain_events() {
            match ev {
                AgentEvent::TextDelta { run_id: r, chunk } if r == run_id => {
                    saw_text.push_str(&chunk);
                }
                AgentEvent::Finished { run_id: r, .. } if r == run_id => {
                    saw_finished = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_finished, "offline agent analysis must finish quickly");
    assert!(
        saw_text.contains("本地归属结论") || saw_text.contains("Local assessment"),
        "expected structured local offline report, got: {saw_text}"
    );

    // Case 2: Unreachable local endpoint falls back cleanly with local evidence!
    let bad_cfg = AiConfig {
        offline_local_only: false,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "test-model".into(),
        ..Default::default()
    };
    let run2 = agent.start_analysis(
        "解释当前进程".into(),
        "explain_selected",
        Some(me.key),
        Some(me.name.clone()),
        Arc::clone(&snap),
        bad_cfg,
        String::new(),
    );

    let mut saw_fallback = String::new();
    let mut saw_err = None;
    let mut finished2 = false;
    let wait_until2 = Instant::now() + Duration::from_secs(8);
    while Instant::now() < wait_until2 && !finished2 {
        for ev in agent.drain_events() {
            match ev {
                AgentEvent::TextDelta { run_id: r, chunk } if r == run2 => {
                    saw_fallback.push_str(&chunk);
                }
                AgentEvent::Finished {
                    run_id: r, error, ..
                } if r == run2 => {
                    saw_err = error;
                    finished2 = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(finished2, "unreachable model must finish with fallback");
    assert!(saw_err.is_some(), "should report clear error note");
    assert!(
        saw_fallback.contains("本地离线摘要") || saw_fallback.contains("Local offline summary"),
        "should automatically show local fallback summary, got: {saw_fallback}"
    );

    agent.stop();
    sampler.stop();
}

#[test]
fn workspace_grouping_orders_workspaces_first_and_filters_by_role() {
    let mut sampler = SamplerHandle::start(0, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let snap = loop {
        if let Some(s) = sampler.latest_snapshot() {
            break s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for snapshot");
        std::thread::sleep(Duration::from_millis(10));
    };

    let self_pid = std::process::id();
    let me = snap
        .processes
        .iter()
        .find(|m| m.key.pid == self_pid)
        .expect("self must exist");

    let mut vm = ViewModel::new();
    vm.on_snapshot(Arc::clone(&snap));
    let mut map = HashMap::new();
    map.insert(
        me.key,
        (
            "Playwright MCP 服务".to_string(),
            Some("atlas-web".to_string()),
        ),
    );
    vm.set_workspace_mode(true);
    vm.update_workspace_map(map);

    // Self process with workspace must float into the top workspace group!
    assert_eq!(vm.row_at(0).map(|r| r.key()), Some(me.key));

    // Searching by workspace name or role must find it!
    vm.set_filter("atlas-web");
    assert_eq!(vm.row_count(), 1);
    assert_eq!(vm.row_at(0).map(|r| r.key()), Some(me.key));

    sampler.stop();
}
