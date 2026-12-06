use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::model::{
    ProcessKey, ProcessMetrics, ProcessSnapshot, SortColumn, SortDir, compare_metrics,
    format_bytes, format_cpu, format_rate,
};

#[derive(Clone, Debug)]
pub struct TombstoneRow {
    pub key: ProcessKey,
    pub name: String,
    pub last_private_commit_bytes: u64,
    pub last_working_set_bytes: u64,
}

#[derive(Clone, Debug)]
pub enum DisplayRow {
    Live(ProcessKey),
    Tombstone(TombstoneRow),
}

impl DisplayRow {
    pub fn key(&self) -> ProcessKey {
        match self {
            DisplayRow::Live(k) => *k,
            DisplayRow::Tombstone(t) => t.key,
        }
    }

    pub fn is_tombstone(&self) -> bool {
        matches!(self, DisplayRow::Tombstone(_))
    }
}

#[derive(Clone, Debug)]
pub struct SelectedTarget {
    pub key: ProcessKey,
    pub name: String,
    pub cpu_percent: Option<f32>,
    pub private_commit_bytes: u64,
    pub working_set_bytes: u64,
    pub is_exited: bool,
    pub is_suspended: bool,
}

/// UI-thread-only ViewModel for the LVS_OWNERDATA virtual ListView.
/// Guarantees stable `(PID, CreationTime)` selection, order freezing, and Tombstone rows
/// so a disappearing process never shifts a different process under the user's cursor.
pub struct ViewModel {
    snapshot: Option<Arc<ProcessSnapshot>>,
    filter_raw: String,
    filter_lower: String,
    sort_col: SortColumn,
    sort_dir: SortDir,
    freeze_order: bool,
    rows: Vec<DisplayRow>,
    selected: Option<ProcessKey>,
    /// Tracks whether `selected` was alive in the previous frame so we can keep a Tombstone in place.
    selected_last_known: Option<TombstoneRow>,
    suspended_keys: HashSet<ProcessKey>,
    pending_kill_keys: HashSet<ProcessKey>,
    workspace_mode: bool,
    workspace_map: HashMap<ProcessKey, (String, Option<String>)>,
}

