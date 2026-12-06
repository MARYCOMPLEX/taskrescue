use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::history::ProcessHistory;
use crate::i18n::{is_zh, tr};
use crate::inspect::{LocalVerdict, OutboundProcessFact, ProcessDossier, inspect_process_local};
use crate::model::{ProcessKey, ProcessSnapshot, format_bytes, format_cpu, format_rate};
use crate::privacy::AiConfig;

/// Structured action proposal emitted locally or proposed by the LLM and validated locally.
/// Local code always gates whether terminate/suspend buttons are allowed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionProposal {
    pub key: ProcessKey,
    pub name: String,
    pub role: String,
    pub verdict: String,
    pub rationale: String,
    pub next_step: String,
    pub can_propose_terminate: bool,
    pub can_propose_suspend: bool,
}

#[derive(Clone, Debug)]
pub struct ToolTraceItem {
    pub tool_name: String,
    pub summary: String,
    pub duration_ms: f64,
    pub ok: bool,
}

/// Read-only execution context for a single Agent turn.
/// Tracks `observed_keys` so the LLM can ONLY propose actions on process instances actually
/// inspected in this turn (prevents hallucinated PIDs or prompt-injected targets).
pub struct ToolContext {
    pub snapshot: Arc<ProcessSnapshot>,
    pub history: Arc<Mutex<ProcessHistory>>,
    pub cfg: AiConfig,
    pub pinned_key: Option<ProcessKey>,
    pub observed_keys: HashSet<ProcessKey>,
    pub critical_keys: HashSet<ProcessKey>,
    pub dossiers_cache: HashMap<ProcessKey, ProcessDossier>,
    pub proposals: Vec<ActionProposal>,
}

impl ToolContext {
    pub fn new(
        snapshot: Arc<ProcessSnapshot>,
        history: Arc<Mutex<ProcessHistory>>,
        cfg: AiConfig,
        pinned_key: Option<ProcessKey>,
    ) -> Self {
        Self {
            snapshot,
            history,
            cfg,
            pinned_key,
            observed_keys: HashSet::new(),
            critical_keys: HashSet::new(),
            dossiers_cache: HashMap::new(),
            proposals: Vec::new(),
        }
    }

    pub fn inspect_cached(&mut self, key: ProcessKey) -> Option<ProcessDossier> {
        if let Some(d) = self.dossiers_cache.get(&key) {
            return Some(d.clone());
        }
        let m = self.snapshot.get(key)?;
        let trend =
            self.history
                .lock()
                .unwrap()
                .trend_for(key, m.private_commit_bytes, m.cpu_percent);
        let dossier =
            inspect_process_local(&self.snapshot, key, trend, self.cfg.allow_extended_metadata)?;
        self.observed_keys.insert(key);
        if dossier.is_critical == Some(true) || key.pid == 0 || key.pid == 4 {
            self.critical_keys.insert(key);
        }
        self.dossiers_cache.insert(key, dossier.clone());
        Some(dossier)
    }

    /// Execute one read-only tool or validated proposal tool and return `(json_output, trace_summary)`.
    pub fn execute(&mut self, name: &str, args: &Value) -> (Value, String, bool) {
        match name {
            "get_system_overview" => self.tool_get_system_overview(),
            "search_processes" => self.tool_search_processes(args),
            "inspect_process_attribution" => self.tool_inspect_process(args),
            "compare_same_name_processes" => self.tool_compare_same_name(args),
            "get_process_trend" => self.tool_get_trend(args),
            "list_cleanup_candidates" => self.tool_list_cleanup_candidates(args),
            "propose_actions" => self.tool_propose_actions(args),
            other => (
                json!({ "error": format!("未知只读工具: {other}") }),
                format!("拒绝未知工具 {other}"),
                false,
            ),
        }
    }

