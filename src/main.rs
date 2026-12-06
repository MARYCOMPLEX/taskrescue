#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;

use taskrescue::i18n::parse_lang_arg;
use taskrescue::theme::ThemeMode;
use taskrescue::ui::{AppConfig, run_app};

fn main() {
    let mut cfg = AppConfig::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tray" | "--hidden" => cfg.start_hidden = true,
            "--show" => cfg.start_hidden = false,
            "--dark" => cfg.initial_theme = Some(ThemeMode::Dark),
            "--light" => cfg.initial_theme = Some(ThemeMode::Light),
            "--hud" | "--spotlight" => cfg.start_hud = true,
            "--ai" => cfg.start_ai_open = true,
            "--ai-settings" => {
                cfg.start_ai_open = true;
                cfg.start_ai_settings = true;
            }
            "--workspace" => cfg.start_workspace_view = true,
            "--lang" => {
                if let Some(val) = args.next() {
                    cfg.lang_override = parse_lang_arg(&val);
                }
            }
            "--stall-sampler-ms" => {
                if let Some(val) = args.next()
                    && let Ok(ms) = val.parse::<u64>()
                {
                    cfg.repeat_stall_ms = ms;
                }
            }
            _ => {}
        }
    }

    if let Err(err) = run_app(cfg) {
        eprintln!("TaskRescue startup error: {err}");
    }
}
