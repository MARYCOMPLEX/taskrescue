use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::net::Ipv4Addr;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use serde::Serialize;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HWND, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    IsProcessCritical, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    QueryFullProcessImageNameW,
};

use crate::history::ProcessTrend;
use crate::i18n::{is_zh, tr};
use crate::model::{
    ProcessKey, ProcessMetrics, ProcessSnapshot, format_bytes, format_cpu, to_wide,
};
use crate::ops::{OwnedHandle, query_handle_creation_time};
use crate::privacy::redact_sensitive_text;

const AF_INET: u32 = 2;
const MIB_TCP_STATE_LISTEN: u32 = 2;
const MIB_TCP_STATE_ESTAB: u32 = 5;
const PROCESS_BASIC_INFORMATION_CLASS: u32 = 0;
const MAX_PEB_STR_BYTES: usize = 8192;

type NtQueryInformationProcessFn = unsafe extern "system" fn(
    process_handle: HANDLE,
    process_information_class: u32,
    process_information: *mut c_void,
    process_information_length: u32,
    return_length: *mut u32,
) -> i32;

fn get_nt_query_info_process() -> Option<NtQueryInformationProcessFn> {
    static FN: OnceLock<Option<NtQueryInformationProcessFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let module = GetModuleHandleW(to_wide("ntdll.dll").as_ptr());
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, c"NtQueryInformationProcess".as_ptr().cast())
            .map(|p| std::mem::transmute::<_, NtQueryInformationProcessFn>(p))
    })
}

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: isize,
    peb_base_address: usize,
    affinity_mask: usize,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct RemoteUnicodeString {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum EvidenceStatus {
    Ok,
    AccessDenied,
    Unavailable,
}

#[derive(Clone, Debug, Serialize)]
pub struct EvidenceItem {
    pub id: String,
    pub label: String,
    pub value: String,
    pub source: String,
    pub status: EvidenceStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum LocalVerdict {
    Keep,
    CheckSessionFirst,
    CandidateForProposal,
}

impl LocalVerdict {
    pub fn label(&self) -> &'static str {
        match self {
            LocalVerdict::Keep => tr("建议保留", "Keep"),
            LocalVerdict::CheckSessionFirst => tr("先核对会话", "Verify Session"),
            LocalVerdict::CandidateForProposal => tr("可核验结束", "Review Stop"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TcpSummary {
    pub listening_ports: Vec<String>,
    pub established_count: usize,
    pub total_sockets: usize,
    pub status: EvidenceStatus,
}

impl TcpSummary {
    pub fn describe(&self) -> String {
        if self.status != EvidenceStatus::Ok {
            return tr("未采集网络连接", "Network unavailable").to_string();
        }
        if self.listening_ports.is_empty() && self.established_count == 0 {
            return tr(
                "无 TCP 监听或活动连接",
                "No TCP listeners or active connections",
            )
            .to_string();
        }
        let mut parts = Vec::new();
        if !self.listening_ports.is_empty() {
            let shown: Vec<&str> = self
                .listening_ports
                .iter()
                .take(4)
                .map(|s| s.as_str())
                .collect();
            if is_zh() {
                parts.push(format!("监听 {}", shown.join(", ")));
            } else {
                parts.push(format!("Listening {}", shown.join(", ")));
            }
        }
        if self.established_count > 0 {
            if is_zh() {
                parts.push(format!("{} 个活动 TCP 连接", self.established_count));
            } else {
                parts.push(format!("{} active TCP", self.established_count));
            }
        }
        parts.join(" · ")
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceGuess {
    pub name: String,
    pub confidence: String,
}

/// Complete local attribution & evidence dossier for one verified `(PID, CreationTime)` instance.
/// Raw command lines and full paths stay local; `to_outbound_fact()` builds the privacy-safe projection.
#[derive(Clone, Debug)]
pub struct ProcessDossier {
    pub key: ProcessKey,
    pub name: String,
    pub captured_at: Instant,
    pub role: String,
    pub category: String,
    pub role_source: String,
    pub workspace: Option<WorkspaceGuess>,
    pub parent_summary: String,
    pub parent_alive: bool,
    pub is_critical: Option<bool>,
    pub company_name: Option<String>,
    pub file_description: Option<String>,
    pub exe_path_local: Option<String>,
    pub cmdline_local: Option<String>,
    pub cwd_local: Option<String>,
    pub tcp: TcpSummary,
    pub trend: ProcessTrend,
    pub cpu_percent: Option<f32>,
    pub private_commit_bytes: u64,
    pub working_set_bytes: u64,
    pub io_bps: Option<u64>,
    pub verdict: LocalVerdict,
    pub session_note: String,
    pub reasons_for: Vec<String>,
    pub reasons_against: Vec<String>,
    pub missing_evidence: Vec<String>,
    pub evidence: Vec<EvidenceItem>,
}

/// Privacy-safe structured projection sent to remote/local LLMs.
/// By default contains ZERO raw command lines or full user paths unless explicitly opted-in.
#[derive(Clone, Debug, Serialize)]
pub struct OutboundProcessFact {
    pub pid: u32,
    pub create_time: u64,
    pub name: String,
    pub role: String,
    pub category: String,
    pub role_source: String,
    pub workspace: Option<WorkspaceGuess>,
    pub parent_summary: String,
    pub is_critical: Option<bool>,
    pub publisher: Option<String>,
    pub file_description: Option<String>,
    pub cpu_percent: Option<f32>,
    pub private_commit_bytes: u64,
    pub working_set_bytes: u64,
    pub io_bps: Option<u64>,
    pub tcp_summary: String,
    pub trend_summary: String,
    pub local_verdict: String,
    pub session_note: String,
    pub reasons_for_action: Vec<String>,
    pub reasons_against_action: Vec<String>,
    pub missing_evidence: Vec<String>,
    pub evidence_refs: Vec<EvidenceItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redacted_cmdline: Option<String>,
}

impl ProcessDossier {
    pub fn to_outbound_fact(&self, include_redacted_cmdline: bool) -> OutboundProcessFact {
        let safe_evidence: Vec<EvidenceItem> = self
            .evidence
            .iter()
            .filter(|e| include_redacted_cmdline || e.id != "E_RAW_CMD")
            .cloned()
            .collect();

        OutboundProcessFact {
            pid: self.key.pid,
            create_time: self.key.create_time,
            name: self.name.clone(),
            role: self.role.clone(),
            category: self.category.clone(),
            role_source: self.role_source.clone(),
            workspace: self.workspace.clone(),
            parent_summary: self.parent_summary.clone(),
            is_critical: self.is_critical,
            publisher: self.company_name.clone(),
            file_description: self.file_description.clone(),
            cpu_percent: self.cpu_percent,
            private_commit_bytes: self.private_commit_bytes,
            working_set_bytes: self.working_set_bytes,
            io_bps: self.io_bps,
            tcp_summary: self.tcp.describe(),
            trend_summary: self.trend.summary.clone(),
            local_verdict: self.verdict.label().to_string(),
            session_note: self.session_note.clone(),
            reasons_for_action: self.reasons_for.clone(),
            reasons_against_action: self.reasons_against.clone(),
            missing_evidence: self.missing_evidence.clone(),
            evidence_refs: safe_evidence,
            redacted_cmdline: if include_redacted_cmdline {
                self.cmdline_local
                    .as_deref()
                    .map(|c| truncate_str(&redact_sensitive_text(c), 260))
            } else {
                None
            },
        }
    }
}

/// Collect full verified local evidence and local attribution for a single process instance.
pub fn inspect_process_local(
    snap: &ProcessSnapshot,
    key: ProcessKey,
    trend: ProcessTrend,
    allow_extended: bool,
) -> Option<ProcessDossier> {
    let m = snap.get(key)?;
    let now = Instant::now();

    let mut exe_path: Option<String> = None;
    let mut cmdline: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut is_critical: Option<bool> = None;
    let mut company_name: Option<String> = None;
    let mut file_description: Option<String> = None;
    let mut path_status = EvidenceStatus::Unavailable;
    let mut cmd_status = EvidenceStatus::Unavailable;

    if allow_extended && key.pid != 0 && key.pid != 4 {
        // Step 1: Query image path + IsProcessCritical using PROCESS_QUERY_LIMITED_INFORMATION.
        let h_lim = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) };
        if !h_lim.is_null() {
            let owned = OwnedHandle::from_raw(h_lim);
            if unsafe { query_handle_creation_time(owned.raw()) }.ok() == Some(key.create_time) {
                exe_path = query_image_path(owned.raw());
                path_status = if exe_path.is_some() {
                    EvidenceStatus::Ok
                } else {
                    EvidenceStatus::Unavailable
                };
                let mut crit: i32 = 0;
                if unsafe { IsProcessCritical(owned.raw(), &mut crit) } != 0 {
                    is_critical = Some(crit != 0);
                }
            }
        } else if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            path_status = EvidenceStatus::AccessDenied;
        }

        // Step 2: Query PEB CommandLine & CurrentDirectory (succeeds for same-privilege user processes).
        let h_vm = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                0,
                key.pid,
            )
        };
        if !h_vm.is_null() {
            let owned = OwnedHandle::from_raw(h_vm);
            if unsafe { query_handle_creation_time(owned.raw()) }.ok() == Some(key.create_time) {
                let (cmd, dir) = read_remote_peb_strings(owned.raw());
                cmdline = cmd;
                cwd = dir;
                cmd_status = if cmdline.is_some() {
                    EvidenceStatus::Ok
                } else {
                    EvidenceStatus::Unavailable
                };
            }
        } else if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            cmd_status = EvidenceStatus::AccessDenied;
        }

        // Step 3: File version metadata (CompanyName / FileDescription).
        if let Some(ref p) = exe_path {
            let (co, desc) = read_file_version_info(p);
            company_name = co;
            file_description = desc;
        }
    } else if key.pid == 4 {
        is_critical = Some(true);
        company_name = Some("Microsoft Corporation".to_string());
        file_description = Some("NT Kernel & System".to_string());
    }

    // Step 4: TCP table filtered for this PID (fast single IpHelper call).
    let tcp = if allow_extended {
        query_tcp_for_pid(key.pid)
    } else {
        TcpSummary {
            listening_ports: Vec::new(),
            established_count: 0,
            total_sockets: 0,
            status: EvidenceStatus::Unavailable,
        }
    };

    // Step 5: Trusted parent chain check (validates child.create_time >= parent.create_time).
    let (parent_alive, parent_summary, parent_name_lower) = resolve_parent_status(snap, m);

    // Step 6: Local Attribution Classifier!
    let attr = classify_attribution(
        m,
        exe_path.as_deref(),
        cmdline.as_deref(),
        cwd.as_deref(),
        company_name.as_deref(),
        file_description.as_deref(),
        is_critical,
        parent_alive,
        parent_name_lower.as_deref(),
        &tcp,
        &trend,
    );

    // Step 7: Build numbered, auditable evidence items.
    let mut evidence = Vec::new();
    evidence.push(EvidenceItem {
        id: "E1".into(),
        label: "工具角色识别".into(),
        value: format!("{}（{}）", attr.role, attr.role_source),
        source: attr.role_source.clone(),
        status: EvidenceStatus::Ok,
    });
    evidence.push(EvidenceItem {
        id: "E2".into(),
        label: "工作区归属".into(),
        value: match &attr.workspace {
            Some(ws) => format!("{}（{}）", ws.name, ws.confidence),
            None => "未知（未从工作目录或启动参数中识别到项目名）".into(),
        },
        source: "本地路径/参数归属器".into(),
        status: if attr.workspace.is_some() {
            EvidenceStatus::Ok
        } else {
            EvidenceStatus::Unavailable
        },
    });
    evidence.push(EvidenceItem {
        id: "E3".into(),
        label: "父进程链".into(),
        value: parent_summary.clone(),
        source: "NT 快照 + 创建时间校验".into(),
        status: EvidenceStatus::Ok,
    });
    evidence.push(EvidenceItem {
        id: "E4".into(),
        label: "网络活动".into(),
        value: tcp.describe(),
        source: "GetExtendedTcpTable".into(),
        status: tcp.status.clone(),
    });
    evidence.push(EvidenceItem {
        id: "E5".into(),
        label: "资源趋势".into(),
        value: trend.summary.clone(),
        source: "本地稀疏采样历史".into(),
        status: if trend.sufficient {
            EvidenceStatus::Ok
        } else {
            EvidenceStatus::Unavailable
        },
    });
    if let Some(ref desc) = file_description {
        let pub_str = company_name
            .as_deref()
            .map(|c| format!("{desc} · {c}"))
            .unwrap_or_else(|| desc.clone());
        evidence.push(EvidenceItem {
            id: "E6".into(),
            label: "程序信息".into(),
            value: pub_str,
            source: "GetFileVersionInfoW".into(),
            status: EvidenceStatus::Ok,
        });
    } else if path_status == EvidenceStatus::AccessDenied
        || cmd_status == EvidenceStatus::AccessDenied
    {
        evidence.push(EvidenceItem {
            id: "E6".into(),
            label: "权限边界".into(),
            value: "普通权限无法读取该目标的完整路径或命令行（可能为管理员或受保护进程）".into(),
            source: "OpenProcess".into(),
            status: EvidenceStatus::AccessDenied,
        });
    }
    if let Some(ref cmd) = cmdline {
        evidence.push(EvidenceItem {
            id: "E_RAW_CMD".into(),
            label: "启动命令行（脱敏）".into(),
            value: truncate_str(&redact_sensitive_text(cmd), 220),
            source: "PEB ProcessParameters".into(),
            status: EvidenceStatus::Ok,
        });
    }

    Some(ProcessDossier {
        key,
        name: m.name.clone(),
        captured_at: now,
        role: attr.role,
        category: attr.category,
        role_source: attr.role_source,
        workspace: attr.workspace,
        parent_summary,
        parent_alive,
        is_critical,
        company_name,
        file_description,
        exe_path_local: exe_path,
        cmdline_local: cmdline,
        cwd_local: cwd,
        tcp,
        trend,
        cpu_percent: m.cpu_percent,
        private_commit_bytes: m.private_commit_bytes,
        working_set_bytes: m.working_set_bytes,
        io_bps: m.io_bps,
        verdict: attr.verdict,
        session_note: attr.session_note,
        reasons_for: attr.reasons_for,
        reasons_against: attr.reasons_against,
        missing_evidence: attr.missing_evidence,
        evidence,
    })
}

/// Fast lightweight workspace/role summary for Workspace-Grouped View & Same-Name comparison.
pub fn quick_workspace_group(
    snap: &ProcessSnapshot,
    allow_extended: bool,
) -> HashMap<ProcessKey, (String, Option<String>)> {
    let mut out = HashMap::new();
    // Only inspect dev/top processes to keep workspace grouping fast (< 25ms).
    let dev_names = [
        "node",
        "python",
        "rustc",
        "cargo",
        "code",
        "cursor",
        "zed",
        "chrome",
        "msedge",
        "pwsh",
        "powershell",
        "cmd",
        "ollama",
        "llama",
        "java",
        "go",
        "dotnet",
        "uv",
        "deno",
        "bun",
    ];
    let mut candidates: Vec<&ProcessMetrics> = snap
        .processes
        .iter()
        .filter(|m| {
            m.private_commit_bytes >= 150 * 1024 * 1024
                || m.cpu_percent.unwrap_or(0.0) >= 2.0
                || dev_names.iter().any(|d| m.name_lower.contains(d))
        })
        .collect();
    candidates.sort_by_key(|b| std::cmp::Reverse(b.private_commit_bytes));

    for m in candidates.into_iter().take(48) {
        let mut cmdline = None;
        let mut cwd = None;
        if allow_extended && m.key.pid != 0 && m.key.pid != 4 {
            let h = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                    0,
                    m.key.pid,
                )
            };
            if !h.is_null() {
                let owned = OwnedHandle::from_raw(h);
                if unsafe { query_handle_creation_time(owned.raw()) }.ok()
                    == Some(m.key.create_time)
                {
                    let (c, d) = read_remote_peb_strings(owned.raw());
                    cmdline = c;
                    cwd = d;
                }
            }
        }
        let ws = infer_workspace(cwd.as_deref(), cmdline.as_deref()).map(|w| w.name);
        let (role, _, _) = detect_role(&m.name_lower, cmdline.as_deref(), None, None, None);
        out.insert(m.key, (role, ws));
    }
    out
}