    fn tool_get_system_overview(&mut self) -> (Value, String, bool) {
        let mut by_mem = self.snapshot.processes.clone();
        by_mem.sort_by_key(|b| std::cmp::Reverse(b.private_commit_bytes));
        let top_mem: Vec<Value> = by_mem
            .iter()
            .take(10)
            .map(|m| {
                self.observed_keys.insert(m.key);
                json!({
                    "pid": m.key.pid,
                    "create_time": m.key.create_time,
                    "name": m.name,
                    "cpu_percent": m.cpu_percent,
                    "private_commit": format_bytes(m.private_commit_bytes),
                    "working_set": format_bytes(m.working_set_bytes),
                    "io_rate": format_rate(m.io_bps),
                })
            })
            .collect();

        let mut by_cpu = self.snapshot.processes.clone();
        by_cpu.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.0)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.0))
        });
        let top_cpu: Vec<Value> = by_cpu
            .iter()
            .take(8)
            .map(|m| {
                self.observed_keys.insert(m.key);
                json!({
                    "pid": m.key.pid,
                    "create_time": m.key.create_time,
                    "name": m.name,
                    "cpu_percent": m.cpu_percent,
                    "private_commit": format_bytes(m.private_commit_bytes),
                })
            })
            .collect();

        let summary = format!(
            "总进程 {} · CPU {} · 内存 {}%",
            self.snapshot.processes.len(),
            format_cpu(self.snapshot.total_cpu_percent),
            self.snapshot.mem_load_percent
        );
        let payload = json!({
            "process_count": self.snapshot.processes.len(),
            "logical_cpus": self.snapshot.logical_cpus,
            "total_cpu_percent": self.snapshot.total_cpu_percent,
            "memory_used": format_bytes(self.snapshot.mem_used_bytes),
            "memory_total": format_bytes(self.snapshot.mem_total_bytes),
            "memory_load_percent": self.snapshot.mem_load_percent,
            "total_io_rate": format_rate(self.snapshot.total_io_bps),
            "top_by_private_commit": top_mem,
            "top_by_cpu": top_cpu,
        });
        (payload, summary, true)
    }

    fn tool_search_processes(&mut self, args: &Value) -> (Value, String, bool) {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(12)
            .clamp(1, 25) as usize;

        let mut hits: Vec<_> = self
            .snapshot
            .processes
            .iter()
            .filter(|m| {
                query.is_empty() || m.name_lower.contains(&query) || m.key.pid.to_string() == query
            })
            .collect();
        hits.sort_by_key(|b| std::cmp::Reverse(b.private_commit_bytes));

        let rows: Vec<Value> = hits
            .into_iter()
            .take(limit)
            .map(|m| {
                self.observed_keys.insert(m.key);
                json!({
                    "pid": m.key.pid,
                    "create_time": m.key.create_time,
                    "name": m.name,
                    "cpu_percent": m.cpu_percent,
                    "private_commit": format_bytes(m.private_commit_bytes),
                    "working_set": format_bytes(m.working_set_bytes),
                })
            })
            .collect();
        let summary = format!("匹配 \"{query}\" 共返回 {} 项", rows.len());
        (json!({ "matches": rows }), summary, true)
    }

    fn resolve_key_from_args(&self, args: &Value) -> Option<ProcessKey> {
        let pid = args.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
        let ct = args.get("create_time").and_then(|v| v.as_u64());
        match (pid, ct) {
            (Some(p), Some(c)) => {
                let k = ProcessKey {
                    pid: p,
                    create_time: c,
                };
                self.snapshot.by_key.contains_key(&k).then_some(k)
            }
            (Some(p), None) => self
                .snapshot
                .processes
                .iter()
                .find(|m| m.key.pid == p)
                .map(|m| m.key),
            (None, _) => self.pinned_key,
        }
    }

    fn tool_inspect_process(&mut self, args: &Value) -> (Value, String, bool) {
        let Some(key) = self.resolve_key_from_args(args) else {
            return (
                json!({ "error": "当前快照中未找到指定进程实例（可能已退出）" }),
                "未找到目标实例（可能已退出）".into(),
                false,
            );
        };
        let Some(dossier) = self.inspect_cached(key) else {
            return (
                json!({ "error": "无法读取目标进程快照" }),
                format!("PID {} 读取失败", key.pid),
                false,
            );
        };
        let fact = dossier.to_outbound_fact(self.cfg.send_raw_cmdline);
        let ws = fact
            .workspace
            .as_ref()
            .map(|w| w.name.as_str())
            .unwrap_or("未知工作区");
        let summary = format!("PID {} · {} · {}", key.pid, fact.role, ws);
        (
            serde_json::to_value(&fact).unwrap_or(json!({})),
            summary,
            true,
        )
    }

    fn tool_compare_same_name(&mut self, args: &Value) -> (Value, String, bool) {
        let target_name = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_lowercase())
            .or_else(|| {
                self.pinned_key
                    .and_then(|k| self.snapshot.get(k))
                    .map(|m| m.name_lower.clone())
            })
            .unwrap_or_default();
        if target_name.is_empty() {
            return (
                json!({ "error": "未指定要对比的进程名" }),
                "缺少进程名参数".into(),
                false,
            );
        }

        let mut keys: Vec<ProcessKey> = self
            .snapshot
            .processes
            .iter()
            .filter(|m| m.name_lower == target_name)
            .map(|m| (m.key, m.private_commit_bytes))
            .collect::<Vec<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .into_iter()
            .map(|(k, _)| k)
            .collect();

        keys.sort_by(|a, b| {
            let ma = self
                .snapshot
                .get(*a)
                .map(|m| m.private_commit_bytes)
                .unwrap_or(0);
            let mb = self
                .snapshot
                .get(*b)
                .map(|m| m.private_commit_bytes)
                .unwrap_or(0);
            mb.cmp(&ma)
        });

        let total_same = keys.len();
        let mut facts: Vec<OutboundProcessFact> = Vec::new();
        for k in keys.into_iter().take(8) {
            if let Some(d) = self.inspect_cached(k) {
                facts.push(d.to_outbound_fact(self.cfg.send_raw_cmdline));
            }
        }
        let summary = format!(
            "对比同名 {target_name}：共 {total_same} 个，已深查 {} 个",
            facts.len()
        );
        (
            json!({
                "process_name": target_name,
                "total_instances": total_same,
                "inspected_instances": facts,
            }),
            summary,
            true,
        )
    }

    fn tool_get_trend(&mut self, args: &Value) -> (Value, String, bool) {
        let Some(key) = self.resolve_key_from_args(args) else {
            return (
                json!({ "error": "当前快照中未找到目标实例" }),
                "目标实例不存在".into(),
                false,
            );
        };
        let Some(m) = self.snapshot.get(key) else {
            return (
                json!({ "error": "目标实例不存在" }),
                "目标不存在".into(),
                false,
            );
        };
        self.observed_keys.insert(key);
        let trend =
            self.history
                .lock()
                .unwrap()
                .trend_for(key, m.private_commit_bytes, m.cpu_percent);
        let summary = format!("PID {} · {}", key.pid, trend.summary);
        (
            serde_json::to_value(&trend).unwrap_or(json!({})),
            summary,
            true,
        )
    }

    /// Replaces over-confident "orphan killer" with transparent cleanup candidates carrying
    /// reasons_for, reasons_against, and missing_evidence.
    fn tool_list_cleanup_candidates(&mut self, args: &Value) -> (Value, String, bool) {
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(8)
            .clamp(1, 15) as usize;

        let mut pool: Vec<(ProcessKey, u64)> = self
            .snapshot
            .processes
            .iter()
            .filter(|m| {
                m.key.pid != 0
                    && m.key.pid != 4
                    && m.key.pid != std::process::id()
                    && (m.private_commit_bytes >= 128 * 1024 * 1024
                        || m.cpu_percent.unwrap_or(0.0) >= 15.0)
            })
            .map(|m| (m.key, m.private_commit_bytes))
            .collect();
        pool.sort_by_key(|b| std::cmp::Reverse(b.1));

        let mut candidates = Vec::new();
        let mut protected_active = Vec::new();

        for (key, _) in pool.into_iter().take(24) {
            if let Some(d) = self.inspect_cached(key) {
                let fact = d.to_outbound_fact(self.cfg.send_raw_cmdline);
                if d.verdict == LocalVerdict::Keep {
                    if protected_active.len() < 5 {
                        protected_active.push(fact);
                    }
                } else if candidates.len() < limit {
                    candidates.push(fact);
                }
            }
        }

        let summary = format!(
            "筛选出 {} 个待核对候选项 + {} 个建议保留活跃/系统项",
            candidates.len(),
            protected_active.len()
        );
        (
            json!({
                "note": "所有私有提交量不等同于结束后立即释放的物理内存；MCP/开发服务结束前应先核对会话。",
                "candidates_to_review": candidates,
                "protected_or_active": protected_active,
            }),
            summary,
            true,
        )
    }

    /// Proposal-only tool: validates every proposed `(PID, CreationTime)` against `observed_keys`
    /// and local critical-process protections. NEVER executes termination or suspension directly.
    fn tool_propose_actions(&mut self, args: &Value) -> (Value, String, bool) {
        let Some(items) = args.get("proposals").and_then(|v| v.as_array()) else {
            return (
                json!({ "accepted": 0, "error": "proposals 数组缺失" }),
                "提案参数无效".into(),
                false,
            );
        };

        let mut accepted = 0usize;
        let mut rejected = 0usize;

        for item in items.iter().take(6) {
            let pid = item.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
            let ct = item.get("create_time").and_then(|v| v.as_u64());
            let Some(p) = pid else {
                rejected += 1;
                continue;
            };
            let key = match ct {
                Some(c) => ProcessKey {
                    pid: p,
                    create_time: c,
                },
                None => match self.observed_keys.iter().find(|k| k.pid == p).copied() {
                    Some(k) => k,
                    None => {
                        rejected += 1;
                        continue;
                    }
                },
            };

            // Strict security invariant: model can ONLY reference instances observed in THIS turn.
            if !self.observed_keys.contains(&key) {
                rejected += 1;
                continue;
            }
            let Some(m) = self.snapshot.get(key) else {
                rejected += 1;
                continue;
            };

            let is_protected = self.critical_keys.contains(&key)
                || key.pid == 0
                || key.pid == 4
                || key.pid == std::process::id();

            let role = self
                .dossiers_cache
                .get(&key)
                .map(|d| d.role.clone())
                .unwrap_or_else(|| "普通进程".into());
            let raw_verdict = item
                .get("verdict")
                .and_then(|v| v.as_str())
                .unwrap_or("先核对会话");
            let verdict = if is_protected {
                "建议保留（系统保护）".to_string()
            } else {
                raw_verdict.to_string()
            };
            let rationale = item
                .get("rationale")
                .and_then(|v| v.as_str())
                .unwrap_or("请结合左侧本地证据核对用途")
                .to_string();
            let next_step = item
                .get("next_step")
                .and_then(|v| v.as_str())
                .unwrap_or("核对所属会话或窗口")
                .to_string();

            self.proposals.push(ActionProposal {
                key,
                name: m.name.clone(),
                role,
                verdict,
                rationale,
                next_step,
                can_propose_terminate: !is_protected,
                can_propose_suspend: !is_protected,
            });
            accepted += 1;
        }

        let summary = format!("生成 {accepted} 条已核验提案（拦截 {rejected} 条）");
        (
            json!({ "accepted": accepted, "rejected": rejected }),
            summary,
            true,
        )
    }
}

