# TaskRescue Architecture

This document describes the internal architecture, thread boundaries, safety invariants, and data flows of TaskRescue.

---

## 1. Threading and Isolation Model

TaskRescue separates rendering, kernel sampling, process control, metadata inspection, and LLM networking into five independent threads:

```text
+-----------------------------------------------------------------------+
|                         UI Thread (Win32)                             |
|  - Double-buffered GDI+ canvas (src/canvas.rs, src/theme.rs)          |
|  - Virtualized process list & stable selection (src/view_model.rs)    |
|  - Collapsible AI Advisor drawer & modals (src/ai_ui.rs)              |
|  - Never blocks on kernel sampling, PEB reads, WaitForSingleObject,   |
|    or network I/O                                                     |
+-------+------------------+------------------+------------------+------+
        |                  |                  |                  |
        v                  v                  v                  v
+---------------+  +---------------+  +---------------+  +---------------+
| Sampler       |  | Operations    |  | Inspector     |  | Agent         |
| Thread        |  | Thread        |  | Thread        |  | Thread        |
| (sampler.rs)  |  | (ops.rs)      |  | (inspect.rs)  |  | (agent.rs)    |
+---------------+  +---------------+  +---------------+  +---------------+
| Single NT     |  | OpenProcess   |  | Bounded queue |  | Read-only     |
| syscall snap  |  | + CreateTime  |  | PEB cmd/CWD,  |  | tools.rs,     |
| + rate differ |  | + Critical    |  | VersionInfo,  |  | WinHTTP SSE,  |
| -> atomic Arc |  | check + wait  |  | TCP table     |  | offline mode  |
+---------------+  +---------------+  +---------------+  +---------------+
```

Every background worker communicates back to the UI thread through lock-minimal queues and `PostMessageW` notifications (`WM_APP + N`). Even if the sampler thread stalls, a target process hangs during exit, or a remote LLM endpoint times out, the UI thread remains responsive and process termination stays operational.

---

## 2. Kernel Snapshot Engine (`src/nt_snapshot.rs`, `src/sampler.rs`)

- **Syscall**: Calls `NtQuerySystemInformation(SystemProcessInformation = 5)` into a dynamically grown, reused byte buffer.
- **Bounds checking**: Every `NextEntryOffset` and `UNICODE_STRING` buffer pointer/length is validated against the returned byte count to prevent malformed offset loops or out-of-bounds reads.
- **Identity tuple**: Extracts `(UniqueProcessId, CreateTime)` directly from `SYSTEM_PROCESS_INFORMATION` to construct `ProcessKey`.
- **Rate calculation**: `SnapshotDiffer` tracks per-`ProcessKey` kernel+user CPU time and I/O byte counters across snapshots. On the first sample or after a system sleep/resume gap exceeding 10 seconds, rates emit `None` rather than synthetic spikes. `None` always sorts below `0.0%`.
- **Adaptive cadence**: Samples at 1000 ms while the window is visible, and throttles to 5000 ms (interruptible on hotkey wakeup) when hidden in the system tray.

---

## 3. Stable Selection and View Model (`src/view_model.rs`)

- **Stable selection**: Selection tracks `ProcessKey`, not visual row index.
- **Freeze Order (`F`)**: Locks the visible row ordering (`Vec<ProcessKey>`) while continuing to refresh numeric columns in place.
- **Tombstone rows**: If the currently selected process disappears from a newly published snapshot, it remains visible as an exited tombstone row until the user explicitly moves selection, preventing accidental termination of the next process in the list.
- **Workspace grouping (`W`)**: Merges asynchronous workspace/role annotations from `InspectorHandle` into the table without blocking snapshot refresh.

---

## 4. Handle-Verified Process Operations (`src/ops.rs`)

Before acting on any `ProcessKey`:

1. Rejects `PID 0`, `PID 4`, and `std::process::id()`.
2. Opens a process handle with minimum required access (`PROCESS_QUERY_LIMITED_INFORMATION` plus `PROCESS_TERMINATE` or `PROCESS_SUSPEND_RESUME`).
3. Queries `GetProcessTimes` on the opened handle and compares `CreationTime` bit-for-bit against `ProcessKey.create_time`. Any mismatch returns `IdentityMismatch` and performs no action.
4. Calls `IsProcessCritical` when available; critical system processes are never terminated or suspended.
5. For termination, fires an `on_requested` transition immediately after `TerminateProcess`, then waits up to the timeout with `WaitForSingleObject` to distinguish `ConfirmedExited` from `TimedOutStillAlive`.
6. Tracks processes suspended during the current TaskRescue session and automatically resumes them on clean application exit (`Ctrl+Q`).

---

## 5. Local Process Attribution and History (`src/inspect.rs`, `src/history.rs`)

- **Zero-wait local attribution**: Runs asynchronously on a coalescing worker thread (`InspectorHandle`) so rapidly moving selection cancels stale inspections.
- **Metadata sources**:
  - `QueryFullProcessImageNameW` for executable path.
  - 64-bit remote PEB read (`NtQueryInformationProcess` + `ReadProcessMemory` on `RTL_USER_PROCESS_PARAMETERS`) for `CommandLine` and `CurrentDirectory.DosPath` when permitted.
  - `GetFileVersionInfoW` / `VerQueryValueW` for `CompanyName` and `FileDescription`.
  - `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL)` for IPv4 listening ports and established connection counts.
  - Parent liveness validation requiring both `parent.pid == child.parent_pid` and `parent.create_time <= child.create_time` (guarding against Windows PID reuse).