struct AttributionResult {
    role: String,
    category: String,
    role_source: String,
    workspace: Option<WorkspaceGuess>,
    verdict: LocalVerdict,
    session_note: String,
    reasons_for: Vec<String>,
    reasons_against: Vec<String>,
    missing_evidence: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn classify_attribution(
    m: &ProcessMetrics,
    exe_path: Option<&str>,
    cmdline: Option<&str>,
    cwd: Option<&str>,
    company: Option<&str>,
    file_desc: Option<&str>,
    is_critical: Option<bool>,
    parent_alive: bool,
    parent_name_lower: Option<&str>,
    tcp: &TcpSummary,
    trend: &ProcessTrend,
) -> AttributionResult {
    let (role, category, role_source) =
        detect_role(&m.name_lower, cmdline, exe_path, company, file_desc);
    let workspace = infer_workspace(cwd, cmdline);

    let mut reasons_for = Vec::new();
    let mut reasons_against = Vec::new();
    let mut missing_evidence = Vec::new();

    let is_sys = is_critical == Some(true)
        || m.key.pid == 4
        || matches!(category.as_str(), "系统核心" | "System Core")
        || exe_path
            .map(|p| p.to_lowercase().contains("\\windows\\system32\\"))
            .unwrap_or(false)
            && company
                .map(|c| c.to_lowercase().contains("microsoft"))
                .unwrap_or(false);

    let is_mcp = matches!(category.as_str(), "MCP 服务" | "MCP Server");
    let is_dev_server = matches!(category.as_str(), "开发服务器" | "Dev Server");
    let is_lsp = matches!(category.as_str(), "语言服务" | "Language Server");
    let is_ide = matches!(category.as_str(), "编辑器 / IDE" | "Editor / IDE");
    let is_compiler = matches!(category.as_str(), "构建编译" | "Build / Compiler");
    let cpu = m.cpu_percent.unwrap_or(0.0);
    let high_mem = m.private_commit_bytes >= 512 * 1024 * 1024;

    if is_sys {
        reasons_against
            .push("属于 Windows 系统核心或系统目录组件，终止可能导致界面异常或蓝屏".into());
    }
    if is_ide {
        reasons_against.push("编辑器或主工作区进程，结束会中断当前编辑与未保存文件".into());
    }
    if is_compiler && cpu >= 3.0 {
        reasons_against.push(format!(
            "正在活跃构建（当前 CPU {}），强行终止会中断编译",
            format_cpu(m.cpu_percent)
        ));
    }
    if tcp.established_count > 0 {
        reasons_against.push(format!(
            "当前仍有 {} 个活动 TCP 连接",
            tcp.established_count
        ));
    }
    if !tcp.listening_ports.is_empty() && is_dev_server {
        reasons_against.push(format!(
            "正在提供本地开发端口服务（{}），建议优先从原终端停止",
            tcp.listening_ports.join(", ")
        ));
    }
    if parent_alive {
        if let Some(pn) = parent_name_lower {
            if is_lsp
                && (pn.contains("code")
                    || pn.contains("cursor")
                    || pn.contains("zed")
                    || pn.contains("antigravity"))
            {
                reasons_against
                    .push("由当前活跃编辑器托管的语言服务，停掉会导致代码补全与跳转失效".into());
            } else {
                reasons_against.push("原父进程仍在运行，建议先确认父工具是否依赖它".into());
            }
        }
    } else if !is_sys && m.parent_pid != 0 {
        reasons_for.push("当前快照中未观察到原父实例，启动器可能已退出".into());
    }

    if high_mem {
        reasons_for.push(format!(
            "私有提交占用较高（{}）",
            format_bytes(m.private_commit_bytes)
        ));
    }
    if trend.sufficient && trend.priv_delta_bytes > 50 * 1024 * 1024 {
        reasons_for.push(format!(
            "近 {} 秒私有提交持续上涨 +{}",
            trend.span_secs,
            format_bytes(trend.priv_delta_bytes as u64)
        ));
    }
    if cpu >= 50.0 && !is_sys {
        reasons_for.push(format!(
            "CPU 占用偏高（{}），正在抢占前台计算资源",
            format_cpu(m.cpu_percent)
        ));
    }

    // Honest evidence gaps (never over-claim!).
    if is_mcp {
        missing_evidence.push("MCP 服务通常经 stdio（标准输入输出）通信，低 CPU 与无 TCP 连接不能证明客户端会话已关闭".into());
    }
    if !parent_alive && !is_sys {
        missing_evidence.push(
            "未观察到原父实例不等于没有外部客户端连接；Windows 父 PID 也可能已退出或复用".into(),
        );
    }
    if cmdline.is_none() && !is_sys {
        missing_evidence
            .push("未读取到启动命令行（可能权限不足或受保护），无法进一步识别具体任务入口".into());
    }
    if !trend.sufficient {
        missing_evidence.push("采样历史尚短，无法确认内存是持续增长还是瞬时峰值".into());
    }
    if high_mem {
        missing_evidence.push("私有提交量不等同于结束进程后立即释放的物理内存".into());
    }

    let zh = is_zh();
    let (verdict, session_note) = if is_sys || is_ide {
        (
            LocalVerdict::Keep,
            tr(
                "核心系统或主编辑环境进程，默认建议保留。",
                "Core system or primary editor process; recommended to keep.",
            )
            .into(),
        )
    } else if is_mcp {
        (
            LocalVerdict::CheckSessionFirst,
            tr(
                "MCP 服务通常经 stdio 通信，请先核对对应会话是否仍在使用。",
                "MCP server (typically stdio); verify whether the active editor or agent session still needs it.",
            )
            .into(),
        )
    } else if is_lsp && parent_alive {
        (
            LocalVerdict::Keep,
            tr(
                "由当前活跃编辑器托管的语言服务，通常随编辑器管理。",
                "Language server managed by an active editor; normally kept while editing.",
            )
            .into(),
        )
    } else if is_compiler && cpu >= 3.0 {
        (
            LocalVerdict::CheckSessionFirst,
            tr(
                "构建任务正在占用 CPU，如需恢复流畅可先按 Ctrl+P 挂起观察。",
                "Build task is using CPU; press Ctrl+P to suspend temporarily if needed.",
            )
            .into(),
        )
    } else if !parent_alive
        && (high_mem || (cpu < 0.5 && (category == "无头浏览器" || category == "Headless Browser")))
    {
        (
            LocalVerdict::CandidateForProposal,
            tr(
                "未观察到原父进程且存在明显资源占用，核对无活跃任务后可结束。",
                "Parent process not observed and memory usage is elevated; verify idle before stopping.",
            )
            .into(),
        )
    } else if is_dev_server {
        (
            LocalVerdict::CheckSessionFirst,
            tr(
                "本地开发服务器：优先从原终端停止，或确认不再预览后结束。",
                "Local development server; prefer stopping from its terminal once no longer needed.",
            )
            .into(),
        )
    } else if !reasons_for.is_empty() && reasons_against.is_empty() {
        (
            LocalVerdict::CheckSessionFirst,
            tr(
                "存在一定资源占用，请结合所属工作窗口核对用途。",
                "Elevated resource usage; verify its owning workspace or window before taking action.",
            )
            .into(),
        )
    } else {
        let _ = zh;
        (
            LocalVerdict::CheckSessionFirst,
            tr(
                "常规运行进程，结束前请先核对对应工作窗口。",
                "Standard running process; verify its corresponding window or task before stopping.",
            )
            .into(),
        )
    };

    AttributionResult {
        role,
        category,
        role_source,
        workspace,
        verdict,
        session_note,
        reasons_for,
        reasons_against,
        missing_evidence,
    }
}

fn detect_role(
    name_lower: &str,
    cmdline: Option<&str>,
    exe_path: Option<&str>,
    company: Option<&str>,
    file_desc: Option<&str>,
) -> (String, String, String) {
    let cmd = cmdline.unwrap_or("").to_lowercase().replace('\\', "/");
    let src_cmd = tr("命令行入口匹配", "Command-line entry").to_string();
    let src_sys = tr("系统进程标识", "System identifier").to_string();
    let src_exe = tr("可执行文件名", "Executable name").to_string();

    // 1. High-signal command-line entry recognition (distinguishes multiple node.exe / python.exe!)
    if !cmd.is_empty() {
        if cmd.contains("@playwright/mcp")
            || cmd.contains("playwright-mcp")
            || cmd.contains("mcp-server-playwright")
        {
            return (
                tr("Playwright MCP 服务", "Playwright MCP Server").into(),
                tr("MCP 服务", "MCP Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("modelcontextprotocol")
            || cmd.contains("mcp-server")
            || cmd.contains("mcp_server")
            || cmd.contains(" mcp ")
        {
            return (
                tr("MCP 工具服务", "MCP Tool Server").into(),
                tr("MCP 服务", "MCP Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("tsserver") || cmd.contains("typescript-language-server") {
            return (
                tr("TypeScript 语言服务", "TypeScript Language Server").into(),
                tr("语言服务", "Language Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("eslint")
            || cmd.contains("pyright")
            || cmd.contains("rust-analyzer")
            || cmd.contains("clangd")
        {
            return (
                tr("编辑器语言 / 检查服务", "Editor Language / Lint Server").into(),
                tr("语言服务", "Language Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("vite") {
            return (
                tr("Vite 前端开发服务器", "Vite Dev Server").into(),
                tr("开发服务器", "Dev Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("next dev")
            || cmd.contains("next-server")
            || cmd.contains("webpack")
            || cmd.contains("nuxt")
        {
            return (
                tr("前端构建 / 预览服务器", "Frontend Build / Preview Server").into(),
                tr("开发服务器", "Dev Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("uvicorn")
            || cmd.contains("fastapi")
            || cmd.contains("flask")
            || cmd.contains("gunicorn")
            || cmd.contains("jupyter")
        {
            return (
                tr("Python Web / Notebook 服务", "Python Web / Notebook Server").into(),
                tr("开发服务器", "Dev Server").into(),
                src_cmd,
            );
        }
        if cmd.contains("pytest")
            || cmd.contains("vitest")
            || cmd.contains("jest")
            || cmd.contains("playwright test")
        {
            return (
                tr("自动化测试运行器", "Test Runner").into(),
                tr("测试运行器", "Test Runner").into(),
                src_cmd,
            );
        }
        if cmd.contains("--headless")
            && (name_lower.contains("chrome")
                || name_lower.contains("msedge")
                || name_lower.contains("chromium"))
        {
            return (
                tr("无头浏览器 (Headless)", "Headless Browser").into(),
                tr("无头浏览器", "Headless Browser").into(),
                tr("命令行参数匹配", "Command-line flag").into(),
            );
        }
    }

    // 2. Executable name patterns
    if matches!(
        name_lower,
        "system"
            | "registry"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "dwm.exe"
    ) {
        return (
            tr("Windows 核心系统进程", "Windows Core System Process").into(),
            tr("系统核心", "System Core").into(),
            src_sys,
        );
    }
    if name_lower == "explorer.exe" {
        return (
            tr("Windows 桌面外壳", "Windows Desktop Shell").into(),
            tr("系统核心", "System Core").into(),
            src_sys,
        );
    }
    if name_lower.contains("rustc")
        || name_lower.contains("cargo")
        || name_lower == "cl.exe"
        || name_lower == "lld-link.exe"
    {
        return (
            tr("Rust / 原生编译构建", "Rust / Native Compiler").into(),
            tr("构建编译", "Build / Compiler").into(),
            src_exe,
        );
    }
    if name_lower.contains("rust-analyzer") {
        return (
            tr("Rust 语言服务 (LSP)", "Rust Language Server (LSP)").into(),
            tr("语言服务", "Language Server").into(),
            src_exe,
        );
    }
    if name_lower.contains("ollama") || name_lower.contains("llama-server") {
        return (
            tr("本地大模型推理服务", "Local LLM Inference Server").into(),
            tr("AI 推理", "AI Inference").into(),
            src_exe,
        );
    }
    if matches!(
        name_lower,
        "code.exe"
            | "cursor.exe"
            | "zed.exe"
            | "idea64.exe"
            | "pycharm64.exe"
            | "devenv.exe"
            | "antigravity.exe"
    ) {
        return (
            tr("代码编辑器 / IDE", "Code Editor / IDE").into(),
            tr("编辑器 / IDE", "Editor / IDE").into(),
            src_exe,
        );
    }
    if name_lower.contains("node") || name_lower.contains("bun") || name_lower.contains("deno") {
        return (
            tr("Node.js / JS 运行时进程", "Node.js / JS Runtime").into(),
            tr("开发运行时", "Dev Runtime").into(),
            src_exe,
        );
    }
    if name_lower.contains("python") || name_lower == "uv.exe" {
        return (
            tr("Python 脚本 / 后台任务", "Python Script / Worker").into(),
            tr("开发运行时", "Dev Runtime").into(),
            src_exe,
        );
    }
    if name_lower.contains("chrome")
        || name_lower.contains("msedge")
        || name_lower.contains("firefox")
    {
        return (
            tr("浏览器进程", "Browser Process").into(),
            tr("浏览器", "Browser").into(),
            src_exe,
        );
    }
    if matches!(
        name_lower,
        "pwsh.exe" | "powershell.exe" | "cmd.exe" | "wt.exe" | "conhost.exe"
    ) {
        return (
            tr("终端 / Shell 会话", "Terminal / Shell Session").into(),
            tr("开发终端", "Terminal").into(),
            src_exe,
        );
    }

    // 3. Fallback to FileDescription / System32 check
    if let Some(desc) = file_desc
        && !desc.trim().is_empty()
    {
        let cat = if exe_path
            .map(|p| p.to_lowercase().contains("\\windows\\system32\\"))
            .unwrap_or(false)
            && company
                .map(|c| c.to_lowercase().contains("microsoft"))
                .unwrap_or(false)
        {
            tr("系统核心", "System Core")
        } else {
            tr("应用程序", "Application")
        };
        return (
            desc.trim().to_string(),
            cat.into(),
            tr("文件版本描述", "File version info").into(),
        );
    }

    (
        tr("常规进程", "Standard Process").into(),
        tr("未知应用", "Application").into(),
        src_exe,
    )
}

fn split_cmdline_args(cmd: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in cmd.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn looks_like_filesystem_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 3 || s.starts_with('-') || s.starts_with('/') {
        return false;
    }
    // Windows drive-letter path (`C:\...` or `E:/...`) or UNC path (`\\server\share`)
    let is_drive = bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unc = s.starts_with("\\\\");
    is_drive || is_unc
}

fn infer_workspace(cwd: Option<&str>, cmdline: Option<&str>) -> Option<WorkspaceGuess> {
    if let Some(dir) = cwd
        && let Some(name) = extract_project_folder_name(dir)
    {
        return Some(WorkspaceGuess {
            name,
            confidence: tr("明确 · 来自工作目录", "High · from working directory").into(),
        });
    }
    if let Some(cmd) = cmdline {
        // Skip argv[0] (the installed executable binary path like `C:\Program Files\...`)
        // and inspect actual filesystem path arguments (ignoring Windows `/prefetch:1` flags!).
        for raw_arg in split_cmdline_args(cmd).into_iter().skip(1) {
            let candidate = if let Some((_, rhs)) = raw_arg.split_once('=') {
                rhs
            } else {
                raw_arg.as_str()
            };
            let unquoted = candidate.trim_matches('"').trim_matches('\'');
            if looks_like_filesystem_path(unquoted)
                && let Some(name) = extract_project_folder_name(unquoted)
            {
                return Some(WorkspaceGuess {
                    name,
                    confidence: tr("疑似 · 来自启动路径", "Inferred · from launch path").into(),
                });
            }
        }
    }
    None
}

fn extract_project_folder_name(path: &str) -> Option<String> {
    let lower = path.to_lowercase().replace('/', "\\");
    // Ignore pure OS/system/program/cache/runtime install folders that are not user workspaces.
    if lower.contains("\\windows\\")
        || lower.contains("\\program files")
        || lower.contains("\\programdata\\")
        || lower.contains("\\appdata\\")
        || lower.contains("\\windowsapps\\")
        || lower.contains("\\system32")
        || lower.contains("\\syswow64")
        || lower.contains("\\common files\\")
        || lower.contains("\\temp\\")
    {
        return None;
    }

    let parts: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|s| !s.is_empty() && !s.ends_with(':'))
        .collect();
    if parts.is_empty() {
        return None;
    }

    // If the path enters node_modules / target / .venv / venv, truncate right before it so
    // the owning project root (e.g. `atlas-web` in `atlas-web/node_modules/@playwright/mcp/cli.js`)
    // is extracted instead of a package subdirectory.
    let effective_len = parts
        .iter()
        .position(|s| {
            matches!(
                s.to_lowercase().as_str(),
                "node_modules" | "target" | ".venv" | "venv" | ".git"
            )
        })
        .unwrap_or(parts.len());
    let slice = &parts[..effective_len];
    if slice.is_empty() {
        return None;
    }

    // Walk backward skipping noise segments (dist, src, bin, OS/install folders, files with extensions).
    let skip = [
        "node_modules",
        "dist",
        "build",
        "target",
        "release",
        "debug",
        "bin",
        "scripts",
        "src",
        "lib",
        "venv",
        ".venv",
        "users",
        "program",
        "program files",
        "program files (x86)",
        "programdata",
        "application",
        "resources",
        "app",
        "temp",
        "tmp",
        "cache",
        "packages",
        "local",
        "roaming",
        "default",
        "profile",
        "user data",
    ];
    for i in (0..slice.len()).rev() {
        let seg = slice[i];
        let seg_l = seg.to_lowercase();
        if seg.contains('.') && i == slice.len() - 1 {
            continue; // skip filename like index.js
        }
        if skip.contains(&seg_l.as_str()) {
            continue;
        }
        // Skip the immediate username right after Users
        if i > 0 && slice[i - 1].eq_ignore_ascii_case("users") {
            continue;
        }
        if seg.len() >= 2 && seg.len() <= 48 {
            return Some(seg.to_string());
        }
    }
    None
}

fn resolve_parent_status(
    snap: &ProcessSnapshot,
    m: &ProcessMetrics,
) -> (bool, String, Option<String>) {
    if m.parent_pid == 0 {
        return (
            false,
            tr("无父进程（系统根进程）", "No parent (system root)").into(),
            None,
        );
    }
    // Find parent with matching PID AND create_time <= child.create_time (guards against PID reuse!).
    let found = snap
        .processes
        .iter()
        .find(|p| p.key.pid == m.parent_pid && p.key.create_time <= m.key.create_time);
    match found {
        Some(p) => (
            true,
            if is_zh() {
                format!("父进程存活：{} (PID {})", p.name, p.key.pid)
            } else {
                format!("Parent alive: {} (PID {})", p.name, p.key.pid)
            },
            Some(p.name_lower.clone()),
        ),
        None => (
            false,
            if is_zh() {
                format!(
                    "未观察到原父实例 (原 PPID {})，启动器可能已退出或 PID 已复用",
                    m.parent_pid
                )
            } else {
                format!(
                    "Original parent not observed (PPID {}); launcher may have exited or PID reused",
                    m.parent_pid
                )
            },
            None,
        ),
    }
}

fn query_image_path(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    if ok != 0 && len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

/// Read `CommandLine` and `CurrentDirectory.DosPath` from a 64-bit target process PEB.
#[cfg(target_pointer_width = "64")]
fn read_remote_peb_strings(handle: HANDLE) -> (Option<String>, Option<String>) {
    let Some(nt_query) = get_nt_query_info_process() else {
        return (None, None);
    };
    let mut pbi: ProcessBasicInformation = unsafe { zeroed() };
    let mut ret_len: u32 = 0;
    let status = unsafe {
        nt_query(
            handle,
            PROCESS_BASIC_INFORMATION_CLASS,
            (&mut pbi as *mut ProcessBasicInformation).cast(),
            size_of::<ProcessBasicInformation>() as u32,
            &mut ret_len,
        )
    };
    if status != 0 || pbi.peb_base_address == 0 {
        return (None, None);
    }

    // In 64-bit PEB, ProcessParameters pointer sits at offset 0x20.
    let mut params_ptr: usize = 0;
    if !read_remote_exact(handle, pbi.peb_base_address + 0x20, &mut params_ptr) || params_ptr == 0 {
        return (None, None);
    }

    // In 64-bit RTL_USER_PROCESS_PARAMETERS:
    //   0x38: CurrentDirectory.DosPath (UNICODE_STRING)
    //   0x70: CommandLine (UNICODE_STRING)
    let mut cwd_us = RemoteUnicodeString::default();
    let mut cmd_us = RemoteUnicodeString::default();
    let cwd = if read_remote_exact(handle, params_ptr + 0x38, &mut cwd_us) {
        read_remote_utf16(handle, cwd_us)
    } else {
        None
    };
    let cmd = if read_remote_exact(handle, params_ptr + 0x70, &mut cmd_us) {
        read_remote_utf16(handle, cmd_us)
    } else {
        None
    };
    (cmd, cwd)
}

fn read_remote_exact<T>(handle: HANDLE, addr: usize, out: &mut T) -> bool {
    let mut read_bytes: usize = 0;
    let ok = unsafe {
        ReadProcessMemory(
            handle,
            addr as *const c_void,
            (out as *mut T).cast(),
            size_of::<T>(),
            &mut read_bytes,
        )
    };
    ok != 0 && read_bytes == size_of::<T>()
}

fn read_remote_utf16(handle: HANDLE, us: RemoteUnicodeString) -> Option<String> {
    let byte_len = us.length as usize;
    if us.buffer == 0
        || byte_len == 0
        || !byte_len.is_multiple_of(2)
        || byte_len > MAX_PEB_STR_BYTES
    {
        return None;
    }
    let mut raw = vec![0u8; byte_len];
    let mut read_bytes: usize = 0;
    let ok = unsafe {
        ReadProcessMemory(
            handle,
            us.buffer as *const c_void,
            raw.as_mut_ptr().cast(),
            byte_len,
            &mut read_bytes,
        )
    };
    if ok == 0 || read_bytes < 2 {
        return None;
    }
    let mut units = Vec::with_capacity(read_bytes / 2);
    let (chunks, _) = raw[..read_bytes].as_chunks::<2>();
    for &ch in chunks {
        units.push(u16::from_le_bytes(ch));
    }
    while units.last() == Some(&0) {
        units.pop();
    }
    let s = String::from_utf16_lossy(&units).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn read_file_version_info(path: &str) -> (Option<String>, Option<String>) {
    let path_w = to_wide(path);
    let mut dummy: u32 = 0;
    let size = unsafe { GetFileVersionInfoSizeW(path_w.as_ptr(), &mut dummy) };
    if size == 0 || size > 4 * 1024 * 1024 {
        return (None, None);
    }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(path_w.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return (None, None);
    }

    // Query translation table first, fallback to 040904B0.
    let mut trans_ptr: *mut c_void = null_mut();
    let mut trans_len: u32 = 0;
    let mut lang_cp = "040904B0".to_string();
    let trans_q = to_wide("\\VarFileInfo\\Translation");
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            trans_q.as_ptr(),
            &mut trans_ptr,
            &mut trans_len,
        )
    } != 0
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        let pair = unsafe { std::slice::from_raw_parts(trans_ptr as *const u16, 2) };
        lang_cp = format!("{:04X}{:04X}", pair[0], pair[1]);
    }

    let query_str = |field: &str| -> Option<String> {
        let q = to_wide(&format!("\\StringFileInfo\\{lang_cp}\\{field}"));
        let mut ptr: *mut c_void = null_mut();
        let mut len: u32 = 0;
        if unsafe { VerQueryValueW(data.as_ptr().cast(), q.as_ptr(), &mut ptr, &mut len) } != 0
            && !ptr.is_null()
            && len > 1
        {
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
            let trimmed = slice
                .iter()
                .take_while(|&&c| c != 0)
                .copied()
                .collect::<Vec<_>>();
            let s = String::from_utf16_lossy(&trimmed).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    };

    (query_str("CompanyName"), query_str("FileDescription"))
}

fn query_tcp_for_pid(pid: u32) -> TcpSummary {
    let mut size: u32 = 0;
    let first = unsafe {
        GetExtendedTcpTable(
            null_mut(),
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER && first != NO_ERROR {
        return TcpSummary {
            listening_ports: Vec::new(),
            established_count: 0,
            total_sockets: 0,
            status: EvidenceStatus::Unavailable,
        };
    }
    if size == 0 || size > 16 * 1024 * 1024 {
        return TcpSummary {
            listening_ports: Vec::new(),
            established_count: 0,
            total_sockets: 0,
            status: EvidenceStatus::Unavailable,
        };
    }

    let mut buf = vec![0u8; size as usize + 4096];
    let mut cap = buf.len() as u32;
    let rc = unsafe {
        GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut cap,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if rc != NO_ERROR {
        return TcpSummary {
            listening_ports: Vec::new(),
            established_count: 0,
            total_sockets: 0,
            status: EvidenceStatus::Unavailable,
        };
    }

    let mut listening = Vec::new();
    let mut established = 0usize;
    let mut total = 0usize;

    if buf.len() >= size_of::<u32>() {
        let count =
            unsafe { (*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID)).dwNumEntries } as usize;
        let rows_offset = size_of::<u32>();
        let max_possible =
            (buf.len().saturating_sub(rows_offset)) / size_of::<MIB_TCPROW_OWNER_PID>();
        let safe_count = count.min(max_possible);
        let rows_ptr = unsafe { buf.as_ptr().add(rows_offset) as *const MIB_TCPROW_OWNER_PID };

        for i in 0..safe_count {
            let row = unsafe { &*rows_ptr.add(i) };
            if row.dwOwningPid != pid {
                continue;
            }
            total += 1;
            if row.dwState == MIB_TCP_STATE_LISTEN {
                let ip = Ipv4Addr::from(u32::from_be(row.dwLocalAddr));
                let port = u16::from_be((row.dwLocalPort & 0xFFFF) as u16);
                let addr = format!("{ip}:{port}");
                if !listening.contains(&addr) {
                    listening.push(addr);
                }
            } else if row.dwState == MIB_TCP_STATE_ESTAB {
                established += 1;
            }
        }
    }

    TcpSummary {
        listening_ports: listening,
        established_count: established,
        total_sockets: total,
        status: EvidenceStatus::Ok,
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max_chars).collect();
        t.push('…');
        t
    }
}

// ── Dedicated Bounded Inspector Worker Thread (Isolated from UI, Sampler, Ops & LLM!) ──

pub enum InspectRequest {
    Single {
        snap: Arc<ProcessSnapshot>,
        key: ProcessKey,
        trend: ProcessTrend,
        allow_extended: bool,
    },
    WorkspaceMap {
        snap: Arc<ProcessSnapshot>,
        allow_extended: bool,
    },
    Shutdown,
}

pub enum InspectResult {
    Single(Box<ProcessDossier>),
    WorkspaceMap(HashMap<ProcessKey, (String, Option<String>)>),
}

pub struct InspectorHandle {
    tx: Sender<InspectRequest>,
    shared: Arc<InspectorShared>,
    thread: Option<JoinHandle<()>>,
}

struct InspectorShared {
    ui_hwnd: AtomicIsize,
    notify_msg: u32,
    results: Mutex<VecDeque<InspectResult>>,
}

impl InspectorHandle {
    pub fn start(notify_msg: u32) -> Self {
        let (tx, rx) = mpsc::channel::<InspectRequest>();
        let shared = Arc::new(InspectorShared {
            ui_hwnd: AtomicIsize::new(0),
            notify_msg,
            results: Mutex::new(VecDeque::new()),
        });
        let bg = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("taskrescue-inspect".to_string())
            .spawn(move || inspector_loop(rx, bg))
            .expect("failed to spawn inspector thread");

        Self {
            tx,
            shared,
            thread: Some(thread),
        }
    }

    pub fn attach_hwnd(&self, hwnd: HWND) {
        self.shared.ui_hwnd.store(hwnd as isize, Ordering::Release);
    }

    pub fn request_single(
        &self,
        snap: Arc<ProcessSnapshot>,
        key: ProcessKey,
        trend: ProcessTrend,
        allow_extended: bool,
    ) {
        let _ = self.tx.send(InspectRequest::Single {
            snap,
            key,
            trend,
            allow_extended,
        });
    }

    pub fn request_workspace_map(&self, snap: Arc<ProcessSnapshot>, allow_extended: bool) {
        let _ = self.tx.send(InspectRequest::WorkspaceMap {
            snap,
            allow_extended,
        });
    }

    pub fn drain_results(&self) -> Vec<InspectResult> {
        self.shared.results.lock().unwrap().drain(..).collect()
    }

    pub fn stop(&mut self) {
        let _ = self.tx.send(InspectRequest::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for InspectorHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn inspector_loop(rx: mpsc::Receiver<InspectRequest>, shared: Arc<InspectorShared>) {
    while let Ok(first) = rx.recv() {
        // Coalesce queued single-process requests so rapid arrow-key navigation stays instant.
        let mut latest = first;
        while let Ok(next) = rx.try_recv() {
            match (&latest, &next) {
                (InspectRequest::Shutdown, _) => break,
                (_, InspectRequest::Shutdown) => {
                    latest = next;
                    break;
                }
                (InspectRequest::Single { .. }, InspectRequest::Single { .. }) => {
                    latest = next;
                }
                _ => {
                    process_inspect_req(&shared, latest);
                    latest = next;
                }
            }
        }
        if matches!(latest, InspectRequest::Shutdown) {
            break;
        }
        process_inspect_req(&shared, latest);
    }
}

fn process_inspect_req(shared: &InspectorShared, req: InspectRequest) {
    match req {
        InspectRequest::Single {
            snap,
            key,
            trend,
            allow_extended,
        } => {
            if let Some(dossier) = inspect_process_local(&snap, key, trend, allow_extended) {
                push_inspect_result(shared, InspectResult::Single(Box::new(dossier)));
            }
        }
        InspectRequest::WorkspaceMap {
            snap,
            allow_extended,
        } => {
            let map = quick_workspace_group(&snap, allow_extended);
            push_inspect_result(shared, InspectResult::WorkspaceMap(map));
        }
        InspectRequest::Shutdown => {}
    }
}

fn push_inspect_result(shared: &InspectorShared, res: InspectResult) {
    let mut q = shared.results.lock().unwrap();
    if q.len() >= 16 {
        q.pop_front();
    }
    q.push_back(res);
    drop(q);
    let raw = shared.ui_hwnd.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                raw as HWND,
                shared.notify_msg,
                0,
                0,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_three_same_name_node_processes_by_role_and_workspace() {
        let (r1, c1, _) = detect_role(
            "node.exe",
            Some(r"node.exe C:\Users\dev\atlas-web\node_modules\@playwright\mcp\cli.js"),
            None,
            None,
            None,
        );
        let (r2, c2, _) = detect_role(
            "node.exe",
            Some(r"node.exe E:\atlas-web\node_modules\vite\bin\vite.js --port 5173"),
            None,
            None,
            None,
        );
        let (r3, c3, _) = detect_role(
            "node.exe",
            Some(r"node.exe C:\Program Files\VSCode\resources\tsserver.js"),
            None,
            None,
            None,
        );
        assert!(c1 == "MCP 服务" || c1 == "MCP Server");
        assert!(r1.contains("Playwright MCP"));
        assert!(c2 == "开发服务器" || c2 == "Dev Server");
        assert!(r2.contains("Vite"));
        assert!(c3 == "语言服务" || c3 == "Language Server");
        assert!(r3.contains("TypeScript"));

        let ws = infer_workspace(Some(r"E:\atlas-web"), None).unwrap();
        assert_eq!(ws.name, "atlas-web");
        let ws_cmd = infer_workspace(
            None,
            Some(r#"node.exe "E:\atlas-web\node_modules\@playwright\mcp\cli.js""#),
        )
        .unwrap();
        assert_eq!(ws_cmd.name, "atlas-web");
        assert!(
            infer_workspace(
                None,
                Some(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --type=renderer /prefetch:1"#),
            )
            .is_none(),
            "Program Files path and /prefetch:1 flags must never be misclassified as a workspace"
        );
    }

    #[test]
    fn outbound_fact_excludes_raw_cmdline_by_default() {
        let d = ProcessDossier {
            key: ProcessKey {
                pid: 100,
                create_time: 50,
            },
            name: "node.exe".into(),
            captured_at: Instant::now(),
            role: "Playwright MCP 服务".into(),
            category: "MCP 服务".into(),
            role_source: "命令行入口匹配".into(),
            workspace: Some(WorkspaceGuess {
                name: "atlas-web".into(),
                confidence: "明确".into(),
            }),
            parent_summary: "未观察到原父实例".into(),
            parent_alive: false,
            is_critical: Some(false),
            company_name: None,
            file_description: None,
            exe_path_local: Some(r"C:\Users\SecretName\node.exe".into()),
            cmdline_local: Some("node.exe --token=TOPSECRET123456".into()),
            cwd_local: Some(r"E:\atlas-web".into()),
            tcp: TcpSummary {
                listening_ports: vec![],
                established_count: 0,
                total_sockets: 0,
                status: EvidenceStatus::Ok,
            },
            trend: ProcessTrend {
                sample_count: 1,
                span_secs: 0,
                sufficient: false,
                cpu_avg: None,
                cpu_max: None,
                priv_start_bytes: 100,
                priv_latest_bytes: 100,
                priv_delta_bytes: 0,
                summary: "历史不足".into(),
            },
            cpu_percent: Some(0.1),
            private_commit_bytes: 100,
            working_set_bytes: 100,
            io_bps: Some(0),
            verdict: LocalVerdict::CheckSessionFirst,
            session_note: "MCP 经 stdio 通信".into(),
            reasons_for: vec![],
            reasons_against: vec![],
            missing_evidence: vec!["stdio".into()],
            evidence: vec![EvidenceItem {
                id: "E_RAW_CMD".into(),
                label: "启动命令行".into(),
                value: "secret".into(),
                source: "PEB".into(),
                status: EvidenceStatus::Ok,
            }],
        };
        let default_out = d.to_outbound_fact(false);
        assert!(default_out.redacted_cmdline.is_none());
        assert!(default_out.evidence_refs.is_empty());
        let json = serde_json::to_string(&default_out).unwrap();
        assert!(!json.contains("TOPSECRET123456"));
        assert!(!json.contains("SecretName"));
    }
}