/// OpenAI-compatible Function Calling tool definitions (all strictly read-only + proposal-only).
pub fn openai_tool_definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "get_system_overview",
                "description": "Read-only: get overall CPU, physical memory pressure, I/O rate, and top processes by memory and CPU.",
                "parameters": { "type": "object", "properties": {}, "required": [] }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_processes",
                "description": "Read-only: search current snapshot processes by executable name substring or PID.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Process name substring or PID" },
                        "limit": { "type": "integer", "description": "Max rows (1-25)" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "inspect_process_attribution",
                "description": "Read-only: inspect local attribution for a process instance (role, workspace guess, parent chain, TCP sockets, trend, verdict, evidence gaps).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pid": { "type": "integer" },
                        "create_time": { "type": "integer" }
                    },
                    "required": ["pid"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "compare_same_name_processes",
                "description": "Read-only: compare multiple instances sharing the same executable name (e.g., node.exe or python.exe) by role, workspace, ports, parent, and memory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Executable name such as node.exe" }
                    },
                    "required": ["name"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_process_trend",
                "description": "Read-only: get recent sparse history trend (sample count, time span, private commit delta, CPU avg/max) for a process instance.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pid": { "type": "integer" },
                        "create_time": { "type": "integer" }
                    },
                    "required": ["pid"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_cleanup_candidates",
                "description": "Read-only: list processes worth reviewing under memory/CPU pressure, including reasons for action, reasons against, and missing evidence.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "description": "Max candidates (1-15)" }
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "propose_actions",
                "description": "Proposal-only (NEVER terminates directly): attach structured user-reviewable action cards for process instances observed in this turn.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "proposals": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "pid": { "type": "integer" },
                                    "create_time": { "type": "integer" },
                                    "verdict": { "type": "string", "enum": ["建议保留", "先核对会话", "可发起结束提案"] },
                                    "rationale": { "type": "string" },
                                    "next_step": { "type": "string" }
                                },
                                "required": ["pid", "verdict", "rationale", "next_step"]
                            }
                        }
                    },
                    "required": ["proposals"]
                }
            }
        }
    ])
}

