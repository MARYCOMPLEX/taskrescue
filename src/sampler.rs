use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::model::ProcessSnapshot;
use crate::nt_snapshot::{NtProcessCollector, SnapshotDiffer};

pub const HIDDEN_POLL_MS: u64 = 2000;
pub const VISIBLE_POLL_MS: u64 = 500;

/// Background sampling controller shared with the UI thread.
pub struct SamplerHandle {
    shared: Arc<SamplerShared>,
    thread: Option<JoinHandle<()>>,
}

struct SamplerShared {
    latest: Mutex<Option<Arc<ProcessSnapshot>>>,
    notify_pending: AtomicBool,
    ui_hwnd: AtomicIsize,
    notify_msg: u32,
    visible: AtomicBool,
    stop: AtomicBool,
    /// Persistent stall injected each cycle (ms), for CLI/automated fault tests.
    repeat_stall_ms: AtomicU64,
    /// One-shot stall injected on next cycle (ms), for live "stall 5s" verification.
    one_shot_stall_ms: AtomicU64,
    wake_lock: Mutex<u64>,
    wake_cond: Condvar,
}

impl SamplerHandle {
    pub fn start(notify_msg: u32, repeat_stall_ms: u64) -> Self {
        let shared = Arc::new(SamplerShared {
            latest: Mutex::new(None),
            notify_pending: AtomicBool::new(false),
            ui_hwnd: AtomicIsize::new(0),
            notify_msg,
            visible: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            repeat_stall_ms: AtomicU64::new(repeat_stall_ms),
            one_shot_stall_ms: AtomicU64::new(0),
            wake_lock: Mutex::new(0),
            wake_cond: Condvar::new(),
        });

        let bg = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("taskrescue-sampler".to_string())
            .spawn(move || sampler_loop(bg))
            .expect("failed to spawn sampler thread");

        Self {
            shared,
            thread: Some(thread),
        }
    }

    pub fn attach_hwnd(&self, hwnd: HWND) {
        self.shared.ui_hwnd.store(hwnd as isize, Ordering::Release);
        // If a snapshot already completed before HWND attached, push one coalesced notify.
        if self.shared.latest.lock().unwrap().is_some() {
            self.shared.post_coalesced_notify();
        }
    }

    pub fn set_visible(&self, visible: bool) {
        let prev = self.shared.visible.swap(visible, Ordering::AcqRel);
        if visible && !prev {
            self.request_refresh();
        }
    }

    pub fn request_refresh(&self) {
        let mut epoch = self.shared.wake_lock.lock().unwrap();
        *epoch = epoch.wrapping_add(1);
        self.shared.wake_cond.notify_one();
    }

    /// Inject a one-shot stall on the sampler thread to test UI independence.
    pub fn inject_one_shot_stall(&self, duration: Duration) {
        self.shared
            .one_shot_stall_ms
            .store(duration.as_millis() as u64, Ordering::Release);
        self.request_refresh();
    }

    pub fn set_repeat_stall(&self, duration: Duration) {
        self.shared
            .repeat_stall_ms
            .store(duration.as_millis() as u64, Ordering::Release);
    }

    /// UI calls this when handling `notify_msg`, clearing the coalescing flag first
    /// so any snapshot produced concurrently will re-arm notification.
    pub fn take_latest_for_ui(&self) -> Option<Arc<ProcessSnapshot>> {
        self.shared.notify_pending.store(false, Ordering::Release);
        self.latest_snapshot()
    }

    pub fn latest_snapshot(&self) -> Option<Arc<ProcessSnapshot>> {
        self.shared.latest.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.request_refresh();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SamplerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SamplerShared {
    fn post_coalesced_notify(&self) {
        let raw = self.ui_hwnd.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        if !self.notify_pending.swap(true, Ordering::AcqRel) {
            unsafe {
                PostMessageW(raw as HWND, self.notify_msg, 0, 0);
            }
        }
    }

    fn interruptible_sleep(&self, ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while !self.stop.load(Ordering::Acquire) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let slice = (deadline - now).min(Duration::from_millis(50));
            thread::sleep(slice);
        }
    }
}

fn sampler_loop(shared: Arc<SamplerShared>) {
    let mut collector = NtProcessCollector::new();
    let mut differ = SnapshotDiffer::system_default();

    while !shared.stop.load(Ordering::Acquire) {
        // Check fault-injection stall (one-shot takes precedence, then repeat).
        let one_shot = shared.one_shot_stall_ms.swap(0, Ordering::AcqRel);
        let stall = if one_shot > 0 {
            one_shot
        } else {
            shared.repeat_stall_ms.load(Ordering::Acquire)
        };
        if stall > 0 {
            shared.interruptible_sleep(stall);
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
        }

        let t_start = Instant::now();
        let raw_res = collector.collect_raw();
        let t_done = Instant::now();
        let duration_us = t_done.duration_since(t_start).as_micros() as u64;

        let next_snapshot = match raw_res {
            Ok(raw) => Arc::new(differ.update(t_done, raw, duration_us)),
            Err(err) => {
                // Keep prior snapshot data and its original timestamp so snapshot age keeps growing accurately.
                let guard = shared.latest.lock().unwrap();
                if let Some(prev) = guard.as_ref() {
                    let mut cloned = (**prev).clone();
                    cloned.last_error = Some(err.to_string());
                    Arc::new(cloned)
                } else {
                    Arc::new(ProcessSnapshot::empty(t_done, Some(err.to_string())))
                }
            }
        };

        {
            let mut guard = shared.latest.lock().unwrap();
            *guard = Some(next_snapshot);
        }
        shared.post_coalesced_notify();

        // Wait until next cadence or explicit wake (hotkey / refresh / stop).
        let interval = if shared.visible.load(Ordering::Acquire) {
            Duration::from_millis(VISIBLE_POLL_MS)
        } else {
            Duration::from_millis(HIDDEN_POLL_MS)
        };

        let guard = shared.wake_lock.lock().unwrap();
        let start_gen = *guard;
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        let _ = shared.wake_cond.wait_timeout_while(guard, interval, |g| {
            *g == start_gen && !shared.stop.load(Ordering::Acquire)
        });
    }
}
