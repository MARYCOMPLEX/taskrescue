use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use std::ptr::null;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::i18n::{is_zh, tr};

/// Unique process instance identity: (PID, 100ns FILETIME creation timestamp).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProcessKey {
    pub pid: u32,
    pub create_time: u64,
}

#[derive(Clone, Debug)]
pub struct RawProcessEntry {
    pub key: ProcessKey,
    pub parent_pid: u32,
    pub name: String,
    pub kernel_time: u64,
    pub user_time: u64,
    pub private_commit_bytes: u64,
    pub working_set_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_other_bytes: u64,
    pub thread_count: u32,
    pub handle_count: u32,
}

impl RawProcessEntry {
    pub fn total_cpu_time(&self) -> u64 {
        self.kernel_time.saturating_add(self.user_time)
    }

    pub fn total_io_bytes(&self) -> u64 {
        self.io_read_bytes
            .saturating_add(self.io_write_bytes)
            .saturating_add(self.io_other_bytes)
    }
}

#[derive(Clone, Debug)]
pub struct ProcessMetrics {
    pub key: ProcessKey,
    pub parent_pid: u32,
    pub name: String,
    pub name_lower: String,
    pub cpu_percent: Option<f32>,
    pub private_commit_bytes: u64,
    pub working_set_bytes: u64,
    pub io_bps: Option<u64>,
    pub thread_count: u32,
    pub handle_count: u32,
}

#[derive(Clone, Debug)]
pub struct ProcessSnapshot {
    pub seq: u64,
    pub captured_at: Instant,
    pub sample_duration_us: u64,
    pub processes: Vec<ProcessMetrics>,
    pub by_key: HashMap<ProcessKey, usize>,
    pub total_cpu_percent: Option<f32>,
    pub total_io_bps: Option<u64>,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub mem_load_percent: u32,
    pub logical_cpus: usize,
    pub last_error: Option<String>,
}

impl ProcessSnapshot {
    pub fn empty(captured_at: Instant, err: Option<String>) -> Self {
        Self {
            seq: 0,
            captured_at,
            sample_duration_us: 0,
            processes: Vec::new(),
            by_key: HashMap::new(),
            total_cpu_percent: None,
            total_io_bps: None,
            mem_used_bytes: 0,
            mem_total_bytes: 0,
            mem_load_percent: 0,
            logical_cpus: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            last_error: err,
        }
    }

    pub fn get(&self, key: ProcessKey) -> Option<&ProcessMetrics> {
        self.by_key
            .get(&key)
            .and_then(|&idx| self.processes.get(idx))
    }

    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.captured_at)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Pid,
    Cpu,
    PrivateCommit,
    WorkingSet,
    IoRate,
}

impl SortColumn {
    pub const ALL: [SortColumn; 6] = [
        SortColumn::Name,
        SortColumn::Pid,
        SortColumn::Cpu,
        SortColumn::PrivateCommit,
        SortColumn::WorkingSet,
        SortColumn::IoRate,
    ];

    pub fn default_dir(self) -> SortDir {
        match self {
            SortColumn::Name | SortColumn::Pid => SortDir::Asc,
            SortColumn::Cpu
            | SortColumn::PrivateCommit
            | SortColumn::WorkingSet
            | SortColumn::IoRate => SortDir::Desc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortColumn::Name => tr("进程名", "Process"),
            SortColumn::Pid => "PID",
            SortColumn::Cpu => "CPU",
            SortColumn::PrivateCommit => tr("私有提交", "Private"),
            SortColumn::WorkingSet => tr("工作集", "Working Set"),
            SortColumn::IoRate => tr("I/O 速率", "I/O Rate"),
        }
    }

