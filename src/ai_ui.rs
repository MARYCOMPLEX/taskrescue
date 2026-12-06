use std::sync::Arc;

use crate::canvas::{FRect, FontSet, Painter, TextAlign};
use crate::i18n::{is_zh, tr};
use crate::inspect::{EvidenceStatus, LocalVerdict, ProcessDossier};
use crate::model::{ProcessKey, SortColumn, format_bytes, format_cpu};
use crate::privacy::AiConfig;
use crate::theme::{Color, Theme, ThemeMode};
use crate::tools::{ActionProposal, ToolTraceItem};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum HitAction {
    Sort(SortColumn),
    ToggleFreeze,
    ToggleSuspend,
    OpenKillOne,
    OpenKillTree,
    Refresh,
    ToggleTheme,
    ToggleHud,
    ToggleWorkspaceView,
    ToggleAiDrawer,
    OpenAiSettings,
    AiQuickExplain,
    AiQuickCompare,
    AiQuickCleanup,
    AiFocusInput,
    AiSend,
    AiCancel,
    ToggleEvidenceExpand,
    ProposalSelect(usize),
    ProposalSuspend(usize),
    ProposalKill(usize),
    SettingsPreset(u8),
    SettingsToggleSendRawCmd,
    SettingsToggleExtendedMeta,
    SettingsToggleOffline,
    SettingsProbe,
    SettingsPreviewPayload,
    SettingsCancel,
    SettingsSave,
    PayloadClose,
    HudToggleExplain,
    HudOpenFullAi,
    WinMin,
    WinMax,
    WinClose,
    FocusSearch,
    Row(usize),
    ScrollbarTrack,
    ModalCancel,
    ModalConfirmOne,
    ModalConfirmTree,
    ModalBackdrop,
    NoopInsideCard,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct HitBox {
    pub rect: FRect,
    pub action: HitAction,
}

#[derive(Clone, Debug)]
pub(crate) struct SettingsModalState {
    pub draft: AiConfig,
    pub has_saved_key: bool,
    pub probe_status: String,
    pub probing: bool,
    pub url_rect: FRect,
    pub key_rect: FRect,
    pub model_rect: FRect,
}

#[derive(Clone, Debug)]
pub(crate) struct PayloadPreviewModal {
    pub json_text: String,
    pub send_raw_cmdline: bool,
    pub scroll_y: i32,
    pub max_scroll_y: i32,
    pub viewport_rect: FRect,
}

pub(crate) struct AiUiState {
    pub drawer_open: bool,
    pub ai_config: AiConfig,
    pub selected_dossier: Option<Arc<ProcessDossier>>,
    pub last_inspected_key: Option<ProcessKey>,
    pub evidence_expanded: bool,
    pub active_run_id: u64,
    pub running: bool,
    pub using_remote_llm: bool,
    pub pinned_key: Option<ProcessKey>,
    pub pinned_name: Option<String>,
    pub traces: Vec<ToolTraceItem>,
    pub response_text: String,
    pub error_note: Option<String>,
    pub proposals: Vec<ActionProposal>,
    pub scroll_y: i32,
    pub max_scroll_y: i32,
    pub viewport_rect: FRect,
    pub input_rect: FRect,
    pub input_focused: bool,
    pub input_has_text: bool,
    pub settings_modal: Option<SettingsModalState>,
    pub payload_modal: Option<PayloadPreviewModal>,
    pub hud_explain_open: bool,
}

impl AiUiState {
    pub fn new(ai_config: AiConfig, open_by_default: bool) -> Self {
        Self {
            drawer_open: open_by_default,
            ai_config,
            selected_dossier: None,
            last_inspected_key: None,
            evidence_expanded: false,
            active_run_id: 0,
            running: false,
            using_remote_llm: false,
            pinned_key: None,
            pinned_name: None,
            traces: Vec::new(),
            response_text: String::new(),
            error_note: None,
            proposals: Vec::new(),
            scroll_y: 0,
            max_scroll_y: 0,
            viewport_rect: FRect::new(0, 0, 0, 0),
            input_rect: FRect::new(0, 0, 0, 0),
            input_focused: false,
            input_has_text: false,
            settings_modal: None,
            payload_modal: None,
            hud_explain_open: false,
        }
    }

    pub fn has_any_modal(&self) -> bool {
        self.settings_modal.is_some() || self.payload_modal.is_some()
    }
}

pub(crate) fn scale_px(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

pub(crate) fn compute_drawer_width(total_w: i32, dpi: u32) -> i32 {
    let ideal = scale_px(400, dpi);
    let max_allowed = (total_w * 42 / 100).max(scale_px(310, dpi));
    ideal.min(max_allowed)
}

pub(crate) fn compute_ai_input_rect(w: i32, h: i32, dpi: u32) -> FRect {
    let s = |v: i32| scale_px(v, dpi);
    let dw = compute_drawer_width(w, dpi);
    let drawer_x = w - dw;
    let x0 = drawer_x + 1;
    let inner_dw = (dw - 1).max(120);
    let footer_h = s(34);
    let comp_h = s(52);
    let comp_y = h - footer_h - 1 - comp_h;
    let pill_m = s(12);
    let inp_h = s(34);
    let inp_x = x0 + pill_m;
    let inp_y = comp_y + (comp_h - inp_h) / 2;
    let inp_w = inner_dw - pill_m * 2;
    let send_sz = s(24);
    let send_x = inp_x + inp_w - send_sz - s(5);
    FRect::new(
        inp_x + s(10),
        inp_y + s(8),
        (send_x - inp_x - s(16)).max(s(60)),
        s(18),
    )
}

pub(crate) fn compute_settings_field_rects(w: i32, h: i32, dpi: u32) -> (FRect, FRect, FRect) {
    let s = |v: i32| scale_px(v, dpi);
    let mw = s(548).min(w - s(36));
    let mh = s(524).min(h - s(28));
    let mx = (w - mw) / 2;
    let my = (h - mh) / 2;
    let pad = s(22);
    let ix = mx + pad;
    let iw = mw - pad * 2;
    let mut cy = my + pad + s(46) + s(30) + s(12);
    let field_h = s(30);
    let mut next_field = || -> FRect {
        cy += s(18);
        let r = FRect::new(ix + s(9), cy + s(6), iw - s(18), s(18));
        cy += field_h + s(8);
        r
    };
    let r_url = next_field();
    let r_key = next_field();
    let r_model = next_field();
    (r_url, r_key, r_model)
}

fn verdict_colors(verdict: &LocalVerdict, t: &Theme) -> (Color, Color) {
    match verdict {
        LocalVerdict::Keep => (t.pill_green_bg, t.pill_green_fg),
        LocalVerdict::CheckSessionFirst => (t.pill_susp_bg, t.pill_susp_fg),
        LocalVerdict::CandidateForProposal => (t.pill_high_bg, t.pill_high_fg),
    }
}

/// Minimal, quiet AI Advisor Drawer: keeps heavy diagnostics behind the agent's tools and
/// optional "Details" toggle so the user sees only the target summary, clear answer, and actions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_ai_drawer(
    p: &Painter,
    ai: &mut AiUiState,
    fonts: &FontSet,
    t: &Theme,
    dpi: u32,
    drawer_r: FRect,
    current_selected_key: Option<ProcessKey>,
    hover: Option<HitAction>,
    hits: &mut Vec<HitBox>,
) {
    let s = |v: i32| scale_px(v, dpi);
    let zh = is_zh();

    p.fill_rect(drawer_r, t.bg_window);
    p.fill_rect(
        FRect::new(drawer_r.x, drawer_r.y, 1, drawer_r.h),
        t.border_hairline,
    );

    let x0 = drawer_r.x + 1;
    let dw = (drawer_r.w - 1).max(120);

    // ── 1. Minimal Drawer Header (44px) ──
    let hdr_h = s(44);
    let hdr_r = FRect::new(x0, drawer_r.y, dw, hdr_h);
    p.fill_rect(hdr_r, t.bg_toolbar);

    let title = tr("AI 顾问", "AI Advisor");
    let (tw, _) = p.measure_text(title, fonts.ui_med);
    p.draw_text(
        title,
        FRect::new(x0 + s(14), hdr_r.y, tw + s(6), hdr_h),
        fonts.ui_med,
        t.text_primary,
        TextAlign::Left,
    );

    // Right controls: [Close] [Settings] [Model pill]
    let icon_sz = s(26);
    let icon_y = hdr_r.y + (hdr_h - icon_sz) / 2;
    let mut rx = x0 + dw - s(10);

    rx -= icon_sz;
    let close_r = FRect::new(rx, icon_y, icon_sz, icon_sz);
    if hover == Some(HitAction::ToggleAiDrawer) {
        p.fill_round_rect(close_r, 6.0, t.bg_subtle);
    }
    p.draw_icon_win_close(
        close_r.x as f32 + close_r.w as f32 * 0.5,
        close_r.y as f32 + close_r.h as f32 * 0.5,
        t.text_secondary,
    );
    hits.push(HitBox {
        rect: close_r,
        action: HitAction::ToggleAiDrawer,
    });
    rx -= s(4);

    rx -= icon_sz;
    let gear_r = FRect::new(rx, icon_y, icon_sz, icon_sz);
    if hover == Some(HitAction::OpenAiSettings) {
        p.fill_round_rect(gear_r, 6.0, t.bg_subtle);
    }
    p.draw_icon_gear(
        gear_r.x as f32 + gear_r.w as f32 * 0.5,
        gear_r.y as f32 + gear_r.h as f32 * 0.5,
        s(14) as f32,
        t.text_secondary,
    );
    hits.push(HitBox {
        rect: gear_r,
        action: HitAction::OpenAiSettings,
    });
    rx -= s(6);

    let model_lbl = ai.ai_config.short_label();
    let max_pill_w = (rx - (x0 + s(18) + tw + s(8))).max(s(72));
    let (mlw, _) = p.measure_text(&model_lbl, fonts.ui_xs);
    let pill_w = (mlw + s(18)).min(max_pill_w);
    let pill_h = s(22);
    rx -= pill_w;
    let model_r = FRect::new(rx, hdr_r.y + (hdr_h - pill_h) / 2, pill_w, pill_h);
    let mbg = if hover == Some(HitAction::OpenAiSettings) {
        t.bg_hover
    } else {
        t.bg_subtle
    };
    p.fill_round_rect(model_r, 6.0, mbg);
    p.draw_text(
        &model_lbl,
        FRect::new(
            model_r.x + s(9),
            model_r.y,
            (pill_w - s(16)).max(20),
            pill_h,
        ),
        fonts.ui_xs,
        t.text_secondary,
        TextAlign::Left,
    );
    hits.push(HitBox {
        rect: model_r,
        action: HitAction::OpenAiSettings,
    });

    p.fill_rect(FRect::new(x0, hdr_r.y + hdr_h, dw, 1), t.border_hairline);

    // ── 2. Clean 3-Action Bar (38px) ──
    let chips_y = hdr_r.y + hdr_h + 1;
    let chips_h = s(38);
    p.fill_rect(FRect::new(x0, chips_y, dw, chips_h), t.bg_toolbar);

    let chip_defs: [(&str, HitAction); 3] = [
        (tr("解释进程", "Explain"), HitAction::AiQuickExplain),
        (tr("对比同名", "Compare"), HitAction::AiQuickCompare),
        (tr("优化建议", "Optimize"), HitAction::AiQuickCleanup),
    ];
    let pad_x = s(12);
    let chip_gap = s(6);
    let chip_h = s(26);
    let chip_y = chips_y + (chips_h - chip_h) / 2;
    let chip_w = ((dw - pad_x * 2 - chip_gap * 2) / 3).max(s(64));
    for (idx, (lbl, act)) in chip_defs.iter().enumerate() {
        let cx = x0 + pad_x + (idx as i32) * (chip_w + chip_gap);
        let cr = FRect::new(cx, chip_y, chip_w, chip_h);
        let hov = hover == Some(*act);
        p.fill_round_rect(cr, 7.0, if hov { t.bg_hover } else { t.bg_subtle });
        p.draw_text(lbl, cr, fonts.ui_xs_bold, t.text_primary, TextAlign::Center);
        hits.push(HitBox {
            rect: cr,
            action: *act,
        });
    }
    p.fill_rect(FRect::new(x0, chips_y + chips_h, dw, 1), t.border_hairline);

    // ── 3. Bottom Composer (52px) ──
    let comp_h = s(52);
    let comp_y = drawer_r.y + drawer_r.h - comp_h;
    p.fill_rect(FRect::new(x0, comp_y - 1, dw, 1), t.border_hairline);
    p.fill_rect(FRect::new(x0, comp_y, dw, comp_h), t.bg_toolbar);

    let pill_m = s(12);
    let inp_h = s(34);
    let inp_pill = FRect::new(
        x0 + pill_m,
        comp_y + (comp_h - inp_h) / 2,
        dw - pill_m * 2,
        inp_h,
    );
    p.fill_round_rect(inp_pill, 9.0, t.bg_subtle);
    p.stroke_round_rect(
        inp_pill,
        9.0,
        if ai.input_focused {
            t.accent_blue
        } else {
            t.border_hairline
        },
        1.0,
    );

    let send_sz = s(24);
    let send_r = FRect::new(
        inp_pill.x + inp_pill.w - send_sz - s(5),
        inp_pill.y + (inp_h - send_sz) / 2,
        send_sz,
        send_sz,
    );
    let edit_r = FRect::new(
        inp_pill.x + s(10),
        inp_pill.y + s(8),
        (send_r.x - inp_pill.x - s(16)).max(s(60)),
        s(18),
    );
    ai.input_rect = edit_r;

    if !ai.input_focused && !ai.input_has_text {
        p.draw_text(
            tr(
                "向 AI 提问关于当前进程的问题…",
                "Ask about the selected process...",
            ),
            FRect::new(inp_pill.x + s(10), inp_pill.y, edit_r.w, inp_h),
            fonts.ui_sm,
            t.text_tertiary,
            TextAlign::Left,
        );
    }
    hits.push(HitBox {
        rect: FRect::new(inp_pill.x, inp_pill.y, send_r.x - inp_pill.x - s(2), inp_h),
        action: HitAction::AiFocusInput,
    });

    if ai.running {
        let hov = hover == Some(HitAction::AiCancel);
        p.fill_round_rect(
            send_r,
            999.0,
            if hov {
                t.accent_red_hover
            } else {
                t.accent_red
            },
        );
        let sq = s(8);
        p.fill_round_rect(
            FRect::new(
                send_r.x + (send_sz - sq) / 2,
                send_r.y + (send_sz - sq) / 2,
                sq,
                sq,
            ),
            2.0,
            t.text_on_accent,
        );
        hits.push(HitBox {
            rect: send_r,
            action: HitAction::AiCancel,
        });
    } else {
        let hov = hover == Some(HitAction::AiSend);
        p.fill_round_rect(
            send_r,
            999.0,
            if hov {
                t.accent_indigo_hover
            } else {
                t.accent_indigo
            },
        );
        p.draw_icon_send_up(
            send_r.x as f32 + send_r.w as f32 * 0.5,
            send_r.y as f32 + send_r.h as f32 * 0.5,
            s(13) as f32,
            t.text_on_accent,
        );
        hits.push(HitBox {
            rect: send_r,
            action: HitAction::AiSend,
        });
    }

    // ── 4. Scrollable Viewport ──
    let view_y = chips_y + chips_h + 1;
    let view_h = (comp_y - 1 - view_y).max(s(80));
    let view_r = FRect::new(x0, view_y, dw, view_h);
    ai.viewport_rect = view_r;

    let card_pad = s(12);
    let sb_pad = s(7);
    let card_x = x0 + card_pad;
    let card_w = (dw - card_pad * 2 - sb_pad).max(s(180));
    let inner_pad = s(12);
    let inner_w = (card_w - inner_pad * 2).max(s(120));

    let mut cur_y = view_y + card_pad - ai.scroll_y;
    p.set_clip(view_r);

    // ── Card A: Ultra-Compact 2-Line Selected Target Summary (Raw Details Hidden by Default!) ──
    if let Some(dos) = ai.selected_dossier.clone() {
        let (vbg, vfg) = verdict_colors(&dos.verdict, t);
        let verdict_lbl = dos.verdict.label();
        let (vlw, _) = p.measure_text(verdict_lbl, fonts.ui_xs_bold);
        let v_pill_w = vlw + s(16);

        let toggle_lbl = if ai.evidence_expanded {
            tr("收起详情", "Hide")
        } else {
            tr("详情", "Details")
        };
        let (tlw, _) = p.measure_text(toggle_lbl, fonts.ui_xs);
        let tog_w = tlw + s(10);

        let sub_line = match &dos.workspace {
            Some(ws) => format!(
                "{} · {} · CPU {}",
                ws.name,
                format_bytes(dos.private_commit_bytes),
                format_cpu(dos.cpu_percent)
            ),
            None => format!(
                "{} · {} · CPU {}",
                dos.role,
                format_bytes(dos.private_commit_bytes),
                format_cpu(dos.cpu_percent)
            ),
        };

        // Optional expanded technical details (only computed & shown when user clicks Details!)
        let mut detail_rows: Vec<(String, Color)> = Vec::new();
        let mut details_h = 0i32;
        if ai.evidence_expanded {
            let ws_txt = dos
                .workspace
                .as_ref()
                .map(|w| w.name.as_str())
                .unwrap_or(tr("未知", "Unknown"));
            let items = [
                if zh {
                    format!("角色：{} ({})", dos.role, dos.role_source)
                } else {
                    format!("Role: {}", dos.role)
                },
                if zh {
                    format!("工作区：{ws_txt} · {}", dos.parent_summary)
                } else {
                    format!("Workspace: {ws_txt} · {}", dos.parent_summary)
                },
                if zh {
                    format!("网络：{}", dos.tcp.describe())
                } else {
                    format!("Network: {}", dos.tcp.describe())
                },
                if zh {
                    format!("趋势：{}", dos.trend.summary)
                } else {
                    format!("Trend: {}", dos.trend.summary)
                },
            ];
            details_h += s(10);
            for line in items {
                let lh = p
                    .measure_text_wrapped(&line, inner_w, fonts.ui_xs)
                    .max(s(15));
                details_h += lh + s(3);
                detail_rows.push((line, t.text_secondary));
            }
            for e in &dos.evidence {
                if e.status == EvidenceStatus::AccessDenied {
                    let msg = if zh {
                        format!("受限：{} (权限不足)", e.label)
                    } else {
                        format!("Restricted: {} (access denied)", e.label)
                    };
                    let lh = p
                        .measure_text_wrapped(&msg, inner_w, fonts.ui_xs)
                        .max(s(15));
                    details_h += lh + s(3);
                    detail_rows.push((msg, t.accent_amber));
                }
            }
        }

        let card_h = s(11) + s(21) + s(4) + s(18) + details_h + s(11);
        let card_r = FRect::new(card_x, cur_y, card_w, card_h);
        p.fill_round_rect(card_r, 10.0, t.bg_surface);
        p.stroke_round_rect(card_r, 10.0, t.border_hairline, 1.0);

        let ix = card_r.x + inner_pad;
        let mut cy = card_r.y + s(11);

        let title_str = format!("{}  PID {}", dos.name, dos.key.pid);
        p.draw_text(
            &title_str,
            FRect::new(ix, cy, (inner_w - v_pill_w - s(8)).max(s(80)), s(21)),
            fonts.ui_med,
            t.text_primary,
            TextAlign::Left,
        );
        let vr = FRect::new(ix + inner_w - v_pill_w, cy + s(1), v_pill_w, s(19));
        p.fill_round_rect(vr, 999.0, vbg);
        p.draw_text(verdict_lbl, vr, fonts.ui_xs_bold, vfg, TextAlign::Center);
        cy += s(25);

        p.draw_text(
            &sub_line,
            FRect::new(ix, cy, (inner_w - tog_w - s(6)).max(s(80)), s(18)),
            fonts.ui_xs,
            t.text_secondary,
            TextAlign::Left,
        );
        let tog_r = FRect::new(ix + inner_w - tog_w, cy, tog_w, s(18));
        if hover == Some(HitAction::ToggleEvidenceExpand) {
            p.fill_round_rect(tog_r, 5.0, t.bg_subtle);
        }
        p.draw_text(
            toggle_lbl,
            tog_r,
            fonts.ui_xs,
            t.accent_blue,
            TextAlign::Right,
        );
        if view_r.contains(tog_r.x + 2, tog_r.y + tog_r.h / 2) {
            hits.push(HitBox {
                rect: tog_r,
                action: HitAction::ToggleEvidenceExpand,
            });
        }
        cy += s(20);

        if ai.evidence_expanded {
            p.fill_rect(FRect::new(ix, cy + s(2), inner_w, 1), t.border_hairline);
            cy += s(8);
            for (line, col) in &detail_rows {
                let lh = p
                    .measure_text_wrapped(line, inner_w, fonts.ui_xs)
                    .max(s(15));
                p.draw_text_wrapped(
                    line,
                    FRect::new(ix, cy, inner_w, lh + s(2)),
                    fonts.ui_xs,
                    *col,
                );
                cy += lh + s(3);
            }
        }

        cur_y += card_h + s(10);
    }

    // ── Card B: Clean, Spacious Main AI Answer Area ──
    let show_analysis = ai.running
        || !ai.response_text.is_empty()
        || !ai.traces.is_empty()
        || ai.error_note.is_some();

    if !show_analysis {
        let hint = tr(
            "底层命令行、端口与父进程信息会在后台提供给 AI 工具分析。\n\n点击上方「解释进程」「对比同名」或直接在下方提问。",
            "Command line, parent chain, and TCP metadata are passed to AI tools on demand.\n\nChoose an action above or ask a question below.",
        );
        let hh = p
            .measure_text_wrapped(hint, inner_w, fonts.ui_sm)
            .max(s(40));
        let card_h = hh + s(28);
        let card_r = FRect::new(card_x, cur_y, card_w, card_h);
        p.fill_round_rect(card_r, 10.0, t.bg_surface);
        p.stroke_round_rect(card_r, 10.0, t.border_hairline, 1.0);
        p.draw_text_wrapped(
            hint,
            FRect::new(card_r.x + inner_pad, card_r.y + s(14), inner_w, hh + s(4)),
            fonts.ui_sm,
            t.text_secondary,
        );
        cur_y += card_h + s(10);
    } else {
        let target_changed = ai.pinned_key.is_some()
            && current_selected_key.is_some()
            && ai.pinned_key != current_selected_key;

        let status_line = if ai.running {
            tr("正在分析…", "Analyzing...").to_string()
        } else if !ai.traces.is_empty() {
            let total_ms: f64 = ai.traces.iter().map(|tr| tr.duration_ms).sum();
            if zh {
                format!(
                    "已完成 · {} 项只读检查 ({:.1} ms)",
                    ai.traces.len(),
                    total_ms
                )
            } else {
                let unit = if ai.traces.len() == 1 {
                    "check"
                } else {
                    "checks"
                };
                format!(
                    "Done · {} read-only {unit} ({:.1} ms)",
                    ai.traces.len(),
                    total_ms
                )
            }
        } else {
            tr("分析结果", "Analysis").to_string()
        };

        let body_str = if ai.response_text.is_empty() && ai.running {
            tr(
                "正在采集上下文并生成回答，左侧列表可随时操作。",
                "Gathering process context and streaming response...",
            )
            .to_string()
        } else {
            ai.response_text.clone()
        };
        let body_h = p
            .measure_text_wrapped(&body_str, inner_w, fonts.ui_sm)
            .max(s(22));

        let err_h = if let Some(ref e) = ai.error_note {
            p.measure_text_wrapped(e, inner_w, fonts.ui_xs).max(s(16)) + s(8)
        } else {
            0
        };

        // Compact action buttons inside the answer card (only show up to 3 proposals cleanly)
        let prop_count = ai.proposals.len().min(3);
        let prop_block_h = if prop_count > 0 {
            s(12) + (prop_count as i32) * s(34)
        } else {
            0
        };

        let card_h = s(12)
            + s(20) // status header
            + if target_changed { s(26) } else { 0 }
            + s(6)
            + body_h
            + if err_h > 0 { s(8) + err_h } else { 0 }
            + prop_block_h
            + s(12);

        let card_r = FRect::new(card_x, cur_y, card_w, card_h);
        p.fill_round_rect(card_r, 10.0, t.bg_surface);
        p.stroke_round_rect(card_r, 10.0, t.border_hairline, 1.0);

        let ix = card_r.x + inner_pad;
        let mut cy = card_r.y + s(11);

        p.draw_text(
            &status_line,
            FRect::new(ix, cy, inner_w - s(60), s(18)),
            fonts.ui_xs,
            t.text_tertiary,
            TextAlign::Left,
        );
        if ai.running {
            let cancel_r = FRect::new(ix + inner_w - s(52), cy - s(1), s(52), s(20));
            p.fill_round_rect(
                cancel_r,
                5.0,
                if hover == Some(HitAction::AiCancel) {
                    t.accent_red
                } else {
                    t.bg_subtle
                },
            );
            p.draw_text(
                tr("停止", "Stop"),
                cancel_r,
                fonts.ui_xs_bold,
                if hover == Some(HitAction::AiCancel) {
                    t.text_on_accent
                } else {
                    t.text_secondary
                },
                TextAlign::Center,
            );
            if view_r.contains(cancel_r.x + 4, cancel_r.y + cancel_r.h / 2) {
                hits.push(HitBox {
                    rect: cancel_r,
                    action: HitAction::AiCancel,
                });
            }
        }
        cy += s(20);

        if target_changed {
            let pin_txt = match (&ai.pinned_name, &ai.pinned_key) {
                (Some(nm), Some(k)) => {
                    if zh {
                        format!("当前结果锁定于 {nm} (PID {})", k.pid)
                    } else {
                        format!("Pinned to {nm} (PID {})", k.pid)
                    }
                }
                _ => tr("当前结果已锁定原目标", "Result pinned to prior target").to_string(),
            };
            let bar_r = FRect::new(ix, cy, inner_w, s(22));
            p.fill_round_rect(bar_r, 6.0, t.bg_subtle);
            p.draw_text(
                &pin_txt,
                FRect::new(bar_r.x + s(8), bar_r.y, inner_w - s(78), bar_r.h),
                fonts.ui_xs,
                t.text_secondary,
                TextAlign::Left,
            );
            let re_r = FRect::new(bar_r.x + inner_w - s(68), bar_r.y + s(2), s(64), s(18));
            p.fill_round_rect(re_r, 5.0, t.accent_blue);
            p.draw_text(
                tr("分析新行", "Analyze"),
                re_r,
                fonts.ui_xs_bold,
                t.text_on_accent,
                TextAlign::Center,
            );
            if view_r.contains(re_r.x + 4, re_r.y + re_r.h / 2) {
                hits.push(HitBox {
                    rect: re_r,
                    action: HitAction::AiQuickExplain,
                });
            }
            cy += s(26);
        }

        cy += s(4);
        p.draw_text_wrapped(
            &body_str,
            FRect::new(ix, cy, inner_w, body_h + s(4)),
            fonts.ui_sm,
            t.text_primary,
        );
        cy += body_h;

        if let Some(ref e) = ai.error_note {
            cy += s(8);
            p.fill_rect(FRect::new(ix, cy, inner_w, 1), t.border_hairline);
            cy += s(6);
            p.draw_text_wrapped(
                e,
                FRect::new(ix, cy, inner_w, err_h),
                fonts.ui_xs,
                t.text_tertiary,
            );
            cy += err_h;
        }

        // Compact inline verified action rows (no redundant stacked boxes!)
        if prop_count > 0 {
            cy += s(8);
            p.fill_rect(FRect::new(ix, cy, inner_w, 1), t.border_hairline);
            cy += s(8);
            for (idx, prop) in ai.proposals.iter().take(prop_count).enumerate() {
                let row_h = s(28);
                let mut rx_btn = ix + inner_w;
                if prop.can_propose_terminate {
                    let lbl = tr("结束…", "Stop...");
                    let bw = s(58);
                    rx_btn -= bw;
                    let kr = FRect::new(rx_btn, cy, bw, s(24));
                    let hov = hover == Some(HitAction::ProposalKill(idx));
                    p.fill_round_rect(kr, 6.0, if hov { t.accent_red } else { t.pill_high_bg });
                    p.draw_text(
                        lbl,
                        kr,
                        fonts.ui_xs_bold,
                        if hov {
                            t.text_on_accent
                        } else {
                            t.pill_high_fg
                        },
                        TextAlign::Center,
                    );
                    if view_r.contains(kr.x + 4, kr.y + kr.h / 2) {
                        hits.push(HitBox {
                            rect: kr,
                            action: HitAction::ProposalKill(idx),
                        });
                    }
                    rx_btn -= s(6);
                }
                if prop.can_propose_suspend {
                    let lbl = tr("挂起", "Pause");
                    let bw = s(48);
                    rx_btn -= bw;
                    let sr = FRect::new(rx_btn, cy, bw, s(24));
                    p.fill_round_rect(
                        sr,
                        6.0,
                        if hover == Some(HitAction::ProposalSuspend(idx)) {
                            t.bg_hover
                        } else {
                            t.bg_subtle
                        },
                    );
                    p.draw_text(lbl, sr, fonts.ui_xs, t.text_primary, TextAlign::Center);
                    if view_r.contains(sr.x + 4, sr.y + sr.h / 2) {
                        hits.push(HitBox {
                            rect: sr,
                            action: HitAction::ProposalSuspend(idx),
                        });
                    }
                    rx_btn -= s(6);
                }

                let name_r = FRect::new(ix, cy, (rx_btn - ix - s(4)).max(s(70)), s(24));
                let plbl = format!("{} ({})", prop.name, prop.key.pid);
                p.draw_text(
                    &plbl,
                    name_r,
                    fonts.ui_xs_bold,
                    t.text_primary,
                    TextAlign::Left,
                );
                if view_r.contains(name_r.x + 4, name_r.y + name_r.h / 2) {
                    hits.push(HitBox {
                        rect: name_r,
                        action: HitAction::ProposalSelect(idx),
                    });
                }
                cy += row_h + s(4);
            }
        }

        cur_y += card_h + s(10);
    }

    p.reset_clip();

    // Scrollbar
    let total_content_h = (cur_y + ai.scroll_y) - (view_y + card_pad) + card_pad;
    ai.max_scroll_y = (total_content_h - view_h).max(0);
    ai.scroll_y = ai.scroll_y.clamp(0, ai.max_scroll_y);

    if ai.max_scroll_y > 0 {
        let sb_w = s(5);
        let track_h = (view_h - s(10)).max(24);
        let thumb_h = ((track_h as f32) * (view_h as f32 / total_content_h.max(1) as f32))
            .round()
            .max(s(28) as f32) as i32;
        let travel = (track_h - thumb_h).max(1);
        let ty = view_y
            + s(5)
            + ((ai.scroll_y as f32 / ai.max_scroll_y as f32) * travel as f32).round() as i32;
        p.fill_round_rect(
            FRect::new(x0 + dw - sb_w - s(4), ty, sb_w, thumb_h),
            3.0,
            t.scrollbar_thumb,
        );
    }
}

/// Spotlight HUD `?` inline 2-line quick attribution strip.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_hud_explain_card(
    p: &Painter,
    dossier: Option<&ProcessDossier>,
    fonts: &FontSet,
    t: &Theme,
    dpi: u32,
    card_r: FRect,
    hover: Option<HitAction>,
    hits: &mut Vec<HitBox>,
) {
    let s = |v: i32| scale_px(v, dpi);
    p.fill_round_rect(card_r, 10.0, t.bg_surface);
    p.stroke_round_rect(card_r, 10.0, t.border_strong, 1.0);

    let pad = s(12);
    let ix = card_r.x + pad;
    let iw = card_r.w - pad * 2;

    if let Some(dos) = dossier {
        let (vbg, vfg) = verdict_colors(&dos.verdict, t);
        let vlbl = dos.verdict.label();
        let (vlw, _) = p.measure_text(vlbl, fonts.ui_xs_bold);
        let vw = vlw + s(16);

        let close_sz = s(20);
        let close_r = FRect::new(
            card_r.x + card_r.w - pad - close_sz,
            card_r.y + s(8),
            close_sz,
            close_sz,
        );
        if hover == Some(HitAction::HudToggleExplain) {
            p.fill_round_rect(close_r, 5.0, t.bg_subtle);
        }
        p.draw_icon_win_close(
            close_r.x as f32 + close_r.w as f32 * 0.5,
            close_r.y as f32 + close_r.h as f32 * 0.5,
            t.text_secondary,
        );
        hits.push(HitBox {
            rect: close_r,
            action: HitAction::HudToggleExplain,
        });

        let vr = FRect::new(close_r.x - vw - s(8), card_r.y + s(8), vw, s(20));
        p.fill_round_rect(vr, 999.0, vbg);
        p.draw_text(vlbl, vr, fonts.ui_xs_bold, vfg, TextAlign::Center);

        let ws_txt = dos
            .workspace
            .as_ref()
            .map(|w| w.name.as_str())
            .unwrap_or(dos.role.as_str());
        let line1 = format!("{} (PID {}) · {}", dos.name, dos.key.pid, ws_txt);
        p.draw_text(
            &line1,
            FRect::new(ix, card_r.y + s(8), (vr.x - ix - s(8)).max(80), s(20)),
            fonts.ui_sm_bold,
            t.text_primary,
            TextAlign::Left,
        );

        let open_lbl = tr("打开 AI 顾问", "Open AI Advisor");
        let (olw, _) = p.measure_text(open_lbl, fonts.ui_xs_bold);
        let open_w = olw + s(18);
        let open_r = FRect::new(
            card_r.x + card_r.w - pad - open_w,
            card_r.y + s(34),
            open_w,
            s(24),
        );
        p.fill_round_rect(
            open_r,
            6.0,
            if hover == Some(HitAction::HudOpenFullAi) {
                t.bg_hover
            } else {
                t.bg_subtle
            },
        );
        p.draw_text(
            open_lbl,
            open_r,
            fonts.ui_xs_bold,
            t.text_primary,
            TextAlign::Center,
        );
        hits.push(HitBox {
            rect: open_r,
            action: HitAction::HudOpenFullAi,
        });

        p.draw_text(
            &dos.session_note,
            FRect::new(ix, card_r.y + s(35), (open_r.x - ix - s(10)).max(80), s(22)),
            fonts.ui_xs,
            t.text_secondary,
            TextAlign::Left,
        );
    } else {
        p.draw_text(
            tr(
                "正在本地识别选中进程…",
                "Inspecting selected process locally...",
            ),
            FRect::new(ix, card_r.y, iw, card_r.h),
            fonts.ui_sm,
            t.text_secondary,
            TextAlign::Left,
        );
    }
}

