# TaskRescue

[English](README.md) | [简体中文](README.zh-CN.md)

TaskRescue is a native Win32 emergency task manager written in Rust. It is designed for two goals: staying immediately responsive when Windows is under severe CPU or memory saturation, and answering the operational question that standard process lists leave unanswered — **which workspace or task a background process belongs to, and what stopping it will affect**.

---

## Core Design Principles

1. **Responsive under heavy system load**
   - Uses a single native Win32/GDI+ double-buffered window with zero browser runtime (no Electron, WebView2, XAML, or COM/WMI dependencies).
   - Stays resident in the system tray at minimal idle memory and wakes instantly on a global hotkey (`Ctrl+Shift+K`, falling back to `Ctrl+Alt+K`).
   - Collects process snapshots with a single `NtQuerySystemInformation(SystemProcessInformation)` syscall into a reusable buffer, avoiding per-process handle enumeration during sampling.

2. **Safe, handle-verified process control**
   - Every process is identified by the tuple `(PID, CreationTime)`, never by PID alone.
   - Before suspending, resuming, or terminating a target, the operations thread verifies `GetProcessTimes` on the opened handle and checks `IsProcessCritical`. If a PID has exited or been reused, execution is aborted.
   - Supports **Freeze Order (`F`)** to stop rows from jumping while metrics continue updating, **Suspend / Resume (`Ctrl+P`)** via `NtSuspendProcess` / `NtResumeProcess` for reversible observation, and **End Process Tree** with a confirmation sheet.
   - When the selected process exits, its row becomes a tombstone placeholder rather than shifting selection onto an adjacent process.

3. **Local process attribution and read-only AI Advisor**
   - Distinguishes identical executable names (such as multiple `node.exe` or `python.exe` instances) by locally inspecting process roles (MCP server, dev server, language server, test runner, compiler, headless browser), inferred workspace, parent process liveness, TCP ports, and short-term resource trends.
   - Provides a collapsible **AI Advisor** drawer (`A`) backed by an OpenAI-compatible streaming client (`WinHTTP`), supporting DeepSeek, OpenAI, local Ollama, or custom endpoints, with automatic offline fallback to local read-only summaries when unconfigured or unreachable.
   - Keeps the interface concise: detailed diagnostics (PEB command lines, TCP tables, trend windows, and evidence gaps) are collected for the agent's read-only tools and tucked behind an optional `Details` toggle rather than cluttering the main view.

4. **Strict privacy and execution boundaries**
   - All tools exposed to the model are strictly read-only. The model cannot directly terminate or suspend any process; it can only emit validated proposals referencing `(PID, CreationTime)` instances observed in the current turn, which still require manual user confirmation.
   - Raw command lines, executable paths, and user directory names remain local by default. Outbound payloads contain only parsed role labels, workspace names, resource summaries, and counts unless the user explicitly enables raw command-line sharing (still redacted for tokens and paths).
   - API keys are stored encrypted in Windows Credential Manager (`CredWriteW` / `CredReadW`), never written to plain-text configuration files.
   - An outbound JSON payload preview is available directly inside Model & Privacy Settings before sending any network request.

5. **System-follow localization**
   - Automatically follows the Windows UI language (`GetUserDefaultUILanguage`), switching cleanly between Simplified Chinese (`zh-CN`) and English (`en-US`), with an optional `--lang zh|en` CLI override.

---

## Architecture Overview

TaskRescue isolates work across five dedicated threads so slow kernel metadata queries, process waits, or network stalls never block the UI:

| Thread | Module | Responsibility |
| --- | --- | --- |
| UI Thread | `src/ui.rs`, `src/ai_ui.rs`, `src/canvas.rs` | Win32 message loop, double-buffered GDI+ rendering, hit-testing, keyboard shortcuts, virtualized process table |
| Sampler Thread | `src/sampler.rs`, `src/nt_snapshot.rs` | Periodic `NtQuerySystemInformation` capture, CPU and I/O rate differencing, atomic snapshot publishing |
| Operations Thread | `src/ops.rs` | Handle-verified `Suspend`, `Resume`, `TerminateOne`, and `TerminateTree` with exit confirmation |
| Local Inspector Thread | `src/inspect.rs`, `src/history.rs` | On-demand PEB command-line/CWD inspection, file version info, `GetExtendedTcpTable`, workspace inference |
| Agent Thread | `src/agent.rs`, `src/tools.rs`, `src/privacy.rs` | Read-only tool execution, `WinHTTP` SSE streaming, capability probing, cancellation, and offline fallback |

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for detailed module specifications and invariants.