    pub fn from_index(idx: usize) -> Option<Self> {
        Self::ALL.get(idx).copied()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    pub fn toggle(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }
}

pub fn compare_metrics(
    a: &ProcessMetrics,
    b: &ProcessMetrics,
    col: SortColumn,
    dir: SortDir,
) -> Ordering {
    let ord = match col {
        SortColumn::Name => a.name_lower.cmp(&b.name_lower),
        SortColumn::Pid => a.key.pid.cmp(&b.key.pid),
        SortColumn::Cpu => return compare_opt_f32(a.cpu_percent, b.cpu_percent, dir, a.key, b.key),
        SortColumn::PrivateCommit => a.private_commit_bytes.cmp(&b.private_commit_bytes),
        SortColumn::WorkingSet => a.working_set_bytes.cmp(&b.working_set_bytes),
        SortColumn::IoRate => return compare_opt_u64(a.io_bps, b.io_bps, dir, a.key, b.key),
    };

    let directed = match dir {
        SortDir::Asc => ord,
        SortDir::Desc => ord.reverse(),
    };
    directed.then_with(|| a.key.cmp(&b.key))
}

/// Option<f32> comparison where `None` ("—") always sorts to the bottom.
fn compare_opt_f32(
    a: Option<f32>,
    b: Option<f32>,
    dir: SortDir,
    ka: ProcessKey,
    kb: ProcessKey,
) -> Ordering {
    match (a, b) {
        (Some(av), Some(bv)) => {
            let ord = av.total_cmp(&bv);
            let directed = match dir {
                SortDir::Asc => ord,
                SortDir::Desc => ord.reverse(),
            };
            directed.then_with(|| ka.cmp(&kb))
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => ka.cmp(&kb),
    }
}

/// Option<u64> comparison where `None` ("—") always sorts to the bottom.
fn compare_opt_u64(
    a: Option<u64>,
    b: Option<u64>,
    dir: SortDir,
    ka: ProcessKey,
    kb: ProcessKey,
) -> Ordering {
    match (a, b) {
        (Some(av), Some(bv)) => {
            let ord = av.cmp(&bv);
            let directed = match dir {
                SortDir::Asc => ord,
                SortDir::Desc => ord.reverse(),
            };
            directed.then_with(|| ka.cmp(&kb))
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => ka.cmp(&kb),
    }
}

pub fn format_cpu(v: Option<f32>) -> String {
    match v {
        Some(pct) => format!("{pct:.1}%"),
        None => "—".to_string(),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_rate(v: Option<u64>) -> String {
    match v {
        Some(0) => "0 B/s".to_string(),
        Some(bps) => format!("{}/s", format_bytes(bps)),
        None => "—".to_string(),
    }
}

pub fn format_age(age: Duration) -> String {
    let secs = age.as_secs_f64();
    if secs < 0.1 {
        tr("刚刚", "Just now").to_string()
    } else if is_zh() {
        format!("{secs:.1} 秒前")
    } else {
        format!("{secs:.1}s ago")
    }
}

pub fn format_filetime_local(ft_100ns: u64) -> String {
    if ft_100ns == 0 {
        return tr("未知", "Unknown").to_string();
    }
    let ft = FILETIME {
        dwLowDateTime: (ft_100ns & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ft_100ns >> 32) as u32,
    };
    let mut utc_st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut local_st = utc_st;
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc_st) != 0
            && SystemTimeToTzSpecificLocalTime(null(), &utc_st, &mut local_st) != 0
        {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                local_st.wYear,
                local_st.wMonth,
                local_st.wDay,
                local_st.wHour,
                local_st.wMinute,
                local_st.wSecond
            );
        }
    }
    format!("{ft_100ns}")
}

/// Convert Rust &str to NUL-terminated UTF-16 vector for Win32 APIs.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Collect descendants of `root` from a snapshot, validating `child.create_time >= parent.create_time`
/// to prevent false links caused by PID reuse.
pub fn collect_process_tree(snapshot: &ProcessSnapshot, root: ProcessKey) -> Vec<ProcessKey> {
    let mut result = Vec::new();
    let Some(root_proc) = snapshot.get(root) else {
        return result;
    };
    result.push(root_proc.key);

    // Build parent_pid -> children list from current snapshot.
    let mut children_by_ppid: HashMap<u32, Vec<&ProcessMetrics>> = HashMap::new();
    for p in &snapshot.processes {
        if p.parent_pid != 0 && p.key != root {
            children_by_ppid.entry(p.parent_pid).or_default().push(p);
        }
    }

    let mut queue = std::collections::VecDeque::new();
    queue.push_back(root_proc);
    let mut visited = std::collections::HashSet::new();
    visited.insert(root_proc.key);

    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children_by_ppid.get(&parent.key.pid) {
            for &kid in kids {
                // Guard against PID reuse: a genuine child cannot predate its parent.
                if kid.key.create_time >= parent.key.create_time && visited.insert(kid.key) {
                    result.push(kid.key);
                    queue.push_back(kid);
                }
            }
        }
    }

    result
}
