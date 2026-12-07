#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use taskrescue::i18n::{init_lang, parse_lang_arg};
use taskrescue::system_integration::{
    TaskMgrToggleOutcome, set_autostart, set_taskmgr_replacement_direct,
};
use taskrescue::theme::ThemeMode;
use taskrescue::ui::{AppConfig, run_app};

enum CliAction {
    InstallAutostart,
    UninstallAutostart,
    ReplaceTaskMgr,
    RestoreTaskMgr,
}

fn main() -> ExitCode {
    let mut cfg = AppConfig::default();
    let mut action: Option<CliAction> = None;
    let mut exe_override: Option<PathBuf> = None;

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
            "--exe" => {
                if let Some(val) = args.next() {
                    exe_override = Some(PathBuf::from(val));
                }
            }
            "--install-autostart" => action = Some(CliAction::InstallAutostart),
            "--uninstall-autostart" => action = Some(CliAction::UninstallAutostart),
            "--replace-taskmgr" => action = Some(CliAction::ReplaceTaskMgr),
            "--restore-taskmgr" => action = Some(CliAction::RestoreTaskMgr),
            // Unknown positional arguments (for example `C:\Windows\system32\taskmgr.exe /4`
            // passed by Windows IFEO Debugger redirection) are safely ignored so TaskRescue
            // opens or wakes its resident instance cleanly.
            _ => {}
        }
    }

    if let Some(act) = action {
        init_lang(cfg.lang_override);
        let res = match act {
            CliAction::InstallAutostart => set_autostart(true, exe_override.as_deref()),
            CliAction::UninstallAutostart => set_autostart(false, None),
            CliAction::ReplaceTaskMgr => {
                match set_taskmgr_replacement_direct(true, exe_override.as_deref()) {
                    Ok(TaskMgrToggleOutcome::Applied | TaskMgrToggleOutcome::AlreadyInState) => {
                        Ok(())
                    }
                    Ok(TaskMgrToggleOutcome::ElevationRequired) => {
                        Err("Administrator privileges are required to modify HKLM IFEO".into())
                    }
                    Err(e) => Err(e),
                }
            }
            CliAction::RestoreTaskMgr => match set_taskmgr_replacement_direct(false, None) {
                Ok(TaskMgrToggleOutcome::Applied | TaskMgrToggleOutcome::AlreadyInState) => Ok(()),
                Ok(TaskMgrToggleOutcome::ElevationRequired) => {
                    Err("Administrator privileges are required to modify HKLM IFEO".into())
                }
                Err(e) => Err(e),
            },
        };
        return match res {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("TaskRescue integration error: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if let Err(err) = run_app(cfg) {
        eprintln!("TaskRescue startup error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