/// In-window Model & Privacy Settings Modal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_settings_modal(
    p: &Painter,
    sm: &mut SettingsModalState,
    fonts: &FontSet,
    t: &Theme,
    mode: ThemeMode,
    dpi: u32,
    w: i32,
    h: i32,
    hover: Option<HitAction>,
    hits: &mut Vec<HitBox>,
) {
    let s = |v: i32| scale_px(v, dpi);
    hits.clear();

    p.fill_rect(FRect::new(0, 0, w, h), t.modal_backdrop);
    hits.push(HitBox {
        rect: FRect::new(0, 0, w, h),
        action: HitAction::SettingsCancel,
    });

    let mw = s(548).min(w - s(36));
    let mh = s(524).min(h - s(28));
    let mx = (w - mw) / 2;
    let my = (h - mh) / 2;
    let mr = FRect::new(mx, my, mw, mh);

    p.fill_round_rect(
        FRect::new(mx - 2, my + 8, mw + 4, mh + 6),
        18.0,
        Color::rgba(0, 0, 0, if mode == ThemeMode::Dark { 120 } else { 40 }),
    );
    p.fill_round_rect(mr, 16.0, t.bg_surface);
    p.stroke_round_rect(mr, 16.0, t.border_strong, 1.0);
    hits.push(HitBox {
        rect: mr,
        action: HitAction::NoopInsideCard,
    });

    let pad = s(22);
    let ix = mx + pad;
    let iw = mw - pad * 2;
    let mut cy = my + pad;

    p.draw_text(
        tr("模型与隐私设置", "Model & Privacy Settings"),
        FRect::new(ix, cy, iw, s(22)),
        fonts.title,
        t.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        tr(
            "OpenAI 兼容协议 · API Key 加密保存于 Windows 凭据管理器",
            "OpenAI-compatible API · Key stored encrypted in Windows Credential Manager",
        ),
        FRect::new(ix, cy + s(23), iw, s(17)),
        fonts.ui_xs,
        t.text_secondary,
        TextAlign::Left,
    );
    cy += s(46);

    // Preset Segmented Control
    let presets: [(&str, &str, u8); 4] = [
        ("DeepSeek", "deepseek", 0),
        ("OpenAI", "openai", 1),
        (tr("Ollama 本地", "Ollama Local"), "ollama", 2),
        (tr("自定义", "Custom"), "custom", 3),
    ];
    let seg_h = s(30);
    let seg_r = FRect::new(ix, cy, iw, seg_h);
    p.fill_round_rect(seg_r, 8.0, t.bg_subtle);
    let sw = (iw - s(6)) / 4;
    for (i, (lbl, id, code)) in presets.iter().enumerate() {
        let sr = FRect::new(
            ix + s(3) + (i as i32) * sw,
            cy + s(3),
            sw - s(2),
            seg_h - s(6),
        );
        let active = sm.draft.preset == *id;
        let hov = hover == Some(HitAction::SettingsPreset(*code));
        if active {
            p.fill_round_rect(sr, 6.0, t.bg_surface);
            p.stroke_round_rect(sr, 6.0, t.border_hairline, 1.0);
        } else if hov {
            p.fill_round_rect(sr, 6.0, t.bg_hover);
        }
        p.draw_text(
            lbl,
            sr,
            if active {
                fonts.ui_xs_bold
            } else {
                fonts.ui_xs
            },
            if active {
                t.text_primary
            } else {
                t.text_secondary
            },
            TextAlign::Center,
        );
        hits.push(HitBox {
            rect: sr,
            action: HitAction::SettingsPreset(*code),
        });
    }
    cy += seg_h + s(12);

    let field_h = s(30);
    let draw_field = |y: &mut i32, lbl: &str, badge: Option<&str>| -> FRect {
        p.draw_text(
            lbl,
            FRect::new(ix, *y, iw - s(120), s(16)),
            fonts.ui_xs_bold,
            t.text_secondary,
            TextAlign::Left,
        );
        if let Some(b) = badge {
            p.draw_text(
                b,
                FRect::new(ix + iw - s(130), *y, s(130), s(16)),
                fonts.ui_xs,
                t.accent_green,
                TextAlign::Right,
            );
        }
        *y += s(18);
        let box_r = FRect::new(ix, *y, iw, field_h);
        p.fill_round_rect(box_r, 8.0, t.bg_subtle);
        p.stroke_round_rect(box_r, 8.0, t.border_hairline, 1.0);
        *y += field_h + s(8);
        FRect::new(box_r.x + s(9), box_r.y + s(6), box_r.w - s(18), s(18))
    };

    sm.url_rect = draw_field(&mut cy, "API Base URL", None);
    let key_badge = if sm.has_saved_key {
        Some(tr("凭据库已保存", "Saved in vault"))
    } else if sm.draft.is_local_endpoint() {
        Some(tr("本地端点可留空", "Optional for local"))
    } else {
        None
    };
    sm.key_rect = draw_field(
        &mut cy,
        tr(
            "API Key（留空保持已存凭据）",
            "API Key (leave blank to keep existing)",
        ),
        key_badge,
    );
    sm.model_rect = draw_field(&mut cy, tr("模型名称 (Model)", "Model"), None);

    cy += s(2);

    // 4 Privacy & Boundary Switches
    let sw_card_h = s(132);
    let sw_card = FRect::new(ix, cy, iw, sw_card_h);
    p.fill_round_rect(sw_card, 10.0, t.bg_window);
    p.stroke_round_rect(sw_card, 10.0, t.border_hairline, 1.0);

    let rows: [(&str, bool, bool, Option<HitAction>); 4] = [
        (
            tr(
                "仅允许只读诊断工具（强制锁定）",
                "Read-only diagnostic tools only (enforced)",
            ),
            true,
            true,
            None,
        ),
        (
            tr(
                "原始命令行仅在本地解析（不外发给远端模型）",
                "Keep raw command lines local (never sent to remote LLM)",
            ),
            !sm.draft.send_raw_cmdline,
            false,
            Some(HitAction::SettingsToggleSendRawCmd),
        ),
        (
            tr(
                "允许本地采集扩展元数据（路径 / 命令行 / 端口）",
                "Allow local extended metadata (path / cmdline / TCP)",
            ),
            sm.draft.allow_extended_metadata,
            false,
            Some(HitAction::SettingsToggleExtendedMeta),
        ),
        (
            tr(
                "仅本地证据模式（禁用模型网络请求）",
                "Local evidence only (disable model network requests)",
            ),
            sm.draft.offline_local_only,
            false,
            Some(HitAction::SettingsToggleOffline),
        ),
    ];
    let row_h = sw_card_h / 4;
    let sw_w = s(36);
    let sw_h = s(20);
    for (i, (lbl, on, locked, act)) in rows.iter().enumerate() {
        let ry = sw_card.y + (i as i32) * row_h;
        if i > 0 {
            p.fill_rect(
                FRect::new(sw_card.x + s(12), ry, sw_card.w - s(24), 1),
                t.border_hairline,
            );
        }
        p.draw_text(
            lbl,
            FRect::new(sw_card.x + s(12), ry, sw_card.w - sw_w - s(32), row_h),
            fonts.ui_xs,
            if *locked {
                t.text_secondary
            } else {
                t.text_primary
            },
            TextAlign::Left,
        );
        let tr_r = FRect::new(
            sw_card.x + sw_card.w - sw_w - s(12),
            ry + (row_h - sw_h) / 2,
            sw_w,
            sw_h,
        );
        p.draw_toggle_switch(
            tr_r,
            *on,
            *locked,
            if *locked {
                t.accent_blue
            } else {
                t.accent_green
            },
            t.border_strong,
        );
        if let Some(a) = act {
            hits.push(HitBox {
                rect: FRect::new(sw_card.x, ry, sw_card.w, row_h),
                action: *a,
            });
        }
    }
    cy += sw_card_h + s(10);

    let probe_txt = if sm.probing {
        tr(
            "正在检测连通性、流式传输与工具调用…",
            "Testing connectivity, streaming, and tool calling...",
        )
        .to_string()
    } else if sm.probe_status.is_empty() {
        tr(
            "点击「预览发送内容」可审计脱敏 JSON，点击「测试连接」验证模型协议。",
            "Use Preview Payload to inspect outbound JSON, or Test Connection to verify the endpoint.",
        )
        .to_string()
    } else {
        sm.probe_status.clone()
    };
    let probe_col =
        if sm.probe_status.starts_with("连接成功") || sm.probe_status.starts_with("Connected") {
            t.accent_green
        } else if sm.probe_status.contains("失败") || sm.probe_status.contains("failed") {
            t.accent_red
        } else {
            t.text_secondary
        };
    p.draw_text(
        &probe_txt,
        FRect::new(ix, cy, iw, s(20)),
        fonts.ui_xs,
        probe_col,
        TextAlign::Left,
    );

    let btn_h = s(32);
    let btn_y = my + mh - pad - btn_h;

    let mut lx = ix;
    for (lbl, act) in [
        (tr("测试连接", "Test Connection"), HitAction::SettingsProbe),
        (
            tr("预览发送内容", "Preview Payload"),
            HitAction::SettingsPreviewPayload,
        ),
    ] {
        let (lw, _) = p.measure_text(lbl, fonts.ui_xs_bold);
        let bw = lw + s(22);
        let r = FRect::new(lx, btn_y, bw, btn_h);
        p.fill_round_rect(
            r,
            8.0,
            if hover == Some(act) {
                t.bg_hover
            } else {
                t.bg_subtle
            },
        );
        p.stroke_round_rect(r, 8.0, t.border_strong, 1.0);
        p.draw_text(lbl, r, fonts.ui_xs_bold, t.text_primary, TextAlign::Center);
        hits.push(HitBox {
            rect: r,
            action: act,
        });
        lx += bw + s(8);
    }

    let mut rx = mx + mw - pad;
    for (lbl, act, primary) in [
        (tr("保存", "Save"), HitAction::SettingsSave, true),
        (tr("取消", "Cancel"), HitAction::SettingsCancel, false),
    ] {
        let (lw, _) = p.measure_text(lbl, fonts.ui_sm_bold);
        let bw = lw + s(28);
        rx -= bw;
        let r = FRect::new(rx, btn_y, bw, btn_h);
        let hov = hover == Some(act);
        let (bg, fg) = if primary {
            (
                if hov {
                    t.accent_blue_hover
                } else {
                    t.accent_blue
                },
                t.text_on_accent,
            )
        } else {
            (if hov { t.bg_hover } else { t.bg_subtle }, t.text_primary)
        };
        p.fill_round_rect(r, 8.0, bg);
        p.draw_text(
            lbl,
            r,
            if primary {
                fonts.ui_sm_bold
            } else {
                fonts.ui_sm
            },
            fg,
            TextAlign::Center,
        );
        hits.push(HitBox {
            rect: r,
            action: act,
        });
        rx -= s(8);
    }
}