/// Deterministic offline/local-only analyzer so the user ALWAYS gets high-value answers
/// even with zero API key configured, offline mode enabled, or when the machine is under heavy RAM load.
pub fn run_local_offline_analysis(
    ctx: &mut ToolContext,
    mode: &str,
) -> (Vec<ToolTraceItem>, String, Vec<ActionProposal>) {
    let mut traces = Vec::new();
    let mut text = String::new();

    let zh = is_zh();
    match mode {
        "compare_same_name" => {
            let t0 = Instant::now();
            let target_name = ctx
                .pinned_key
                .and_then(|k| ctx.snapshot.get(k))
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "node.exe".into());
            let (val, sum, ok) = ctx.execute(
                "compare_same_name_processes",
                &json!({ "name": target_name }),
            );
            traces.push(ToolTraceItem {
                tool_name: "compare_same_name_processes".into(),
                summary: sum,
                duration_ms: t0.elapsed().as_secs_f64() * 1000.0,
                ok,
            });

            let total = val
                .get("total_instances")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if zh {
                text.push_str(&format!(
                    "同名进程 {target_name}（共 {total} 个实例）：\n\n"
                ));
            } else {
                text.push_str(&format!(
                    "Same-name instances of {target_name} ({total} total):\n\n"
                ));
            }
            if let Some(arr) = val.get("inspected_instances").and_then(|v| v.as_array()) {
                for (i, item) in arr.iter().enumerate() {
                    let pid = item.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let ct = item
                        .get("create_time")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let role = item
                        .get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("未知", "Unknown"));
                    let ws = item
                        .get("workspace")
                        .and_then(|w| w.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("未知工作区", "Unknown workspace"));
                    let priv_b = item
                        .get("private_commit_bytes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let verdict = item
                        .get("local_verdict")
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("先核对会话", "Verify Session"));
                    text.push_str(&format!(
                        "{}. PID {pid} · {ws} · {} · {verdict}\n",
                        i + 1,
                        format_bytes(priv_b)
                    ));
                    if i < 3 {
                        let key = ProcessKey {
                            pid,
                            create_time: ct,
                        };
                        let is_prot = ctx.critical_keys.contains(&key)
                            || pid == 0
                            || pid == 4
                            || pid == std::process::id();
                        ctx.proposals.push(ActionProposal {
                            key,
                            name: target_name.clone(),
                            role: role.to_string(),
                            verdict: verdict.to_string(),
                            rationale: format!("{ws} · {}", format_bytes(priv_b)),
                            next_step: tr("核对所属窗口后决定", "Verify owning window first")
                                .into(),
                            can_propose_terminate: !is_prot,
                            can_propose_suspend: !is_prot,
                        });
                    }
                }
            }
        }
        "memory_cleanup" => {
            let t0 = Instant::now();
            let (_, s1, ok1) = ctx.execute("get_system_overview", &json!({}));
            traces.push(ToolTraceItem {
                tool_name: "get_system_overview".into(),
                summary: s1,
                duration_ms: t0.elapsed().as_secs_f64() * 1000.0,
                ok: ok1,
            });
            let t1 = Instant::now();
            let (val, s2, ok2) = ctx.execute("list_cleanup_candidates", &json!({ "limit": 5 }));
            traces.push(ToolTraceItem {
                tool_name: "list_cleanup_candidates".into(),
                summary: s2,
                duration_ms: t1.elapsed().as_secs_f64() * 1000.0,
                ok: ok2,
            });

            if zh {
                text.push_str(&format!(
                    "当前物理内存占用 {}%（{} / {}）。\n\n",
                    ctx.snapshot.mem_load_percent,
                    format_bytes(ctx.snapshot.mem_used_bytes),
                    format_bytes(ctx.snapshot.mem_total_bytes)
                ));
            } else {
                text.push_str(&format!(
                    "Physical memory load: {}% ({} / {}).\n\n",
                    ctx.snapshot.mem_load_percent,
                    format_bytes(ctx.snapshot.mem_used_bytes),
                    format_bytes(ctx.snapshot.mem_total_bytes)
                ));
            }
            if let Some(cands) = val.get("candidates_to_review").and_then(|v| v.as_array()) {
                if cands.is_empty() {
                    text.push_str(tr(
                        "未发现显著的非系统高占用待核对进程。",
                        "No notable non-system high-memory review candidates found.",
                    ));
                } else {
                    text.push_str(tr("优先核对项：\n", "Top candidates to review:\n"));
                    for item in cands.iter().take(5) {
                        let pid = item.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let ct = item
                            .get("create_time")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
                        let priv_b = item
                            .get("private_commit_bytes")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let verdict = item
                            .get("local_verdict")
                            .and_then(|v| v.as_str())
                            .unwrap_or(tr("先核对会话", "Verify Session"));
                        text.push_str(&format!(
                            "- {name} (PID {pid}) · {} · {verdict}\n",
                            format_bytes(priv_b)
                        ));
                        let key = ProcessKey {
                            pid,
                            create_time: ct,
                        };
                        let is_prot = ctx.critical_keys.contains(&key)
                            || pid == 0
                            || pid == 4
                            || pid == std::process::id();
                        if ctx.proposals.len() < 3 {
                            ctx.proposals.push(ActionProposal {
                                key,
                                name: name.to_string(),
                                role: role.to_string(),
                                verdict: verdict.to_string(),
                                rationale: format!("{} · {role}", format_bytes(priv_b)),
                                next_step: tr("确认闲置后操作", "Verify idle before stopping")
                                    .into(),
                                can_propose_terminate: !is_prot,
                                can_propose_suspend: !is_prot,
                            });
                        }
                    }
                }
            }
            text.push_str(tr(
                "\n注：私有提交不等于释放的物理内存，系统核心与活跃编辑器已排除。",
                "\nNote: Private Commit does not equal freed physical RAM; critical and active editor processes are excluded.",
            ));
        }
        _ => {
            let t0 = Instant::now();
            if let Some(key) = ctx.pinned_key {
                let (_, sum, ok) = ctx.execute(
                    "inspect_process_attribution",
                    &json!({ "pid": key.pid, "create_time": key.create_time }),
                );
                traces.push(ToolTraceItem {
                    tool_name: "inspect_process_attribution".into(),
                    summary: sum,
                    duration_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    ok,
                });
                if let Some(d) = ctx.dossiers_cache.get(&key).cloned() {
                    let ws = d
                        .workspace
                        .as_ref()
                        .map(|w| w.name.as_str())
                        .unwrap_or(tr("未知", "Unknown"));
                    if zh {
                        text.push_str(&format!(
                            "本地归属结论：{}\n\n{}\n\n归属工作区：{ws}\n{}\n网络：{}",
                            d.verdict.label(),
                            d.session_note,
                            d.parent_summary,
                            d.tcp.describe()
                        ));
                    } else {
                        text.push_str(&format!(
                            "Local assessment: {}\n\n{}\n\nWorkspace: {ws}\n{}\nNetwork: {}",
                            d.verdict.label(),
                            d.session_note,
                            d.parent_summary,
                            d.tcp.describe()
                        ));
                    }

                    let is_prot = ctx.critical_keys.contains(&key)
                        || key.pid == 0
                        || key.pid == 4
                        || key.pid == std::process::id();
                    ctx.proposals.push(ActionProposal {
                        key,
                        name: d.name.clone(),
                        role: d.role.clone(),
                        verdict: d.verdict.label().to_string(),
                        rationale: d.session_note.clone(),
                        next_step: tr(
                            "核对归属后可挂起或结束",
                            "Verify workspace before pausing or stopping",
                        )
                        .into(),
                        can_propose_terminate: !is_prot && d.verdict != LocalVerdict::Keep,
                        can_propose_suspend: !is_prot,
                    });
                }
            } else {
                text.push_str(tr(
                    "请先在左侧选中一个进程。",
                    "Select a process on the left first.",
                ));
            }
        }
    }

    let proposals = std::mem::take(&mut ctx.proposals);
    (traces, text, proposals)
}
