use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, HANDLE,
    HWND, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, IsProcessCritical, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::i18n::is_zh;
use crate::model::{ProcessKey, to_wide};

const STATUS_SUCCESS: i32 = 0;
const DEFAULT_CONFIRM_WAIT: Duration = Duration::from_millis(2500);

type NtProcessHandleFn = unsafe extern "system" fn(process_handle: HANDLE) -> i32;

fn get_nt_suspend_process() -> Option<NtProcessHandleFn> {
    static FN: OnceLock<Option<NtProcessHandleFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let module = GetModuleHandleW(to_wide("ntdll.dll").as_ptr());
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, c"NtSuspendProcess".as_ptr().cast())
            .map(|p| std::mem::transmute::<_, NtProcessHandleFn>(p))
    })
}

fn get_nt_resume_process() -> Option<NtProcessHandleFn> {
    static FN: OnceLock<Option<NtProcessHandleFn>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let module = GetModuleHandleW(to_wide("ntdll.dll").as_ptr());
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, c"NtResumeProcess".as_ptr().cast())
            .map(|p| std::mem::transmute::<_, NtProcessHandleFn>(p))
    })
}

/// RAII wrapper ensuring process handles are always closed on every return path.
pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub fn from_raw(handle: HANDLE) -> Self {
        Self(handle)
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyOpenError {
    RefusedSelf,
    RefusedCritical,
    AlreadyExited,
    AccessDenied,
    IdentityMismatch { actual_create_time: u64 },
    OsError(u32),
}

/// Open a process handle and strictly verify `(PID, CreationTime)` and non-critical status
/// on that exact same handle before any mutating operation.
pub fn open_and_verify(
    key: ProcessKey,
    desired_access: u32,
) -> Result<OwnedHandle, VerifyOpenError> {
    if key.pid == std::process::id() {
        return Err(VerifyOpenError::RefusedSelf);
    }
    if key.pid == 0 || key.pid == 4 {
        return Err(VerifyOpenError::RefusedCritical);
    }

    let flags = desired_access | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let handle = unsafe { OpenProcess(flags, 0, key.pid) };
    if handle.is_null() {
        let err = unsafe { GetLastError() };
        return match err {
            ERROR_INVALID_PARAMETER => Err(VerifyOpenError::AlreadyExited),
            ERROR_ACCESS_DENIED => Err(VerifyOpenError::AccessDenied),
            other => Err(VerifyOpenError::OsError(other)),
        };
    }
    let owned = OwnedHandle(handle);

    let actual_ct = unsafe { query_handle_creation_time(owned.raw()) }?;
    if actual_ct != key.create_time {
        return Err(VerifyOpenError::IdentityMismatch {
            actual_create_time: actual_ct,
        });
    }

    if unsafe { WaitForSingleObject(owned.raw(), 0) } == WAIT_OBJECT_0 {
        return Err(VerifyOpenError::AlreadyExited);
    }

    let mut is_critical: i32 = 0;
    let ok = unsafe { IsProcessCritical(owned.raw(), &mut is_critical) };
    if ok == 0 {
        // Conservatively refuse if we cannot confirm whether the process is critical.
        let err = unsafe { GetLastError() };
        return if err == ERROR_ACCESS_DENIED {
            Err(VerifyOpenError::AccessDenied)
        } else {
            Err(VerifyOpenError::OsError(err))
        };
    }
    if is_critical != 0 {
        return Err(VerifyOpenError::RefusedCritical);
    }

    Ok(owned)
}

/// # Safety
/// `handle` must be a valid Windows process handle with `PROCESS_QUERY_LIMITED_INFORMATION`
/// (or the pseudo-handle returned by `GetCurrentProcess`).
pub unsafe fn query_handle_creation_time(handle: HANDLE) -> Result<u64, VerifyOpenError> {
    let zero_ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut create = zero_ft;
    let mut exit = zero_ft;
    let mut kernel = zero_ft;
    let mut user = zero_ft;
    let ok = unsafe { GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return if err == ERROR_ACCESS_DENIED {
            Err(VerifyOpenError::AccessDenied)
        } else {
            Err(VerifyOpenError::OsError(err))
        };
    }
    Ok(((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminateOutcome {
    ConfirmedExited,
    RequestedStillRunning,
    AlreadyExited,
    IdentityMismatch { actual_create_time: u64 },
    RefusedSelf,
    RefusedCritical,
    AccessDenied,
    Failed(u32),
}

impl From<VerifyOpenError> for TerminateOutcome {
    fn from(e: VerifyOpenError) -> Self {
        match e {
            VerifyOpenError::RefusedSelf => TerminateOutcome::RefusedSelf,
            VerifyOpenError::RefusedCritical => TerminateOutcome::RefusedCritical,
            VerifyOpenError::AlreadyExited => TerminateOutcome::AlreadyExited,
            VerifyOpenError::AccessDenied => TerminateOutcome::AccessDenied,
            VerifyOpenError::IdentityMismatch { actual_create_time } => {
                TerminateOutcome::IdentityMismatch { actual_create_time }
            }
            VerifyOpenError::OsError(c) => TerminateOutcome::Failed(c),
        }
    }
}

/// Synchronously verify identity, call TerminateProcess, notify optional callback on request,
/// then wait up to `confirm_wait` to distinguish "requested" from "confirmed exited".
pub fn terminate_verified_process<F>(
    key: ProcessKey,
    confirm_wait: Duration,
    mut on_requested: F,
) -> TerminateOutcome
where
    F: FnMut(),
{
    let handle = match open_and_verify(key, PROCESS_TERMINATE) {
        Ok(h) => h,
        Err(e) => return e.into(),
    };

    let ok = unsafe { TerminateProcess(handle.raw(), 1) };
    if ok == 0 {
        if unsafe { WaitForSingleObject(handle.raw(), 0) } == WAIT_OBJECT_0 {
            return TerminateOutcome::AlreadyExited;
        }
        let err = unsafe { GetLastError() };
        return if err == ERROR_ACCESS_DENIED {
            TerminateOutcome::AccessDenied
        } else {
            TerminateOutcome::Failed(err)
        };
    }

    on_requested();

    let wait_ms = confirm_wait.as_millis().min(u32::MAX as u128) as u32;
    match unsafe { WaitForSingleObject(handle.raw(), wait_ms) } {
        WAIT_OBJECT_0 => TerminateOutcome::ConfirmedExited,
        WAIT_TIMEOUT => TerminateOutcome::RequestedStillRunning,
        _ => TerminateOutcome::RequestedStillRunning,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuspendOutcome {
    Ok,
    AlreadyExited,
    IdentityMismatch { actual_create_time: u64 },
    RefusedSelf,
    RefusedCritical,
    AccessDenied,
    UnsupportedApi,
    NtFailed(i32),
    Failed(u32),
}

impl From<VerifyOpenError> for SuspendOutcome {
    fn from(e: VerifyOpenError) -> Self {
        match e {
            VerifyOpenError::RefusedSelf => SuspendOutcome::RefusedSelf,
            VerifyOpenError::RefusedCritical => SuspendOutcome::RefusedCritical,
            VerifyOpenError::AlreadyExited => SuspendOutcome::AlreadyExited,
            VerifyOpenError::AccessDenied => SuspendOutcome::AccessDenied,
            VerifyOpenError::IdentityMismatch { actual_create_time } => {
                SuspendOutcome::IdentityMismatch { actual_create_time }
            }
            VerifyOpenError::OsError(c) => SuspendOutcome::Failed(c),
        }
    }
}

pub fn suspend_verified_process(key: ProcessKey) -> SuspendOutcome {
    let Some(suspend_fn) = get_nt_suspend_process() else {
        return SuspendOutcome::UnsupportedApi;
    };
    let handle = match open_and_verify(key, PROCESS_SUSPEND_RESUME) {
        Ok(h) => h,
        Err(e) => return e.into(),
    };
    let st = unsafe { suspend_fn(handle.raw()) };
    if st == STATUS_SUCCESS {
        SuspendOutcome::Ok
    } else {
        SuspendOutcome::NtFailed(st)
    }
}

pub fn resume_verified_process(key: ProcessKey) -> SuspendOutcome {
    let Some(resume_fn) = get_nt_resume_process() else {
        return SuspendOutcome::UnsupportedApi;
    };
    let handle = match open_and_verify(key, PROCESS_SUSPEND_RESUME) {
        Ok(h) => h,
        Err(e) => return e.into(),
    };
    let st = unsafe { resume_fn(handle.raw()) };
    if st == STATUS_SUCCESS {
        SuspendOutcome::Ok
    } else {
        SuspendOutcome::NtFailed(st)
    }
}

#[derive(Clone, Debug)]
pub enum OpCommand {
    TerminateOne {
        key: ProcessKey,
        name: String,
    },
    TerminateTree {
        root_name: String,
        targets: Vec<(ProcessKey, String)>,
    },
    SuspendOne {
        key: ProcessKey,
        name: String,
    },
    ResumeOne {
        key: ProcessKey,
        name: String,
    },
    ResumeAllTracked,
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum OpEvent {
    Status {
        text: String,
        request_sampler_refresh: bool,
    },
    KillPending {
        key: ProcessKey,
    },
    KillFinished {
        key: ProcessKey,
        exited: bool,
        message: String,
    },
    TreeFinished {
        keys: Vec<ProcessKey>,
        message: String,
    },
    SuspendedChanged {
        key: ProcessKey,
        suspended: bool,
        message: String,
    },
}

/// Independent process-operation worker thread.
/// Completely decoupled from the sampler thread so kill/suspend works even if sampling stalls.
pub struct OpsHandle {
    tx: Sender<OpCommand>,
    shared: Arc<OpsShared>,
    thread: Option<JoinHandle<()>>,
}

struct OpsShared {
    ui_hwnd: AtomicIsize,
    notify_msg: u32,
    events: Mutex<VecDeque<OpEvent>>,
    tracked_suspended: Mutex<HashSet<ProcessKey>>,
}

impl OpsHandle {
    pub fn start(notify_msg: u32) -> Self {
        let (tx, rx) = mpsc::channel::<OpCommand>();
        let shared = Arc::new(OpsShared {
            ui_hwnd: AtomicIsize::new(0),
            notify_msg,
            events: Mutex::new(VecDeque::new()),
            tracked_suspended: Mutex::new(HashSet::new()),
        });
        let bg = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("taskrescue-ops".to_string())
            .spawn(move || ops_loop(rx, bg))
            .expect("failed to spawn ops thread");

        Self {
            tx,
            shared,
            thread: Some(thread),
        }
    }

    pub fn attach_hwnd(&self, hwnd: HWND) {
        self.shared.ui_hwnd.store(hwnd as isize, Ordering::Release);
    }

    pub fn send(&self, cmd: OpCommand) {
        let _ = self.tx.send(cmd);
    }

    pub fn drain_events(&self) -> Vec<OpEvent> {
        let mut q = self.shared.events.lock().unwrap();
        q.drain(..).collect()
    }

    pub fn tracked_suspended_count(&self) -> usize {
        self.shared.tracked_suspended.lock().unwrap().len()
    }

    /// Resume any processes suspended by TaskRescue and shut down the ops worker.
    pub fn shutdown_and_resume_all(&mut self) {
        let _ = self.tx.send(OpCommand::ResumeAllTracked);
        let _ = self.tx.send(OpCommand::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for OpsHandle {
    fn drop(&mut self) {
        self.shutdown_and_resume_all();
    }
}

impl OpsShared {
    fn push_event(&self, ev: OpEvent) {
        self.events.lock().unwrap().push_back(ev);
        let raw = self.ui_hwnd.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, self.notify_msg, 0, 0);
            }
        }
    }
}

fn ops_loop(rx: mpsc::Receiver<OpCommand>, shared: Arc<OpsShared>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            OpCommand::Shutdown => break,
            OpCommand::TerminateOne { key, name } => {
                handle_terminate_one(&shared, key, &name);
            }
            OpCommand::TerminateTree { root_name, targets } => {
                handle_terminate_tree(&shared, &root_name, &targets);
            }
            OpCommand::SuspendOne { key, name } => {
                handle_suspend_one(&shared, key, &name);
            }
            OpCommand::ResumeOne { key, name } => {
                handle_resume_one(&shared, key, &name);
            }
            OpCommand::ResumeAllTracked => {
                let keys: Vec<ProcessKey> = {
                    let mut set = shared.tracked_suspended.lock().unwrap();
                    set.drain().collect()
                };
                for key in keys {
                    let _ = resume_verified_process(key);
                }
            }
        }
    }
}

fn handle_terminate_one(shared: &OpsShared, key: ProcessKey, name: &str) {
    let zh = is_zh();
    let outcome = terminate_verified_process(key, DEFAULT_CONFIRM_WAIT, || {
        shared.push_event(OpEvent::KillPending { key });
        shared.push_event(OpEvent::Status {
            text: if zh {
                format!("已请求结束 {name} (PID {})，正在确认退出…", key.pid)
            } else {
                format!(
                    "Termination requested for {name} (PID {}), awaiting exit...",
                    key.pid
                )
            },
            request_sampler_refresh: false,
        });
    });

    if matches!(
        outcome,
        TerminateOutcome::ConfirmedExited | TerminateOutcome::AlreadyExited
    ) {
        shared.tracked_suspended.lock().unwrap().remove(&key);
    }

    let (exited, message) = match outcome {
        TerminateOutcome::ConfirmedExited => (
            true,
            if zh {
                format!("已确认退出：{name} (PID {})", key.pid)
            } else {
                format!("Confirmed exited: {name} (PID {})", key.pid)
            },
        ),
        TerminateOutcome::RequestedStillRunning => (
            false,
            if zh {
                format!(
                    "已发送结束请求但尚未退出：{name} (PID {})（可能阻塞在内核 I/O）",
                    key.pid
                )
            } else {
                format!(
                    "Terminate sent, still running: {name} (PID {}) (may be blocked in kernel I/O)",
                    key.pid
                )
            },
        ),
        TerminateOutcome::AlreadyExited => (
            true,
            if zh {
                format!("目标已自行退出：{name} (PID {})", key.pid)
            } else {
                format!("Already exited: {name} (PID {})", key.pid)
            },
        ),
        TerminateOutcome::IdentityMismatch { .. } => (
            false,
            if zh {
                format!(
                    "已中止操作：PID {} 创建时间不符（已被新进程复用），未误杀",
                    key.pid
                )
            } else {
                format!(
                    "Aborted: PID {} creation time mismatch (PID reused); no process terminated",
                    key.pid
                )
            },
        ),
        TerminateOutcome::RefusedSelf => (
            false,
            if zh {
                "已拦截：不能结束 TaskRescue 自身".to_string()
            } else {
                "Blocked: cannot terminate TaskRescue itself".to_string()
            },
        ),
        TerminateOutcome::RefusedCritical => (
            false,
            if zh {
                format!(
                    "已拦截：{name} (PID {}) 为系统关键进程，终止会导致蓝屏",
                    key.pid
                )
            } else {
                format!(
                    "Blocked: {name} (PID {}) is a critical system process",
                    key.pid
                )
            },
        ),
        TerminateOutcome::AccessDenied => (
            false,
            if zh {
                format!(
                    "权限不足：无法结束 {name} (PID {})（目标可能为管理员或受保护进程）",
                    key.pid
                )
            } else {
                format!(
                    "Access denied: cannot terminate {name} (PID {}) (elevated or protected)",
                    key.pid
                )
            },
        ),
        TerminateOutcome::Failed(code) => (
            false,
            if zh {
                format!("结束失败：{name} (PID {})（Win32 错误码 {code}）", key.pid)
            } else {
                format!(
                    "Terminate failed: {name} (PID {}) (Win32 error {code})",
                    key.pid
                )
            },
        ),
    };

    shared.push_event(OpEvent::KillFinished {
        key,
        exited,
        message,
    });
}

fn handle_terminate_tree(shared: &OpsShared, root_name: &str, targets: &[(ProcessKey, String)]) {
    let total = targets.len();
    if total == 0 {
        shared.push_event(OpEvent::Status {
            text: format!("未在当前快照中找到进程树目标：{root_name}"),
            request_sampler_refresh: false,
        });
        return;
    }

    let mut pending_handles: Vec<(ProcessKey, OwnedHandle)> = Vec::new();
    let mut already_exited = 0usize;
    let mut denied = 0usize;
    let mut mismatch = 0usize;
    let mut refused = 0usize;
    let mut failed = 0usize;

    // Issue TerminateProcess to every verified handle first, then wait with a shared deadline.
    for (key, _) in targets {
        match open_and_verify(*key, PROCESS_TERMINATE) {
            Ok(handle) => {
                let ok = unsafe { TerminateProcess(handle.raw(), 1) };
                if ok != 0 {
                    shared.push_event(OpEvent::KillPending { key: *key });
                    pending_handles.push((*key, handle));
                } else if unsafe { WaitForSingleObject(handle.raw(), 0) } == WAIT_OBJECT_0 {
                    already_exited += 1;
                    shared.tracked_suspended.lock().unwrap().remove(key);
                } else {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_ACCESS_DENIED {
                        denied += 1;
                    } else {
                        failed += 1;
                    }
                }
            }
            Err(VerifyOpenError::AlreadyExited) => {
                already_exited += 1;
                shared.tracked_suspended.lock().unwrap().remove(key);
            }
            Err(VerifyOpenError::AccessDenied) => denied += 1,
            Err(VerifyOpenError::IdentityMismatch { .. }) => mismatch += 1,
            Err(VerifyOpenError::RefusedSelf | VerifyOpenError::RefusedCritical) => refused += 1,
            Err(VerifyOpenError::OsError(_)) => failed += 1,
        }
    }

    let zh = is_zh();
    if !pending_handles.is_empty() {
        shared.push_event(OpEvent::Status {
            text: if zh {
                format!(
                    "已向进程树 {root_name} 的 {} / {total} 个进程发送结束请求，正在确认退出…",
                    pending_handles.len()
                )
            } else {
                format!(
                    "Requested termination for {} / {total} processes in tree {root_name}, awaiting exit...",
                    pending_handles.len()
                )
            },
            request_sampler_refresh: false,
        });
    }

    let deadline = Instant::now() + DEFAULT_CONFIRM_WAIT;
    let mut confirmed = 0usize;
    let mut still_running = 0usize;

    for (key, handle) in pending_handles {
        let rem = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u32::MAX as u128) as u32;
        if unsafe { WaitForSingleObject(handle.raw(), rem) } == WAIT_OBJECT_0 {
            confirmed += 1;
            shared.tracked_suspended.lock().unwrap().remove(&key);
        } else {
            still_running += 1;
        }
    }

    let mut parts = vec![if zh {
        format!("进程树 {root_name}：发现 {total}")
    } else {
        format!("Process tree {root_name}: found {total}")
    }];
    if confirmed > 0 {
        parts.push(if zh {
            format!("已确认退出 {confirmed}")
        } else {
            format!("exited {confirmed}")
        });
    }
    if already_exited > 0 {
        parts.push(if zh {
            format!("已自行退出 {already_exited}")
        } else {
            format!("already exited {already_exited}")
        });
    }
    if still_running > 0 {
        parts.push(if zh {
            format!("请求未决 {still_running}")
        } else {
            format!("still running {still_running}")
        });
    }
    if denied > 0 {
        parts.push(if zh {
            format!("权限不足 {denied}")
        } else {
            format!("access denied {denied}")
        });
    }
    if mismatch > 0 {
        parts.push(if zh {
            format!("身份不符跳过 {mismatch}")
        } else {
            format!("identity mismatch {mismatch}")
        });
    }
    if refused > 0 {
        parts.push(if zh {
            format!("安全拦截 {refused}")
        } else {
            format!("protected {refused}")
        });
    }
    if failed > 0 {
        parts.push(if zh {
            format!("失败 {failed}")
        } else {
            format!("failed {failed}")
        });
    }

    shared.push_event(OpEvent::TreeFinished {
        keys: targets.iter().map(|(k, _)| *k).collect(),
        message: parts.join(if zh { "，" } else { ", " }),
    });
}

fn handle_suspend_one(shared: &OpsShared, key: ProcessKey, name: &str) {
    let zh = is_zh();
    match suspend_verified_process(key) {
        SuspendOutcome::Ok => {
            shared.tracked_suspended.lock().unwrap().insert(key);
            shared.push_event(OpEvent::SuspendedChanged {
                key,
                suspended: true,
                message: if zh {
                    format!(
                        "已挂起：{name} (PID {})（按 Ctrl+P 可恢复；挂起不会释放内存）",
                        key.pid
                    )
                } else {
                    format!(
                        "Suspended: {name} (PID {}) (Ctrl+P to resume; suspension does not free memory)",
                        key.pid
                    )
                },
            });
        }
        other => {
            shared.push_event(OpEvent::Status {
                text: format_suspend_err(if zh { "挂起" } else { "Suspend" }, name, key, other),
                request_sampler_refresh: false,
            });
        }
    }
}

fn handle_resume_one(shared: &OpsShared, key: ProcessKey, name: &str) {
    let zh = is_zh();
    match resume_verified_process(key) {
        SuspendOutcome::Ok => {
            shared.tracked_suspended.lock().unwrap().remove(&key);
            shared.push_event(OpEvent::SuspendedChanged {
                key,
                suspended: false,
                message: if zh {
                    format!("已恢复运行：{name} (PID {})", key.pid)
                } else {
                    format!("Resumed: {name} (PID {})", key.pid)
                },
            });
        }
        SuspendOutcome::AlreadyExited => {
            shared.tracked_suspended.lock().unwrap().remove(&key);
            shared.push_event(OpEvent::SuspendedChanged {
                key,
                suspended: false,
                message: if zh {
                    format!("目标已退出：{name} (PID {})", key.pid)
                } else {
                    format!("Target exited: {name} (PID {})", key.pid)
                },
            });
        }
        other => {
            shared.push_event(OpEvent::Status {
                text: format_suspend_err(if zh { "恢复" } else { "Resume" }, name, key, other),
                request_sampler_refresh: false,
            });
        }
    }
}

fn format_suspend_err(verb: &str, name: &str, key: ProcessKey, err: SuspendOutcome) -> String {
    let zh = is_zh();
    match err {
        SuspendOutcome::Ok => unreachable!(),
        SuspendOutcome::AlreadyExited => {
            if zh {
                format!("{verb}取消：目标 {name} (PID {}) 已退出", key.pid)
            } else {
                format!("{verb} cancelled: {name} (PID {}) already exited", key.pid)
            }
        }
        SuspendOutcome::IdentityMismatch { .. } => {
            if zh {
                format!("{verb}已中止：PID {} 创建时间不符（PID 已复用）", key.pid)
            } else {
                format!("{verb} aborted: PID {} creation time mismatch", key.pid)
            }
        }
        SuspendOutcome::RefusedSelf => {
            if zh {
                format!("已拦截：不能{verb} TaskRescue 自身")
            } else {
                format!("Blocked: cannot {verb} TaskRescue itself")
            }
        }
        SuspendOutcome::RefusedCritical => {
            if zh {
                format!(
                    "已拦截：{name} (PID {}) 为系统关键进程，禁止{verb}",
                    key.pid
                )
            } else {
                format!(
                    "Blocked: {name} (PID {}) is a critical system process",
                    key.pid
                )
            }
        }
        SuspendOutcome::AccessDenied => {
            if zh {
                format!("权限不足：无法{verb} {name} (PID {})", key.pid)
            } else {
                format!("Access denied: cannot {verb} {name} (PID {})", key.pid)
            }
        }
        SuspendOutcome::UnsupportedApi => {
            if zh {
                format!("当前系统缺少 ntdll {verb} 接口")
            } else {
                format!("System missing ntdll {verb} API")
            }
        }
        SuspendOutcome::NtFailed(st) => {
            format!(
                "{verb}: {name} (PID {}) (NTSTATUS 0x{:08X})",
                key.pid, st as u32
            )
        }
        SuspendOutcome::Failed(code) => {
            format!("{verb}: {name} (PID {}) (Win32 error {code})", key.pid)
        }
    }
}