/// Outbound Payload Privacy Audit Modal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_payload_preview_modal(
    p: &Painter,
    pm: &mut PayloadPreviewModal,
    fonts: &FontSet,
    t: &Theme,
    mode: ThemeMode,
    dpi: u32,
    w: i32,
    h: i32,
    hover: Option<HitAction>,
    hits: &mut Vec<HitBox>,
) {
    let s = |v: i32| scale_px(v, dpi);
    hits.clear();

    p.fill_rect(FRect::new(0, 0, w, h), t.modal_backdrop);
    hits.push(HitBox {
        rect: FRect::new(0, 0, w, h),
        action: HitAction::PayloadClose,
    });

    let mw = s(620).min(w - s(36));
    let mh = s(486).min(h - s(36));
    let mx = (w - mw) / 2;
    let my = (h - mh) / 2;
    let mr = FRect::new(mx, my, mw, mh);

    p.fill_round_rect(
        FRect::new(mx - 2, my + 8, mw + 4, mh + 6),
        18.0,
        Color::rgba(0, 0, 0, if mode == ThemeMode::Dark { 120 } else { 40 }),
    );
    p.fill_round_rect(mr, 16.0, t.bg_surface);
    p.stroke_round_rect(mr, 16.0, t.border_strong, 1.0);
    hits.push(HitBox {
        rect: mr,
        action: HitAction::NoopInsideCard,
    });

    let pad = s(22);
    let ix = mx + pad;
    let iw = mw - pad * 2;
    let mut cy = my + pad;

    p.draw_text(
        tr("出站发送内容预览", "Outbound Payload Preview"),
        FRect::new(ix, cy, iw, s(22)),
        fonts.title,
        t.text_primary,
        TextAlign::Left,
    );
    cy += s(26);

    let (abg, afg, atxt) = if !pm.send_raw_cmdline {
        (
            t.pill_green_bg,
            t.pill_green_fg,
            tr(
                "默认策略：不含原始命令行、不含本地用户名、不含 API Key。",
                "Default policy: excludes raw command lines, local usernames, and API keys.",
            ),
        )
    } else {
        (
            t.pill_susp_bg,
            t.pill_susp_fg,
            tr(
                "已开启发送脱敏命令行：Token、密码与用户目录已自动替换。",
                "Redacted command line enabled: tokens, passwords, and user paths are scrubbed.",
            ),
        )
    };
    let badge_r = FRect::new(ix, cy, iw, s(26));
    p.fill_round_rect(badge_r, 8.0, abg);
    p.draw_text(
        atxt,
        FRect::new(badge_r.x + s(10), badge_r.y, iw - s(20), badge_r.h),
        fonts.ui_xs_bold,
        afg,
        TextAlign::Left,
    );
    cy += s(34);

    let foot_h = s(44);
    let vp_h = (my + mh - pad - foot_h - cy).max(s(120));
    let vp = FRect::new(ix, cy, iw, vp_h);
    pm.viewport_rect = vp;
    p.fill_round_rect(vp, 10.0, t.bg_window);
    p.stroke_round_rect(vp, 10.0, t.border_hairline, 1.0);

    let text_w = iw - s(24);
    let total_h = p.measure_text_wrapped(&pm.json_text, text_w, fonts.ui_xs) + s(20);
    pm.max_scroll_y = (total_h - vp_h).max(0);
    pm.scroll_y = pm.scroll_y.clamp(0, pm.max_scroll_y);

    p.set_clip(FRect::new(vp.x + 2, vp.y + 2, vp.w - 4, vp.h - 4));
    p.draw_text_wrapped(
        &pm.json_text,
        FRect::new(vp.x + s(10), vp.y + s(10) - pm.scroll_y, text_w, total_h),
        fonts.ui_xs,
        t.text_primary,
    );
    p.reset_clip();

    if pm.max_scroll_y > 0 {
        let sb_w = s(5);
        let th = ((vp_h - s(8)) as f32 * (vp_h as f32 / total_h.max(1) as f32))
            .round()
            .max(s(24) as f32) as i32;
        let tr_len = (vp_h - s(8) - th).max(1);
        let ty = vp.y
            + s(4)
            + ((pm.scroll_y as f32 / pm.max_scroll_y as f32) * tr_len as f32).round() as i32;
        p.fill_round_rect(
            FRect::new(vp.x + vp.w - sb_w - s(4), ty, sb_w, th),
            3.0,
            t.scrollbar_thumb,
        );
    }

    let btn_h = s(32);
    let btn_y = my + mh - pad - btn_h;
    p.draw_text(
        tr(
            "滚轮可上下查看完整 JSON · 仅展示模型实际接收到的上下文",
            "Scroll to inspect full JSON · Shows exact context sent to the model",
        ),
        FRect::new(ix, btn_y, iw - s(110), btn_h),
        fonts.ui_xs,
        t.text_tertiary,
        TextAlign::Left,
    );
    let bw = s(96);
    let br = FRect::new(ix + iw - bw, btn_y, bw, btn_h);
    p.fill_round_rect(
        br,
        8.0,
        if hover == Some(HitAction::PayloadClose) {
            t.accent_blue_hover
        } else {
            t.accent_blue
        },
    );
    p.draw_text(
        tr("关闭 (Esc)", "Close (Esc)"),
        br,
        fonts.ui_sm_bold,
        t.text_on_accent,
        TextAlign::Center,
    );
    hits.push(HitBox {
        rect: br,
        action: HitAction::PayloadClose,
    });
}
