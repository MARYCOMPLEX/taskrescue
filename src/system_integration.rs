use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_CREATE_SUB_KEY, KEY_QUERY_VALUE, KEY_READ,
    KEY_SET_VALUE, KEY_WOW64_64KEY, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::i18n::{is_zh, tr};
use crate::model::to_wide;

pub const AUTOSTART_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const AUTOSTART_VALUE_NAME: &str = "TaskRescue";

pub const IFEO_TASKMGR_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";
pub const IFEO_DEBUGGER_VALUE: &str = "Debugger";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TaskMgrToggleOutcome {
    Applied,
    AlreadyInState,
    ElevationRequired,
}

/// Format the `HKCU\...\Run` command line (quoted path + `--tray` silent tray startup).
pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\" --tray", exe_path.display())
}

/// Format the IFEO `Debugger` value (quoted executable path, matching Sysinternals Process Explorer).
pub fn format_ifeo_debugger_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

/// Extract the leading executable path from a Windows command line (quoted or unquoted).
pub fn extract_exe_from_command(cmd: &str) -> String {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].trim().to_string();
        }
        return rest.trim().to_string();
    }
    trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Check whether a registry command string points to TaskRescue.
pub fn command_targets_taskrescue(cmd: &str) -> bool {
    let exe = extract_exe_from_command(cmd);
    if exe.is_empty() {
        return false;
    }
    Path::new(&exe)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("taskrescue.exe"))
        .unwrap_or(false)
}

/// Default stable per-user installation path: `%LOCALAPPDATA%\Programs\TaskRescue\taskrescue.exe`.
pub fn default_install_exe_path() -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
        tr("无法获取 LOCALAPPDATA 环境变量", "LOCALAPPDATA is not set").to_string()
    })?;
    Ok(PathBuf::from(local_app_data)
        .join("Programs")
        .join("TaskRescue")
        .join("taskrescue.exe"))
}

fn resolve_target_exe(exe_override: Option<&Path>) -> Result<PathBuf, String> {
    let path = match exe_override {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe().map_err(|e| {
            if is_zh() {
                format!("无法定位当前可执行文件：{e}")
            } else {
                format!("Failed to resolve current executable path: {e}")
            }
        })?,
    };
    if !path.is_file() {
        return Err(if is_zh() {
            format!("目标可执行文件不存在：{}", path.display())
        } else {
            format!("Target executable does not exist: {}", path.display())
        });
    }
    Ok(path)
}

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str, wow64_64: bool) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey: HKEY = null_mut();
    let access = KEY_READ | if wow64_64 { KEY_WOW64_64KEY } else { 0 };
    let rc = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, access, &mut hkey) };
    if rc != ERROR_SUCCESS || hkey.is_null() {
        return None;
    }

    let mut value_type: u32 = 0;
    let mut byte_len: u32 = 0;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null_mut(),
            &mut value_type,
            null_mut(),
            &mut byte_len,
        )
    };
    if q1 != ERROR_SUCCESS || value_type != REG_SZ || byte_len == 0 || byte_len > 65536 {
        unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut cap = (buf.len() * 2) as u32;
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null_mut(),
            &mut value_type,
            buf.as_mut_ptr().cast(),
            &mut cap,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if q2 != ERROR_SUCCESS {
        return None;
    }

    let units = (cap as usize / 2).min(buf.len());
    let trimmed = buf[..units]
        .iter()
        .take_while(|&&c| c != 0)
        .copied()
        .collect::<Vec<_>>();
    let s = String::from_utf16_lossy(&trimmed).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

/// Returns `true` if TaskRescue is registered for Windows login auto-start (`HKCU\...\Run`).
pub fn is_autostart_enabled() -> bool {
    read_reg_sz(
        HKEY_CURRENT_USER,
        AUTOSTART_REG_SUBKEY,
        AUTOSTART_VALUE_NAME,
        false,
    )
    .is_some_and(|v| command_targets_taskrescue(&v))
}

/// Read the raw registered auto-start command, if present.
pub fn current_autostart_command() -> Option<String> {
    read_reg_sz(
        HKEY_CURRENT_USER,
        AUTOSTART_REG_SUBKEY,
        AUTOSTART_VALUE_NAME,
        false,
    )
}

/// Enable or disable per-user Windows login auto-start (`HKCU\...\Run`, no UAC required).
pub fn set_autostart(enable: bool, exe_override: Option<&Path>) -> Result<(), String> {
    let subkey_w = to_wide(AUTOSTART_REG_SUBKEY);
    let val_w = to_wide(AUTOSTART_VALUE_NAME);

    if enable {
        let exe = resolve_target_exe(exe_override)?;
        let cmd = format_autostart_command(&exe);
        let cmd_w = to_wide(&cmd);

        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut hkey,
                null_mut(),
            )
        };
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegCreateKeyExW failed (code {rc})"));
        }
        let byte_len = (cmd_w.len() * std::mem::size_of::<u16>()) as u32;
        let set_rc = unsafe {
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr().cast(),
                byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if set_rc != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW failed (code {set_rc})"));
        }
        Ok(())
    } else {
        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegOpenKeyExW failed (code {rc})"));
        }
        let del_rc = unsafe { RegDeleteValueW(hkey, val_w.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        if del_rc != ERROR_SUCCESS && del_rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("RegDeleteValueW failed (code {del_rc})"));
        }
        Ok(())
    }
}

/// Returns `true` if Windows IFEO `taskmgr.exe` `Debugger` currently redirects to TaskRescue.
pub fn is_taskmgr_replaced() -> bool {
    read_reg_sz(
        HKEY_LOCAL_MACHINE,
        IFEO_TASKMGR_SUBKEY,
        IFEO_DEBUGGER_VALUE,
        true,
    )
    .is_some_and(|v| command_targets_taskrescue(&v))
}

