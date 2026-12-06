use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::i18n::is_zh;
use crate::model::{ProcessKey, ProcessSnapshot, format_bytes};

const MIN_BUCKET_INTERVAL: Duration = Duration::from_secs(5);
const MAX_BUCKETS: usize = 120; // ~10 minutes at 5s cadence
const TOP_TRACKED_PER_BUCKET: usize = 120;

#[derive(Copy, Clone, Debug)]
struct ProcessSamplePoint {
    cpu_percent: Option<f32>,
    private_commit_bytes: u64,
}

struct HistoryBucket {
    captured_at: Instant,
    entries: HashMap<ProcessKey, ProcessSamplePoint>,
}

/// Sparse bounded history ring buffer (~10 minutes) tracking resource trends per `(PID, CreationTime)`.
/// Always records sample count and observed time span so newly seen processes report "历史不足".
pub struct ProcessHistory {
    buckets: VecDeque<HistoryBucket>,
    last_recorded: Option<Instant>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProcessTrend {
    pub sample_count: usize,
    pub span_secs: u64,
    pub sufficient: bool,
    pub cpu_avg: Option<f32>,
    pub cpu_max: Option<f32>,
    pub priv_start_bytes: u64,
    pub priv_latest_bytes: u64,
    pub priv_delta_bytes: i64,
    pub summary: String,
}

impl ProcessHistory {
    pub fn new() -> Self {
        Self {
            buckets: VecDeque::with_capacity(MAX_BUCKETS + 1),
            last_recorded: None,
        }
    }

    pub fn record(&mut self, snap: &ProcessSnapshot, pinned_key: Option<ProcessKey>) {
        if let Some(last) = self.last_recorded
            && snap.captured_at.saturating_duration_since(last) < MIN_BUCKET_INTERVAL
        {
            return;
        }
        self.last_recorded = Some(snap.captured_at);

        // Keep top processes by private commit + top by CPU + any pinned process to bound memory.
        let mut indices: Vec<usize> = (0..snap.processes.len()).collect();
        indices.sort_by(|&a, &b| {
            let pa = &snap.processes[a];
            let pb = &snap.processes[b];
            pb.private_commit_bytes
                .cmp(&pa.private_commit_bytes)
                .then_with(|| {
                    pb.cpu_percent
                        .unwrap_or(-1.0)
                        .total_cmp(&pa.cpu_percent.unwrap_or(-1.0))
                })
        });

        let mut entries = HashMap::with_capacity(TOP_TRACKED_PER_BUCKET + 4);
        for &idx in indices.iter().take(TOP_TRACKED_PER_BUCKET) {
            let m = &snap.processes[idx];
            entries.insert(
                m.key,
                ProcessSamplePoint {
                    cpu_percent: m.cpu_percent,
                    private_commit_bytes: m.private_commit_bytes,
                },
            );
        }

        // Also ensure high-CPU processes outside top memory are tracked.
        for m in &snap.processes {
            if m.cpu_percent.unwrap_or(0.0) >= 1.0 && !entries.contains_key(&m.key) {
                entries.insert(
                    m.key,
                    ProcessSamplePoint {
                        cpu_percent: m.cpu_percent,
                        private_commit_bytes: m.private_commit_bytes,
                    },
                );
            }
        }

        if let Some(pk) = pinned_key
            && let Some(m) = snap.get(pk)
        {
            entries.insert(
                pk,
                ProcessSamplePoint {
                    cpu_percent: m.cpu_percent,
                    private_commit_bytes: m.private_commit_bytes,
                },
            );
        }

        if self.buckets.len() >= MAX_BUCKETS {
            self.buckets.pop_front();
        }
        self.buckets.push_back(HistoryBucket {
            captured_at: snap.captured_at,
            entries,
        });
    }

    pub fn total_span_secs(&self) -> u64 {
        match (self.buckets.front(), self.buckets.back()) {
            (Some(a), Some(b)) => b
                .captured_at
                .saturating_duration_since(a.captured_at)
                .as_secs(),
            _ => 0,
        }
    }