- **Workspace inference**: Parses working directory and quote-aware non-`argv[0]` filesystem arguments while filtering OS install directories (`Windows`, `Program Files`, `AppData`, `Temp`) and truncating before dependency directories (`node_modules`, `target`, `.venv`, `.git`).
- **History ring buffer (`ProcessHistory`)**: Stores periodic samples per `ProcessKey` and requires at least 3 samples spanning at least 10 seconds before reporting growth trends; otherwise reports insufficient history honestly.

---

## 6. Read-Only AI Advisor and Privacy Boundary (`src/tools.rs`, `src/agent.rs`, `src/privacy.rs`)

### Read-Only Tool Surface

The agent exposes seven read-only functions via OpenAI function-calling schema:

1. `get_system_overview` — CPU load, physical memory, total I/O, process count, snapshot freshness.
2. `find_processes` — Search live snapshot by name, PID, or metric.
3. `inspect_process_attribution` — Structured local attribution dossier for an instance.
4. `compare_same_name_processes` — Side-by-side comparison of all instances sharing an executable name.
5. `get_process_trend` — Historical private commit and CPU statistics from `ProcessHistory`.
6. `list_cleanup_candidates` — Candidate review list separating high-usage non-system items from active/protected items.
7. `propose_actions` — Registers validated `ActionProposal` records for UI rendering only; never executes any OS action.

### Security and Privacy Controls

- **Observed-key enforcement**: `ToolContext` maintains `observed_keys: HashSet<ProcessKey>`. `propose_actions` rejects any proposal whose `(PID, CreationTime)` was not observed in tool outputs during the same turn.
- **Local policy override**: Even if a model suggests terminating or suspending a protected or self process, `can_propose_terminate` and `can_propose_suspend` are forced to `false` locally.
- **Default outbound minimization**: `ProcessDossier::to_outbound_fact(send_raw_cmdline)` omits raw command lines and local file paths when `send_raw_cmdline == false`. When enabled, `redact_sensitive_text` scrubs bearer tokens, API key patterns, password flags, and `C:\Users\<name>\` segments.
- **Credential storage**: API keys are stored via Windows Credential Manager under target `TaskRescue/AiApiKey` (`CRED_PERSIST_LOCAL_MACHINE` / `CRED_PERSIST_ENTERPRISE` user-scoped credential). Non-secret preferences are stored at `%APPDATA%\TaskRescue\ai_config.json`.
- **Target pinning**: Each analysis run pins `(run_id, pinned_key)`. Late streaming chunks from cancelled or superseded runs are ignored, and switching the selected row in the process list does not corrupt the active answer.

---

## 7. Localization and Typography (`src/i18n.rs`, `src/canvas.rs`, `src/theme.rs`)

- **Language selection**: Calls `GetUserDefaultUILanguage()` at startup (primary language ID `0x04` maps to `Lang::Zh`, all others to `Lang::En`), overridable via `--lang zh|en`.
- **Font selection**: Probes installed fonts at runtime via `EnumFontFamiliesExW`:
  - Chinese UI: prefers `Noto Sans SC` -> `Microsoft YaHei UI` -> `Segoe UI`.
  - English UI: prefers `Segoe UI Variable Text` / `Segoe UI Variable Display` -> `Segoe UI`.
  - Tabular ASCII numerics (PID, CPU%, RAM, I/O): prefers `Cascadia Mono` -> `Consolas`, never applied to strings containing CJK glyphs so Windows GDI does not fall back to raster/SimSun fonts.
- **Dual clipping**: `Painter::set_clip` synchronizes both GDI+ (`GdipSetClipRectI`) and GDI (`SelectClipRgn`) clip regions so scrollable cards and text never bleed across panel boundaries.

---

## 8. Windows System Integration (`src/system_integration.rs`)

- **Auto-start (`HKCU`)**: Writes `"<exe>" --tray` to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TaskRescue`. No UAC required.
- **Task Manager Replacement (`HKLM` IFEO)**: Writes `"<exe>"` to `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` (`Debugger`, accessed with `KEY_WOW64_64KEY`). When toggled from a standard-privilege tray menu, TaskRescue delegates only the single registry update through `ShellExecuteW(..., "runas", ...)` running `--replace-taskmgr` or `--restore-taskmgr`. Restoring deletes `Debugger` and removes the `taskmgr.exe` key when empty.
- **Cross-IL single-instance wakeup**: The primary window permits `WM_APP_SHOW_WINDOW` via `ChangeWindowMessageFilterEx(MSGFLT_ALLOW)`. Secondary visible launches (such as IFEO redirects from the taskbar menu or `Ctrl+Shift+Esc`) detect `ERROR_ALREADY_EXISTS` on `Local\TaskRescue_SingleInstance_Mutex_v1`, call `AllowSetForegroundWindow`, post `WM_APP_SHOW_WINDOW`, and exit immediately. Duplicate `--tray` launches exit silently without raising the window.