/// Read the raw IFEO `taskmgr.exe` `Debugger` value, if configured.
pub fn current_taskmgr_debugger() -> Option<String> {
    read_reg_sz(
        HKEY_LOCAL_MACHINE,
        IFEO_TASKMGR_SUBKEY,
        IFEO_DEBUGGER_VALUE,
        true,
    )
}

/// Enable or disable Task Manager replacement via official Windows IFEO (`taskmgr.exe` `Debugger`).
/// Requires Administrator privileges; returns `ElevationRequired` if called without elevation.
pub fn set_taskmgr_replacement_direct(
    enable: bool,
    exe_override: Option<&Path>,
) -> Result<TaskMgrToggleOutcome, String> {
    let subkey_w = to_wide(IFEO_TASKMGR_SUBKEY);
    let val_w = to_wide(IFEO_DEBUGGER_VALUE);

    if enable {
        let exe = resolve_target_exe(exe_override)?;
        let cmd = format_ifeo_debugger_command(&exe);
        let cmd_w = to_wide(&cmd);

        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey_w.as_ptr(),
                0,
                null(),
                0,
                KEY_SET_VALUE | KEY_CREATE_SUB_KEY | KEY_WOW64_64KEY,
                null(),
                &mut hkey,
                null_mut(),
            )
        };
        if rc == ERROR_ACCESS_DENIED {
            return Ok(TaskMgrToggleOutcome::ElevationRequired);
        }
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegCreateKeyExW(HKLM IFEO) failed (code {rc})"));
        }

        let byte_len = (cmd_w.len() * std::mem::size_of::<u16>()) as u32;
        let set_rc = unsafe {
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr().cast(),
                byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if set_rc == ERROR_ACCESS_DENIED {
            return Ok(TaskMgrToggleOutcome::ElevationRequired);
        }
        if set_rc != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW(HKLM IFEO) failed (code {set_rc})"));
        }
        Ok(TaskMgrToggleOutcome::Applied)
    } else {
        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(TaskMgrToggleOutcome::AlreadyInState);
        }
        if rc == ERROR_ACCESS_DENIED {
            return Ok(TaskMgrToggleOutcome::ElevationRequired);
        }
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegOpenKeyExW(HKLM IFEO) failed (code {rc})"));
        }

        let del_rc = unsafe { RegDeleteValueW(hkey, val_w.as_ptr()) };
        let mut subkeys: u32 = 0;
        let mut values: u32 = 0;
        let info_rc = unsafe {
            RegQueryInfoKeyW(
                hkey,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut subkeys,
                null_mut(),
                null_mut(),
                &mut values,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        unsafe { RegCloseKey(hkey) };

        if del_rc == ERROR_ACCESS_DENIED {
            return Ok(TaskMgrToggleOutcome::ElevationRequired);
        }
        if del_rc != ERROR_SUCCESS && del_rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("RegDeleteValueW(HKLM IFEO) failed (code {del_rc})"));
        }

        // Remove the empty `taskmgr.exe` IFEO key so the registry stays completely clean.
        if info_rc == ERROR_SUCCESS && subkeys == 0 && values == 0 {
            let _ = unsafe {
                RegDeleteKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), KEY_WOW64_64KEY, 0)
            };
        }

        if del_rc == ERROR_FILE_NOT_FOUND {
            Ok(TaskMgrToggleOutcome::AlreadyInState)
        } else {
            Ok(TaskMgrToggleOutcome::Applied)
        }
    }
}

/// Launch an elevated one-shot helper (`ShellExecuteW` with `"runas"`) to toggle IFEO Task Manager
/// replacement via Windows' official UAC consent dialog without elevating the main TaskRescue process.
pub fn request_elevated_taskmgr_toggle(owner_hwnd: isize, enable: bool) -> Result<(), String> {
    let exe = resolve_target_exe(None)?;
    let verb = to_wide("runas");
    let file = to_wide(&exe.to_string_lossy());
    let params = to_wide(if enable {
        "--replace-taskmgr"
    } else {
        "--restore-taskmgr"
    });
    let res = unsafe {
        ShellExecuteW(
            owner_hwnd as HWND,
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            null(),
            SW_HIDE,
        )
    };
    if (res as usize) > 32 {
        Ok(())
    } else {
        Err(tr(
            "未获得管理员授权，未修改系统任务管理器接管设置",
            "Administrator elevation was cancelled; Task Manager replacement unchanged",
        )
        .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_recognizes_autostart_and_ifeo_commands() {
        let p = Path::new(r"C:\Users\Alice\AppData\Local\Programs\TaskRescue\taskrescue.exe");
        let run_cmd = format_autostart_command(p);
        assert_eq!(
            run_cmd,
            r#""C:\Users\Alice\AppData\Local\Programs\TaskRescue\taskrescue.exe" --tray"#
        );
        assert!(command_targets_taskrescue(&run_cmd));
        assert_eq!(
            extract_exe_from_command(&run_cmd),
            r"C:\Users\Alice\AppData\Local\Programs\TaskRescue\taskrescue.exe"
        );

        let ifeo_cmd = format_ifeo_debugger_command(p);
        assert_eq!(
            ifeo_cmd,
            r#""C:\Users\Alice\AppData\Local\Programs\TaskRescue\taskrescue.exe""#
        );
        assert!(command_targets_taskrescue(&ifeo_cmd));

        assert!(!command_targets_taskrescue(r#""C:\Tools\procexp.exe""#));
        assert!(!command_targets_taskrescue(""));
    }
}
