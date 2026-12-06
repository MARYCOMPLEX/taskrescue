# Contributing to TaskRescue

Thank you for considering contributing to TaskRescue. This repository follows strict reliability, safety, and UI restraint standards.

## Development Environment

- Windows 10 or Windows 11 (x86_64)
- Rust stable toolchain (Edition 2024)
- Resource compiler:
  - MSVC toolchain: `rc.exe` (included with Windows SDK; falls back to embedded manifest if unavailable)
  - GNU/MinGW toolchain: `windres` on `PATH`

## Build and Verification

Run all checks locally before opening a pull request:

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --release -- --nocapture
cargo build --release
```

## Engineering Invariants

Any change must preserve the following architectural guarantees:

1. **Five-thread isolation**: The Win32 UI thread must never perform synchronous kernel sampling, PEB memory reads, TCP table queries, process termination waits, or HTTP network I/O.
2. **Handle-verified process actions**: Process identity is always `(PID, CreationTime)`. Suspension and termination must verify `GetProcessTimes` on the opened handle before acting, and protect `PID 0`, `PID 4`, TaskRescue itself, and critical processes (`IsProcessCritical`).
3. **Read-only AI boundary**: Tools exposed to LLMs must remain strictly read-only. Raw command lines and local file paths must never be sent to remote endpoints unless explicitly enabled by the user.
4. **System-follow localization**: User-facing strings must provide both Simplified Chinese (`zh-CN`) and English (`en-US`) variants via `src/i18n.rs`.
5. **Restrained interface and documentation**: Keep the interface focused and free of unnecessary visual clutter. Do not introduce emojis in UI copy, commit messages, or documentation.

## Pull Request Process

1. Open an issue or describe the motivation clearly in the pull request.
2. Keep pull requests scoped to a single cohesive change.
3. Include unit tests or live Windows verification tests for behavioral changes.
4. Ensure all GitHub Actions checks pass.