impl ViewModel {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            filter_raw: String::new(),
            filter_lower: String::new(),
            sort_col: SortColumn::Cpu,
            sort_dir: SortDir::Desc,
            freeze_order: false,
            rows: Vec::new(),
            selected: None,
            selected_last_known: None,
            suspended_keys: HashSet::new(),
            pending_kill_keys: HashSet::new(),
            workspace_mode: false,
            workspace_map: HashMap::new(),
        }
    }

    pub fn is_workspace_mode(&self) -> bool {
        self.workspace_mode
    }

    pub fn set_workspace_mode(&mut self, enabled: bool) {
        if self.workspace_mode != enabled {
            self.workspace_mode = enabled;
            self.rebuild_rows(true);
        }
    }

    pub fn update_workspace_map(&mut self, map: HashMap<ProcessKey, (String, Option<String>)>) {
        self.workspace_map = map;
        if self.workspace_mode && !self.freeze_order {
            self.rebuild_rows(false);
        }
    }

    pub fn workspace_tag(&self, key: ProcessKey) -> Option<&(String, Option<String>)> {
        self.workspace_map.get(&key)
    }

    pub fn select_key(&mut self, key: ProcessKey) -> bool {
        if let Some(idx) = self.rows.iter().position(|r| r.key() == key) {
            self.select_row_index(idx);
            true
        } else {
            false
        }
    }

    pub fn snapshot(&self) -> Option<&Arc<ProcessSnapshot>> {
        self.snapshot.as_ref()
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn sort_col(&self) -> SortColumn {
        self.sort_col
    }

    pub fn sort_dir(&self) -> SortDir {
        self.sort_dir
    }

    pub fn is_order_frozen(&self) -> bool {
        self.freeze_order
    }

    pub fn filter_text(&self) -> &str {
        &self.filter_raw
    }

    pub fn row_at(&self, idx: usize) -> Option<&DisplayRow> {
        self.rows.get(idx)
    }

    pub fn is_suspended(&self, key: ProcessKey) -> bool {
        self.suspended_keys.contains(&key)
    }

    pub fn is_pending_kill(&self, key: ProcessKey) -> bool {
        self.pending_kill_keys.contains(&key)
    }

    pub fn mark_kill_pending(&mut self, key: ProcessKey) {
        self.pending_kill_keys.insert(key);
    }

    pub fn mark_kill_finished(&mut self, key: ProcessKey, exited: bool) {
        self.pending_kill_keys.remove(&key);
        if exited {
            self.suspended_keys.remove(&key);
        }
    }

    pub fn clear_pending_keys(&mut self, keys: &[ProcessKey]) {
        for k in keys {
            self.pending_kill_keys.remove(k);
        }
    }

    pub fn set_suspended(&mut self, key: ProcessKey, suspended: bool) {
        if suspended {
            self.suspended_keys.insert(key);
        } else {
            self.suspended_keys.remove(&key);
        }
    }

    pub fn suspended_count(&self) -> usize {
        self.suspended_keys.len()
    }

    /// Receive a newly published immutable snapshot.
    pub fn on_snapshot(&mut self, snap: Arc<ProcessSnapshot>) {
        // Remember last known details of the selected process before swapping snapshot.
        self.refresh_selected_last_known();
        // Clean up suspended_keys that no longer exist in snapshot.
        self.suspended_keys.retain(|k| snap.by_key.contains_key(k));
        self.snapshot = Some(snap);
        self.rebuild_rows(false);
    }

    /// Force a fresh re-sort (e.g. user presses F5 or explicitly unfreezes).
    pub fn force_resort(&mut self) {
        self.rebuild_rows(true);
    }

    pub fn set_filter(&mut self, query: &str) {
        let trimmed = query.trim();
        if self.filter_raw == trimmed {
            return;
        }
        self.filter_raw = trimmed.to_string();
        self.filter_lower = trimmed.to_lowercase();
        self.rebuild_rows(true);
    }

    pub fn set_sort(&mut self, col: SortColumn) {
        if self.sort_col == col {
            self.sort_dir = self.sort_dir.toggle();
        } else {
            self.sort_col = col;
            self.sort_dir = col.default_dir();
        }
        // Clicking a sort column explicitly reorders the list.
        self.rebuild_rows(true);
    }

    pub fn toggle_freeze_order(&mut self) -> bool {
        self.freeze_order = !self.freeze_order;
        if !self.freeze_order {
            self.rebuild_rows(true);
        }
        self.freeze_order
    }

    pub fn set_freeze_order(&mut self, freeze: bool) {
        if self.freeze_order == freeze {
            return;
        }
        self.freeze_order = freeze;
        if !self.freeze_order {
            self.rebuild_rows(true);
        }
    }

    /// Select a row by its current visual index, binding selection to `(PID, CreationTime)`.
    /// Moving away from a Tombstone removes that Tombstone row.
    pub fn select_row_index(&mut self, idx: usize) {
        let Some(row) = self.rows.get(idx) else {
            return;
        };
        let new_key = row.key();
        let moved_off_tombstone = self.selected != Some(new_key)
            && self
                .rows
                .iter()
                .any(|r| r.is_tombstone() && Some(r.key()) == self.selected);

        self.selected = Some(new_key);
        self.refresh_selected_last_known();

        if moved_off_tombstone {
            self.rows
                .retain(|r| !(r.is_tombstone() && Some(r.key()) != self.selected));
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_last_known = None;
        self.rows.retain(|r| !r.is_tombstone());
    }

    /// Ensure row 0 is selected if nothing is selected yet (useful right on hotkey summon).
    pub fn ensure_default_selection(&mut self) {
        if self.selected_index().is_none() && !self.rows.is_empty() {
            self.select_row_index(0);
        }
    }

    pub fn selected_key(&self) -> Option<ProcessKey> {
        self.selected
    }

    pub fn selected_index(&self) -> Option<usize> {
        let target = self.selected?;
        self.rows.iter().position(|r| r.key() == target)
    }

    pub fn selected_target(&self) -> Option<SelectedTarget> {
        let key = self.selected?;
        if let Some(snap) = self.snapshot.as_ref()
            && let Some(m) = snap.get(key)
        {
            return Some(SelectedTarget {
                key,
                name: m.name.clone(),
                cpu_percent: m.cpu_percent,
                private_commit_bytes: m.private_commit_bytes,
                working_set_bytes: m.working_set_bytes,
                is_exited: false,
                is_suspended: self.suspended_keys.contains(&key),
            });
        }
        // Fallback: Tombstone row for a selected process that exited.
        let tomb = self.rows.iter().find_map(|r| match r {
            DisplayRow::Tombstone(t) if t.key == key => Some(t),
            _ => None,
        })?;
        Some(SelectedTarget {
            key: tomb.key,
            name: tomb.name.clone(),
            cpu_percent: None,
            private_commit_bytes: tomb.last_private_commit_bytes,
            working_set_bytes: tomb.last_working_set_bytes,
            is_exited: true,
            is_suspended: false,
        })
    }

    /// Pure in-memory O(1) cell text provider for `LVS_OWNERDATA` `LVN_GETDISPINFO`.
    pub fn cell_text(&self, row_idx: usize, col_idx: usize) -> String {
        let Some(row) = self.rows.get(row_idx) else {
            return String::new();
        };
        match row {
            DisplayRow::Live(key) => {
                let Some(m) = self.snapshot.as_ref().and_then(|s| s.get(*key)) else {
                    return String::new();
                };
                match col_idx {
                    0 => {
                        let mut label = m.name.clone();
                        if self.pending_kill_keys.contains(key) {
                            label.push_str(" [结束中…]");
                        } else if self.suspended_keys.contains(key) {
                            label.push_str(" [已挂起]");
                        }
                        label
                    }
                    1 => m.key.pid.to_string(),
                    2 => format_cpu(m.cpu_percent),
                    3 => format_bytes(m.private_commit_bytes),
                    4 => format_bytes(m.working_set_bytes),
                    5 => format_rate(m.io_bps),
                    _ => String::new(),
                }
            }
            DisplayRow::Tombstone(t) => match col_idx {
                0 => format!("{} [已退出]", t.name),
                1 => t.key.pid.to_string(),
                2 => "—".to_string(),
                3 => format_bytes(t.last_private_commit_bytes),
                4 => format_bytes(t.last_working_set_bytes),
                5 => "—".to_string(),
                _ => String::new(),
            },
        }
    }

    fn refresh_selected_last_known(&mut self) {
        let Some(sel) = self.selected else {
            return;
        };
        if let Some(m) = self.snapshot.as_ref().and_then(|s| s.get(sel)) {
            self.selected_last_known = Some(TombstoneRow {
                key: m.key,
                name: m.name.clone(),
                last_private_commit_bytes: m.private_commit_bytes,
                last_working_set_bytes: m.working_set_bytes,
            });
        }
    }

    fn matches_filter(&self, m: &ProcessMetrics) -> bool {
        if self.filter_lower.is_empty() {
            return true;
        }
        if m.name_lower.contains(&self.filter_lower) {
            return true;
        }
        if let Some((role, ws)) = self.workspace_map.get(&m.key) {
            if role.to_lowercase().contains(&self.filter_lower) {
                return true;
            }
            if let Some(w) = ws
                && w.to_lowercase().contains(&self.filter_lower)
            {
                return true;
            }
        }
        // Fast PID prefix/substring check if query contains ASCII digits.
        if self.filter_lower.bytes().all(|b| b.is_ascii_digit()) {
            return m.key.pid.to_string().contains(&self.filter_lower);
        }
        false
    }

    fn rebuild_rows(&mut self, force_reorder: bool) {
        let Some(snap) = self.snapshot.as_ref() else {
            self.rows.clear();
            return;
        };

        let prev_selected_pos = self.selected_index();

        if self.freeze_order && !force_reorder && !self.rows.is_empty() {
            // Preserve exact visual row order while values live-update in place.
            // Exited rows disappear UNLESS it is the currently selected row (kept as Tombstone).
            let mut seen = HashSet::with_capacity(self.rows.len());
            let mut next_rows = Vec::with_capacity(self.rows.len() + 16);

            for row in &self.rows {
                let key = row.key();
                if let Some(m) = snap.get(key) {
                    if self.matches_filter(m) {
                        seen.insert(key);
                        next_rows.push(DisplayRow::Live(key));
                    }
                } else if Some(key) == self.selected {
                    // Keep exited selected target as Tombstone at its exact row position!
                    let tomb = match row {
                        DisplayRow::Tombstone(t) => t.clone(),
                        DisplayRow::Live(_) => {
                            self.selected_last_known.clone().unwrap_or(TombstoneRow {
                                key,
                                name: format!("PID {}", key.pid),
                                last_private_commit_bytes: 0,
                                last_working_set_bytes: 0,
                            })
                        }
                    };
                    seen.insert(key);
                    next_rows.push(DisplayRow::Tombstone(tomb));
                }
            }

            // Append newly arrived matching processes at the bottom so existing rows never shift!
            let mut newcomers: Vec<&ProcessMetrics> = snap
                .processes
                .iter()
                .filter(|m| !seen.contains(&m.key) && self.matches_filter(m))
                .collect();
            newcomers.sort_by(|a, b| compare_metrics(a, b, self.sort_col, self.sort_dir));
            for m in newcomers {
                next_rows.push(DisplayRow::Live(m.key));
            }

            self.rows = next_rows;
            return;
        }

        // Standard sorted rebuild (or Workspace-Grouped ordering when workspace_mode is enabled).
        let mut filtered: Vec<&ProcessMetrics> = snap
            .processes
            .iter()
            .filter(|m| self.matches_filter(m))
            .collect();
        if self.workspace_mode {
            let mut ws_mem: HashMap<String, u64> = HashMap::new();
            for m in &filtered {
                if let Some((_, Some(ws))) = self.workspace_map.get(&m.key) {
                    *ws_mem.entry(ws.clone()).or_insert(0) += m.private_commit_bytes;
                }
            }
            filtered.sort_by(|a, b| {
                let ta = self.workspace_map.get(&a.key);
                let tb = self.workspace_map.get(&b.key);
                let wa = ta.and_then(|(_, w)| w.as_deref());
                let wb = tb.and_then(|(_, w)| w.as_deref());
                let tier_a: u8 = if wa.is_some() {
                    0
                } else if ta.is_some() {
                    1
                } else {
                    2
                };
                let tier_b: u8 = if wb.is_some() {
                    0
                } else if tb.is_some() {
                    1
                } else {
                    2
                };
                tier_a
                    .cmp(&tier_b)
                    .then_with(|| {
                        if let (Some(sa), Some(sb)) = (wa, wb) {
                            let ma = ws_mem.get(sa).copied().unwrap_or(0);
                            let mb = ws_mem.get(sb).copied().unwrap_or(0);
                            mb.cmp(&ma).then_with(|| sa.cmp(sb))
                        } else {
                            std::cmp::Ordering::Equal
                        }
                    })
                    .then_with(|| compare_metrics(a, b, self.sort_col, self.sort_dir))
            });
        } else {
            filtered.sort_by(|a, b| compare_metrics(a, b, self.sort_col, self.sort_dir));
        }

        let mut next_rows: Vec<DisplayRow> = filtered
            .into_iter()
            .map(|m| DisplayRow::Live(m.key))
            .collect();

        // Even when not frozen, if the selected target just vanished, keep it as a Tombstone
        // at its previous index so a quick Delete press never kills the process that slid into its slot.
        if let Some(sel) = self.selected {
            let still_live = snap.by_key.contains_key(&sel);
            if !still_live && !force_reorder {
                if let Some(tomb) = self.selected_last_known.clone() {
                    let insert_at = prev_selected_pos.unwrap_or(0).min(next_rows.len());
                    next_rows.insert(insert_at, DisplayRow::Tombstone(tomb));
                }
            } else if !still_live && force_reorder {
                // Explicit F5 / sort / filter clears stale tombstone.
                self.selected = None;
                self.selected_last_known = None;
            }
        }

        self.rows = next_rows;
    }
}

impl Default for ViewModel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Instant;

    fn make_snap(seq: u64, items: &[(u32, u64, &str, Option<f32>, u64)]) -> Arc<ProcessSnapshot> {
        let mut processes = Vec::new();
        let mut by_key = HashMap::new();
        for &(pid, ct, name, cpu, priv_bytes) in items {
            let key = ProcessKey {
                pid,
                create_time: ct,
            };
            by_key.insert(key, processes.len());
            processes.push(ProcessMetrics {
                key,
                parent_pid: 1,
                name: name.to_string(),
                name_lower: name.to_lowercase(),
                cpu_percent: cpu,
                private_commit_bytes: priv_bytes,
                working_set_bytes: priv_bytes,
                io_bps: Some(0),
                thread_count: 1,
                handle_count: 10,
            });
        }
        Arc::new(ProcessSnapshot {
            seq,
            captured_at: Instant::now(),
            sample_duration_us: 300,
            processes,
            by_key,
            total_cpu_percent: None,
            total_io_bps: None,
            mem_used_bytes: 0,
            mem_total_bytes: 0,
            mem_load_percent: 0,
            logical_cpus: 8,
            last_error: None,
        })
    }

    #[test]
    fn exited_selected_process_becomes_tombstone_preventing_wrong_kill() {
        let mut vm = ViewModel::new();
        let s1 = make_snap(
            1,
            &[
                (10, 1000, "top.exe", Some(80.0), 100),
                (20, 2000, "target.exe", Some(50.0), 200),
                (30, 3000, "innocent.exe", Some(10.0), 300),
            ],
        );
        vm.on_snapshot(s1);
        // User selects row 1: target.exe (PID 20, ct 2000).
        vm.select_row_index(1);
        assert_eq!(vm.selected_target().unwrap().name, "target.exe");

        // Next snapshot: target.exe exits, AND PID 20 is reused by brand-new process!
        let s2 = make_snap(
            2,
            &[
                (10, 1000, "top.exe", Some(80.0), 100),
                (20, 9999, "reused_pid.exe", Some(60.0), 250),
                (30, 3000, "innocent.exe", Some(10.0), 300),
            ],
        );
        vm.on_snapshot(s2);

        // Selection MUST remain bound to old (20, 2000) as Tombstone at index 1 — NEVER silently switch to reused_pid.exe!
        assert_eq!(vm.selected_index(), Some(1));
        let sel = vm.selected_target().unwrap();
        assert_eq!(
            sel.key,
            ProcessKey {
                pid: 20,
                create_time: 2000
            }
        );
        assert!(sel.is_exited);
        assert!(vm.cell_text(1, 0).contains("[已退出]"));

        // Moving selection away clears the tombstone.
        vm.select_row_index(0);
        assert_eq!(vm.selected_target().unwrap().name, "top.exe");
        assert!(!vm.rows.iter().any(|r| r.is_tombstone()));
    }

    #[test]
    fn freeze_order_prevents_rows_from_jumping_while_values_update() {
        let mut vm = ViewModel::new();
        let s1 = make_snap(
            1,
            &[
                (10, 100, "a.exe", Some(90.0), 100),
                (20, 200, "b.exe", Some(10.0), 100),
            ],
        );
        vm.on_snapshot(s1);
        assert_eq!(vm.cell_text(0, 0), "a.exe");
        assert_eq!(vm.cell_text(1, 0), "b.exe");

        vm.set_freeze_order(true);

        // Now b.exe spikes to 95%, a.exe drops to 5%.
        let s2 = make_snap(
            2,
            &[
                (10, 100, "a.exe", Some(5.0), 100),
                (20, 200, "b.exe", Some(95.0), 100),
            ],
        );
        vm.on_snapshot(s2);

        // Order MUST stay [a.exe, b.exe], while displayed CPU values live-update!
        assert_eq!(vm.cell_text(0, 0), "a.exe");
        assert_eq!(vm.cell_text(0, 2), "5.0%");
        assert_eq!(vm.cell_text(1, 0), "b.exe");
        assert_eq!(vm.cell_text(1, 2), "95.0%");
    }

    #[test]
    fn none_cpu_always_sorts_below_zero_percent() {
        let mut vm = ViewModel::new();
        let s1 = make_snap(
            1,
            &[
                (1, 10, "newbie.exe", None, 100),
                (2, 20, "idle.exe", Some(0.0), 100),
                (3, 30, "busy.exe", Some(42.5), 100),
            ],
        );
        vm.on_snapshot(s1);
        assert_eq!(vm.cell_text(0, 0), "busy.exe");
        assert_eq!(vm.cell_text(1, 0), "idle.exe");
        assert_eq!(vm.cell_text(2, 0), "newbie.exe");
        assert_eq!(vm.cell_text(2, 2), "—");
    }
}