---

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+Shift+K` | Global hotkey to summon or bring TaskRescue to the foreground |
| `A` | Toggle the AI Advisor drawer |
| `W` | Toggle Workspace grouping view |
| `Tab` | Toggle between Full Monitor and Spotlight HUD mode |
| `?` | Toggle quick local explanation strip in Spotlight HUD mode |
| `Ctrl+F` | Focus process / workspace / PID filter |
| `F` | Freeze or unfreeze row order (metrics continue updating) |
| `Ctrl+P` | Suspend or resume the selected process |
| `Delete` | Open verified termination confirmation for the selected process |
| `Shift+Delete` | Open verified process-tree termination confirmation |
| `Up` / `Down` / `PgUp` / `PgDn` | Navigate process list |
| `F5` | Request immediate snapshot refresh |
| `Esc` | Clear filter, close modal, or minimize to system tray |
| `Ctrl+Q` | Exit TaskRescue (resumes any processes suspended by this session) |

---

## Command-Line Options

```text
taskrescue.exe [OPTIONS]

Options:
  --tray                     Start minimized in the system tray
  --hud                      Start in compact Spotlight HUD mode
  --ai                       Start with the AI Advisor drawer expanded
  --workspace                Start in Workspace grouping view
  --dark                     Force Dark theme
  --light                    Force Light theme
  --lang <zh|en>             Override system UI language detection
  --stall-sampler-ms <MS>    Inject a one-shot sampler stall on startup for responsiveness testing

System Integration Commands (headless, exit immediately):
  --install-autostart        Register HKCU login auto-start (--tray, no UAC required)
  --uninstall-autostart      Remove HKCU login auto-start
  --replace-taskmgr          Redirect Windows Task Manager (IFEO taskmgr.exe Debugger; requires Administrator)
  --restore-taskmgr          Restore default Windows Task Manager (removes IFEO entry; requires Administrator)
  --exe <PATH>               Optional target executable path for --install-autostart / --replace-taskmgr
```

## Windows System Integration

Both integration options can be toggled directly from the system tray right-click menu or via CLI:

- **Start with Windows (Tray)**: Writes `"<exe>" --tray` to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TaskRescue`. No administrator privileges required.
- **Replace Windows Task Manager**: Uses Windows' official Image File Execution Options (`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe`, `Debugger` value), the same mechanism used by Microsoft Sysinternals Process Explorer. Once enabled, clicking **Task Manager** in the Windows 11 taskbar right-click menu or pressing `Ctrl+Shift+Esc` immediately wakes the resident TaskRescue instance. Toggling it off removes the IFEO entry and restores default Windows Task Manager. Enabling or restoring this setting requests a one-time UAC elevation while keeping normal TaskRescue execution at standard user privileges.

---

## Building from Source

### Requirements

- Windows 10 or Windows 11 (`x86_64`)
- Rust stable toolchain (Edition 2024)
- Windows resource compiler:
  - MSVC target: `rc.exe` from Windows SDK (falls back to embedded manifest if unavailable)
  - GNU/MinGW target: `windres` on `PATH`

### Build and Test

```powershell
# Format check and strict lints
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings

# Run unit tests and live Windows verification tests
cargo test --release -- --nocapture

# Build optimized release binary
cargo build --release
```

The compiled executable is placed at `target/release/taskrescue.exe`.

---

## Privilege Boundaries and Limitations

TaskRescue runs as a standard user (`asInvoker`) by default without triggering a UAC prompt on startup:

- **Standard-privilege processes** owned by the current user can be inspected (image path, PEB command line, working directory, TCP ports), suspended, resumed, and terminated.
- **Elevated or protected processes** (such as Administrator services, PPL security processes, or system kernel components) remain visible in the NT snapshot for CPU, memory, and I/O monitoring, while extended PEB reads and control actions are honestly reported as access-denied or blocked by local safety policy.
- **Session visibility**: Local inspection can identify a process role (for example, an MCP server) and workspace, but stdio-based tools without TCP sockets may still be actively attached to an editor or agent session. TaskRescue surfaces this uncertainty explicitly instead of claiming a process is safe to terminate.

---

## License

Released under the [MIT License](LICENSE).
