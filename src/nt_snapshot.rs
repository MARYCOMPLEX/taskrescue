use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{align_of, size_of, zeroed};
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::model::{ProcessKey, ProcessMetrics, ProcessSnapshot, RawProcessEntry, to_wide};

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_SUCCESS: i32 = 0;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

const INITIAL_BUFFER_BYTES: usize = 1024 * 1024;
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;
const MAX_RETRIES: usize = 6;
const MAX_PROCESS_RECORDS: usize = 100_000;

/// Minimum elapsed time between two snapshots to compute stable rates.
const MIN_DT_SECS: f64 = 0.05;
/// Maximum elapsed time before treating baseline as stale (e.g., system sleep/wake).
const MAX_DT_SECS: f64 = 30.0;

#[repr(C)]
#[derive(Copy, Clone)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// Verified 64-bit Windows 10/11 layout of SYSTEM_PROCESS_INFORMATION (256 bytes).
/// Encapsulated solely inside this module and cross-checked by live integration tests.
#[cfg(target_pointer_width = "64")]
#[repr(C)]
#[derive(Copy, Clone)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<SystemProcessInformation>() == 256);

type NtQuerySystemInformationFn = unsafe extern "system" fn(
    system_information_class: u32,
    system_information: *mut c_void,
    system_information_length: u32,
    return_length: *mut u32,
) -> i32;