    pub fn trend_for(
        &self,
        key: ProcessKey,
        current_priv: u64,
        current_cpu: Option<f32>,
    ) -> ProcessTrend {
        let mut first_t: Option<Instant> = None;
        let mut last_t: Option<Instant> = None;
        let mut first_priv: Option<u64> = None;
        let mut last_priv: u64 = current_priv;
        let mut sample_count = 0usize;
        let mut cpu_sum = 0.0f64;
        let mut cpu_n = 0usize;
        let mut cpu_max: Option<f32> = None;

        for b in &self.buckets {
            if let Some(pt) = b.entries.get(&key) {
                sample_count += 1;
                if first_t.is_none() {
                    first_t = Some(b.captured_at);
                    first_priv = Some(pt.private_commit_bytes);
                }
                last_t = Some(b.captured_at);
                last_priv = pt.private_commit_bytes;
                if let Some(c) = pt.cpu_percent {
                    cpu_sum += c as f64;
                    cpu_n += 1;
                    cpu_max = Some(cpu_max.map_or(c, |m| m.max(c)));
                }
            }
        }

        let span_secs = match (first_t, last_t) {
            (Some(a), Some(b)) => b.saturating_duration_since(a).as_secs(),
            _ => 0,
        };
        let start_priv = first_priv.unwrap_or(current_priv);
        let delta = (last_priv as i128 - start_priv as i128)
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        let cpu_avg = if cpu_n > 0 {
            Some((cpu_sum / cpu_n as f64) as f32)
        } else {
            current_cpu
        };
        let sufficient = sample_count >= 3 && span_secs >= 10;

        let summary = if !sufficient {
            if is_zh() {
                format!(
                    "历史不足（仅 {sample_count} 个样本，覆盖 {span_secs} 秒；无法判断内存是否持续增长）"
                )
            } else {
                format!(
                    "Insufficient history ({sample_count} samples over {span_secs}s; cannot determine growth trend)"
                )
            }
        } else if is_zh() {
            let span_lbl = if span_secs >= 60 {
                format!("{} 分 {} 秒", span_secs / 60, span_secs % 60)
            } else {
                format!("{span_secs} 秒")
            };
            let delta_lbl = if delta > 4 * 1024 * 1024 {
                format!(
                    "私有提交增长 +{}（{} → {}）",
                    format_bytes(delta as u64),
                    format_bytes(start_priv),
                    format_bytes(last_priv)
                )
            } else if delta < -(4 * 1024 * 1024) {
                format!(
                    "私有提交回落 -{}（{} → {}）",
                    format_bytes(delta.unsigned_abs()),
                    format_bytes(start_priv),
                    format_bytes(last_priv)
                )
            } else {
                format!("私有提交基本平稳（约 {}）", format_bytes(last_priv))
            };
            let cpu_lbl = match (cpu_avg, cpu_max) {
                (Some(avg), Some(mx)) => format!("CPU 均值 {avg:.1}% / 峰值 {mx:.1}%"),
                _ => "CPU 速率尚无足够样本".to_string(),
            };
            format!("近 {span_lbl}（{sample_count} 样本）：{delta_lbl}，{cpu_lbl}")
        } else {
            let span_lbl = if span_secs >= 60 {
                format!("{}m {}s", span_secs / 60, span_secs % 60)
            } else {
                format!("{span_secs}s")
            };
            let delta_lbl = if delta > 4 * 1024 * 1024 {
                format!(
                    "Private commit +{} ({} -> {})",
                    format_bytes(delta as u64),
                    format_bytes(start_priv),
                    format_bytes(last_priv)
                )
            } else if delta < -(4 * 1024 * 1024) {
                format!(
                    "Private commit -{} ({} -> {})",
                    format_bytes(delta.unsigned_abs()),
                    format_bytes(start_priv),
                    format_bytes(last_priv)
                )
            } else {
                format!("Private commit steady (~{})", format_bytes(last_priv))
            };
            let cpu_lbl = match (cpu_avg, cpu_max) {
                (Some(avg), Some(mx)) => format!("CPU avg {avg:.1}% / peak {mx:.1}%"),
                _ => "CPU samples pending".to_string(),
            };
            format!("Last {span_lbl} ({sample_count} samples): {delta_lbl}, {cpu_lbl}")
        };

        ProcessTrend {
            sample_count,
            span_secs,
            sufficient,
            cpu_avg,
            cpu_max,
            priv_start_bytes: start_priv,
            priv_latest_bytes: last_priv,
            priv_delta_bytes: delta,
            summary,
        }
    }
}

impl Default for ProcessHistory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProcessMetrics;

    fn mock_snap(t: Instant, pid: u32, ct: u64, priv_bytes: u64, cpu: f32) -> ProcessSnapshot {
        let key = ProcessKey {
            pid,
            create_time: ct,
        };
        let mut by_key = HashMap::new();
        by_key.insert(key, 0);
        ProcessSnapshot {
            seq: 1,
            captured_at: t,
            sample_duration_us: 200,
            processes: vec![ProcessMetrics {
                key,
                parent_pid: 1,
                name: "node.exe".into(),
                name_lower: "node.exe".into(),
                cpu_percent: Some(cpu),
                private_commit_bytes: priv_bytes,
                working_set_bytes: priv_bytes,
                io_bps: Some(0),
                thread_count: 4,
                handle_count: 50,
            }],
            by_key,
            total_cpu_percent: Some(cpu),
            total_io_bps: Some(0),
            mem_used_bytes: 0,
            mem_total_bytes: 0,
            mem_load_percent: 0,
            logical_cpus: 8,
            last_error: None,
        }
    }

    #[test]
    fn reports_insufficient_history_then_growth() {
        let mut hist = ProcessHistory::new();
        let key = ProcessKey {
            pid: 31044,
            create_time: 100,
        };
        let t0 = Instant::now();
        hist.record(
            &mock_snap(t0, 31044, 100, 100 * 1024 * 1024, 0.2),
            Some(key),
        );
        let tr1 = hist.trend_for(key, 100 * 1024 * 1024, Some(0.2));
        assert!(!tr1.sufficient);
        assert!(tr1.summary.contains("历史不足") || tr1.summary.contains("Insufficient history"));

        hist.record(
            &mock_snap(
                t0 + Duration::from_secs(6),
                31044,
                100,
                120 * 1024 * 1024,
                0.3,
            ),
            Some(key),
        );
        hist.record(
            &mock_snap(
                t0 + Duration::from_secs(12),
                31044,
                100,
                150 * 1024 * 1024,
                0.4,
            ),
            Some(key),
        );
        let tr2 = hist.trend_for(key, 150 * 1024 * 1024, Some(0.4));
        assert!(tr2.sufficient);
        assert_eq!(tr2.sample_count, 3);
        assert_eq!(tr2.priv_delta_bytes, 50 * 1024 * 1024);
        assert!(tr2.summary.contains("增长") || tr2.summary.contains("Private commit +"));
    }
}