fn get_nt_query_system_information() -> Result<NtQuerySystemInformationFn, SnapshotError> {
    static FN: OnceLock<Option<NtQuerySystemInformationFn>> = OnceLock::new();
    let f = *FN.get_or_init(|| unsafe {
        let module = GetModuleHandleW(to_wide("ntdll.dll").as_ptr());
        if module.is_null() {
            return None;
        }
        let proc = GetProcAddress(module, c"NtQuerySystemInformation".as_ptr().cast());
        proc.map(|p| std::mem::transmute::<_, NtQuerySystemInformationFn>(p))
    });
    f.ok_or_else(|| SnapshotError::ResolveFailed("ntdll!NtQuerySystemInformation".into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    ResolveFailed(String),
    NtStatus(i32),
    BufferCapExceeded { needed: usize, cap: usize },
    RetriesExhausted,
    MalformedBuffer(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::ResolveFailed(sym) => write!(f, "无法解析系统函数 {sym}"),
            SnapshotError::NtStatus(st) => {
                write!(f, "NtQuerySystemInformation 失败 (0x{:08X})", *st as u32)
            }
            SnapshotError::BufferCapExceeded { needed, cap } => {
                write!(f, "快照缓冲区需求 ({needed} B) 超出上限 ({cap} B)")
            }
            SnapshotError::RetriesExhausted => write!(f, "缓冲区扩容重试次数耗尽"),
            SnapshotError::MalformedBuffer(msg) => write!(f, "快照数据边界异常: {msg}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Reusable NT process snapshot collector with bounded allocation and retries.
pub struct NtProcessCollector {
    buf: Vec<u8>,
}

impl NtProcessCollector {
    pub fn new() -> Self {
        Self {
            buf: vec![0u8; INITIAL_BUFFER_BYTES],
        }
    }

    pub fn buffer_capacity(&self) -> usize {
        self.buf.len()
    }

    pub fn collect_raw(&mut self) -> Result<Vec<RawProcessEntry>, SnapshotError> {
        let query_fn = get_nt_query_system_information()?;
        let mut return_len: u32 = 0;

        for _ in 0..MAX_RETRIES {
            let cap = self.buf.len();
            let status = unsafe {
                query_fn(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    self.buf.as_mut_ptr() as *mut c_void,
                    cap as u32,
                    &mut return_len,
                )
            };

            if status == STATUS_SUCCESS {
                let valid_len = if (return_len as usize) > 0 && (return_len as usize) <= cap {
                    return_len as usize
                } else {
                    cap
                };
                return parse_system_process_information(&self.buf, valid_len);
            }

            if status == STATUS_INFO_LENGTH_MISMATCH {
                let hinted = (return_len as usize).saturating_mul(5) / 4;
                let doubled = cap.saturating_mul(2);
                let next_size = hinted.max(doubled).max(INITIAL_BUFFER_BYTES);
                if next_size > MAX_BUFFER_BYTES {
                    return Err(SnapshotError::BufferCapExceeded {
                        needed: next_size,
                        cap: MAX_BUFFER_BYTES,
                    });
                }
                self.buf.resize(next_size, 0);
                continue;
            }

            return Err(SnapshotError::NtStatus(status));
        }

        Err(SnapshotError::RetriesExhausted)
    }
}

impl Default for NtProcessCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Strictly bounded parser for a SYSTEM_PROCESS_INFORMATION buffer.
/// Validates offsets, alignment, forward progress, and ImageName pointer bounds.
pub fn parse_system_process_information(
    buf: &[u8],
    valid_len: usize,
) -> Result<Vec<RawProcessEntry>, SnapshotError> {
    if valid_len > buf.len() {
        return Err(SnapshotError::MalformedBuffer(
            "valid_len exceeds buffer length".into(),
        ));
    }
    let rec_size = size_of::<SystemProcessInformation>();
    let rec_align = align_of::<SystemProcessInformation>();
    if valid_len < rec_size {
        return Err(SnapshotError::MalformedBuffer(
            "buffer smaller than single record".into(),
        ));
    }

    let base_addr = buf.as_ptr() as usize;
    let end_addr = base_addr
        .checked_add(valid_len)
        .ok_or_else(|| SnapshotError::MalformedBuffer("address overflow".into()))?;

    let mut entries = Vec::with_capacity(256);
    let mut offset: usize = 0;

    for _ in 0..MAX_PROCESS_RECORDS {
        if !offset.is_multiple_of(rec_align) {
            return Err(SnapshotError::MalformedBuffer(format!(
                "unaligned record offset {offset}"
            )));
        }
        let rec_end = offset
            .checked_add(rec_size)
            .ok_or_else(|| SnapshotError::MalformedBuffer("offset overflow".into()))?;
        if rec_end > valid_len {
            return Err(SnapshotError::MalformedBuffer(format!(
                "record at {offset} truncated (valid_len={valid_len})"
            )));
        }

        // SAFETY: Bounds and alignment checked above.
        let rec = unsafe { &*(buf.as_ptr().add(offset) as *const SystemProcessInformation) };
        let pid = rec.unique_process_id as u32;

        // Skip PID 0 (System Idle Process) so idle time isn't confused with CPU hogs.
        if pid != 0 {
            let name = decode_image_name(buf, valid_len, base_addr, end_addr, rec.image_name, pid)?;
            let create_time = rec.create_time.max(0) as u64;
            entries.push(RawProcessEntry {
                key: ProcessKey { pid, create_time },
                parent_pid: rec.inherited_from_unique_process_id as u32,
                name,
                kernel_time: rec.kernel_time.max(0) as u64,
                user_time: rec.user_time.max(0) as u64,
                private_commit_bytes: rec.private_page_count as u64,
                working_set_bytes: rec.working_set_size as u64,
                io_read_bytes: rec.read_transfer_count.max(0) as u64,
                io_write_bytes: rec.write_transfer_count.max(0) as u64,
                io_other_bytes: rec.other_transfer_count.max(0) as u64,
                thread_count: rec.number_of_threads,
                handle_count: rec.handle_count,
            });
        }

        if rec.next_entry_offset == 0 {
            return Ok(entries);
        }

        let step = rec.next_entry_offset as usize;
        if step < rec_size {
            return Err(SnapshotError::MalformedBuffer(format!(
                "next_entry_offset ({step}) smaller than header ({rec_size})"
            )));
        }
        offset = offset
            .checked_add(step)
            .ok_or_else(|| SnapshotError::MalformedBuffer("next offset overflow".into()))?;
        if offset >= valid_len {
            return Err(SnapshotError::MalformedBuffer(format!(
                "next offset {offset} out of bounds (valid_len={valid_len})"
            )));
        }
    }

    Err(SnapshotError::MalformedBuffer(
        "exceeded max process records limit".into(),
    ))
}

fn decode_image_name(
    buf: &[u8],
    valid_len: usize,
    base_addr: usize,
    end_addr: usize,
    ustr: UnicodeString,
    pid: u32,
) -> Result<String, SnapshotError> {
    if ustr.length == 0 || ustr.buffer.is_null() {
        return Ok(if pid == 4 {
            "System".to_string()
        } else {
            format!("PID {pid}")
        });
    }

    let byte_len = ustr.length as usize;
    if !byte_len.is_multiple_of(2) {
        return Err(SnapshotError::MalformedBuffer(format!(
            "odd ImageName length {byte_len} for PID {pid}"
        )));
    }

    let ptr_addr = ustr.buffer as usize;
    let ptr_end = ptr_addr
        .checked_add(byte_len)
        .ok_or_else(|| SnapshotError::MalformedBuffer("ImageName pointer overflow".into()))?;
    if ptr_addr < base_addr || ptr_end > end_addr {
        return Err(SnapshotError::MalformedBuffer(format!(
            "ImageName pointer out of buffer bounds for PID {pid}"
        )));
    }

    let rel_start = ptr_addr - base_addr;
    let rel_end = rel_start + byte_len;
    if rel_end > valid_len {
        return Err(SnapshotError::MalformedBuffer(
            "ImageName slice out of valid_len".into(),
        ));
    }

    let slice = &buf[rel_start..rel_end];
    let mut utf16 = Vec::with_capacity(byte_len / 2);
    let (chunks, _) = slice.as_chunks::<2>();
    for &chunk in chunks {
        utf16.push(u16::from_le_bytes(chunk));
    }
    // Strip trailing NULs if any.
    while utf16.last() == Some(&0) {
        utf16.pop();
    }
    Ok(String::from_utf16_lossy(&utf16))
}

#[derive(Copy, Clone, Debug)]
struct PrevCounters {
    total_cpu_100ns: u64,
    total_io_bytes: u64,
}

/// Converts consecutive raw snapshots into monotonic-time rate metrics.
pub struct SnapshotDiffer {
    logical_cpus: usize,
    seq: u64,
    prev_time: Option<Instant>,
    prev_map: HashMap<ProcessKey, PrevCounters>,
}

impl SnapshotDiffer {
    pub fn new(logical_cpus: usize) -> Self {
        Self {
            logical_cpus: logical_cpus.max(1),
            seq: 0,
            prev_time: None,
            prev_map: HashMap::with_capacity(512),
        }
    }

    pub fn system_default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self::new(cpus)
    }

    pub fn update(
        &mut self,
        now: Instant,
        raw: Vec<RawProcessEntry>,
        sample_duration_us: u64,
    ) -> ProcessSnapshot {
        self.seq = self.seq.wrapping_add(1);

        let dt_secs = self
            .prev_time
            .and_then(|prev| now.checked_duration_since(prev))
            .map(|d| d.as_secs_f64())
            .filter(|&dt| (MIN_DT_SECS..=MAX_DT_SECS).contains(&dt));

        let mut next_map = HashMap::with_capacity(raw.len());
        let mut processes = Vec::with_capacity(raw.len());
        let mut by_key = HashMap::with_capacity(raw.len());
        let mut total_cpu_acc: f64 = 0.0;
        let mut total_io_acc: u64 = 0;
        let mut any_rate = false;

        for entry in raw {
            let cur_cpu = entry.total_cpu_time();
            let cur_io = entry.total_io_bytes();

            let (cpu_percent, io_bps) = match (dt_secs, self.prev_map.get(&entry.key)) {
                (Some(dt), Some(prev)) => {
                    let delta_cpu_100ns = cur_cpu.saturating_sub(prev.total_cpu_100ns);
                    let denom = dt * 10_000_000.0 * (self.logical_cpus as f64);
                    let pct = ((delta_cpu_100ns as f64 / denom) * 100.0).clamp(0.0, 100.0);
                    total_cpu_acc += pct;

                    let delta_io = cur_io.saturating_sub(prev.total_io_bytes);
                    let bps = ((delta_io as f64) / dt).round().max(0.0) as u64;
                    total_io_acc = total_io_acc.saturating_add(bps);
                    any_rate = true;
                    (Some(pct as f32), Some(bps))
                }
                _ => (None, None),
            };

            next_map.insert(
                entry.key,
                PrevCounters {
                    total_cpu_100ns: cur_cpu,
                    total_io_bytes: cur_io,
                },
            );

            let idx = processes.len();
            let name_lower = entry.name.to_lowercase();
            by_key.insert(entry.key, idx);
            processes.push(ProcessMetrics {
                key: entry.key,
                parent_pid: entry.parent_pid,
                name: entry.name,
                name_lower,
                cpu_percent,
                private_commit_bytes: entry.private_commit_bytes,
                working_set_bytes: entry.working_set_bytes,
                io_bps,
                thread_count: entry.thread_count,
                handle_count: entry.handle_count,
            });
        }

        self.prev_time = Some(now);
        self.prev_map = next_map;

        let (mem_used_bytes, mem_total_bytes, mem_load_percent) = query_global_memory();

        ProcessSnapshot {
            seq: self.seq,
            captured_at: now,
            sample_duration_us,
            processes,
            by_key,
            total_cpu_percent: if any_rate {
                Some(total_cpu_acc.clamp(0.0, 100.0) as f32)
            } else {
                None
            },
            total_io_bps: if any_rate { Some(total_io_acc) } else { None },
            mem_used_bytes,
            mem_total_bytes,
            mem_load_percent,
            logical_cpus: self.logical_cpus,
            last_error: None,
        }
    }
}

fn query_global_memory() -> (u64, u64, u32) {
    let mut st: MEMORYSTATUSEX = unsafe { zeroed() };
    st.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
    if ok != 0 {
        let total = st.ullTotalPhys;
        let used = total.saturating_sub(st.ullAvailPhys);
        (used, total, st.dwMemoryLoad)
    } else {
        (0, 0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn make_record(
        buf: &mut [u8],
        offset: usize,
        next_offset: u32,
        pid: u32,
        create_time: i64,
        name_offset: usize,
        name: &str,
    ) {
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let byte_len = utf16.len() * 2;
        for (i, unit) in utf16.iter().enumerate() {
            let bytes = unit.to_le_bytes();
            buf[name_offset + i * 2] = bytes[0];
            buf[name_offset + i * 2 + 1] = bytes[1];
        }
        let name_ptr = unsafe { buf.as_ptr().add(name_offset) as *const u16 };
        let rec = unsafe { &mut *(buf.as_mut_ptr().add(offset) as *mut SystemProcessInformation) };
        rec.next_entry_offset = next_offset;
        rec.unique_process_id = pid as usize;
        rec.create_time = create_time;
        rec.private_page_count = 4096;
        rec.working_set_size = 8192;
        rec.image_name = UnicodeString {
            length: byte_len as u16,
            maximum_length: byte_len as u16,
            buffer: name_ptr,
        };
    }

    #[test]
    fn parser_reads_valid_chain_and_skips_pid_zero() {
        let mut buf = vec![0u8; 2048];
        // Record 0: PID 0 (should be skipped)
        make_record(&mut buf, 0, 320, 0, 0, 260, "");
        // Record 1: PID 1234
        make_record(&mut buf, 320, 320, 1234, 99999, 580, "alpha.exe");
        // Record 2: PID 5678
        make_record(&mut buf, 640, 0, 5678, 123456, 900, "beta.exe");

        let parsed = parse_system_process_information(&buf, 1024).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].key.pid, 1234);
        assert_eq!(parsed[0].name, "alpha.exe");
        assert_eq!(parsed[1].key.pid, 5678);
        assert_eq!(parsed[1].name, "beta.exe");
    }

    #[test]
    fn parser_rejects_out_of_bounds_image_name() {
        let mut buf = vec![0u8; 512];
        let rec = unsafe { &mut *(buf.as_mut_ptr() as *mut SystemProcessInformation) };
        rec.next_entry_offset = 0;
        rec.unique_process_id = 42;
        rec.image_name = UnicodeString {
            length: 16,
            maximum_length: 16,
            buffer: 0x1000 as *const u16, // outside buf
        };
        let err = parse_system_process_information(&buf, 512).unwrap_err();
        assert!(matches!(err, SnapshotError::MalformedBuffer(_)));
    }

    #[test]
    fn parser_rejects_backward_or_too_small_next_offset() {
        let mut buf = vec![0u8; 512];
        let rec = unsafe { &mut *(buf.as_mut_ptr() as *mut SystemProcessInformation) };
        rec.next_entry_offset = 16; // smaller than 256-byte header -> potential loop
        rec.unique_process_id = 42;
        let err = parse_system_process_information(&buf, 512).unwrap_err();
        assert!(matches!(err, SnapshotError::MalformedBuffer(_)));
    }

    #[test]
    fn differ_emits_none_on_first_sample_and_after_sleep_gap() {
        let mut differ = SnapshotDiffer::new(4);
        let t0 = Instant::now();
        let mk = |cpu_100ns: u64, io: u64| {
            vec![RawProcessEntry {
                key: ProcessKey {
                    pid: 100,
                    create_time: 500,
                },
                parent_pid: 1,
                name: "worker.exe".into(),
                kernel_time: cpu_100ns,
                user_time: 0,
                private_commit_bytes: 10_000,
                working_set_bytes: 20_000,
                io_read_bytes: io,
                io_write_bytes: 0,
                io_other_bytes: 0,
                thread_count: 1,
                handle_count: 10,
            }]
        };

        // Sample 1: no prior baseline -> rates must be None ("—")
        let s1 = differ.update(t0, mk(10_000_000, 1000), 500);
        assert_eq!(s1.processes[0].cpu_percent, None);
        assert_eq!(s1.processes[0].io_bps, None);

        // Sample 2: +1.0s, +2.0 CPU-seconds across 4 logical CPUs => 50.0%
        let s2 = differ.update(t0 + Duration::from_secs(1), mk(30_000_000, 5000), 400);
        let cpu = s2.processes[0].cpu_percent.unwrap();
        assert!((cpu - 50.0).abs() < 0.01, "expected ~50%, got {cpu}");
        assert_eq!(s2.processes[0].io_bps, Some(4000));

        // Sample 3: +45.0s (simulates sleep/wake gap > 30s) -> must emit None again
        let s3 = differ.update(t0 + Duration::from_secs(46), mk(40_000_000, 9000), 400);
        assert_eq!(s3.processes[0].cpu_percent, None);
        assert_eq!(s3.processes[0].io_bps, None);
    }
}
