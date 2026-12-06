use std::env;
use std::fs;
use std::path::PathBuf;
use std::ptr::null_mut;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

use crate::i18n::{is_zh, tr};
use crate::model::to_wide;

const CRED_TARGET_NAME: &str = "TaskRescue/LLM_API_KEY_v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiConfig {
    pub preset: String,
    pub base_url: String,
    pub model: String,
    /// When true, stay strictly in local-evidence mode (also handy for simulating offline or low-RAM safety).
    pub offline_local_only: bool,
    /// Default false: raw command lines and full local paths are parsed locally and NOT sent to remote LLMs.
    pub send_raw_cmdline: bool,
    /// Allow local inspector to query extended metadata (path, PEB cmdline, version info, local TCP table).
    pub allow_extended_metadata: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            preset: "deepseek".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            model: "deepseek-chat".to_string(),
            offline_local_only: false,
            send_raw_cmdline: false,
            allow_extended_metadata: true,
        }
    }
}

impl AiConfig {
    pub fn apply_preset(&mut self, preset: &str) {
        self.preset = preset.to_string();
        match preset {
            "deepseek" => {
                self.base_url = "https://api.deepseek.com/v1".to_string();
                self.model = "deepseek-chat".to_string();
                self.offline_local_only = false;
            }
            "openai" => {
                self.base_url = "https://api.openai.com/v1".to_string();
                self.model = "gpt-4.1-mini".to_string();
                self.offline_local_only = false;
            }
            "ollama" => {
                self.base_url = "http://127.0.0.1:11434/v1".to_string();
                self.model = "qwen2.5:14b".to_string();
                self.offline_local_only = false;
            }
            _ => {}
        }
    }

    pub fn is_local_endpoint(&self) -> bool {
        let lower = self.base_url.to_lowercase();
        lower.contains("://127.0.0.1")
            || lower.contains("://localhost")
            || lower.contains("://[::1]")
    }

    pub fn short_label(&self) -> String {
        if self.offline_local_only {
            return tr("仅本地证据", "Local Only").to_string();
        }
        let kind = if self.is_local_endpoint() {
            tr("本地", "Local")
        } else {
            tr("远端", "Remote")
        };
        if self.model.is_empty() {
            if is_zh() {
                format!("未配置模型 · {kind}")
            } else {
                format!("Unconfigured · {kind}")
            }
        } else {
            format!("{} · {kind}", self.model)
        }
    }
}

fn config_path() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("TaskRescue")
            .join("ai_config.json"),
    )
}

pub fn load_ai_config() -> AiConfig {
    let Some(path) = config_path() else {
        return AiConfig::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return AiConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_ai_config(cfg: &AiConfig) -> Result<(), String> {
    let Some(path) = config_path() else {
        return Err("无法定位 APPDATA 目录".into());
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
    fs::write(path, json).map_err(|e| format!("写入配置失败: {e}"))
}

/// Store LLM API Key encrypted in Windows Credential Manager (never plaintext on disk).
pub fn save_api_key(key: &str) -> Result<(), String> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        delete_api_key();
        return Ok(());
    }
    let mut target_w = to_wide(CRED_TARGET_NAME);
    let mut user_w = to_wide("TaskRescue");
    let mut blob = trimmed.as_bytes().to_vec();

    let cred = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target_w.as_mut_ptr(),
        Comment: null_mut(),
        LastWritten: windows_sys::Win32::Foundation::FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: null_mut(),
        TargetAlias: null_mut(),
        UserName: user_w.as_mut_ptr(),
    };

    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(format!(
            "写入 Windows 凭据管理器失败 (错误码 {})",
            unsafe { windows_sys::Win32::Foundation::GetLastError() }
        ))
    }
}

pub fn load_api_key() -> Option<String> {
    let target_w = to_wide(CRED_TARGET_NAME);
    let mut ptr: *mut CREDENTIALW = null_mut();
    let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
    if ok == 0 || ptr.is_null() {
        return None;
    }
    let result = unsafe {
        let cred = &*ptr;
        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            None
        } else {
            let slice =
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            String::from_utf8(slice.to_vec()).ok()
        }
    };
    unsafe { CredFree(ptr.cast()) };
    result.filter(|s| !s.trim().is_empty())
}

pub fn delete_api_key() {
    let target_w = to_wide(CRED_TARGET_NAME);
    unsafe {
        CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
}

/// Deterministic local privacy scrubber: strips API keys, bearer tokens, passwords,
/// and Windows user profile names before text is ever shown as sanitized or sent out.
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = redact_user_profile_paths(input);
    out = redact_known_token_prefixes(&out);
    out = redact_kv_secrets(&out);
    out
}

fn redact_user_profile_paths(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let lower: Vec<char> = input.to_lowercase().chars().collect();
    let needle_bs: Vec<char> = "\\users\\".chars().collect();
    let needle_fs: Vec<char> = "/users/".chars().collect();

    let mut i = 0;
    while i < chars.len() {
        let matches_bs =
            i + needle_bs.len() <= lower.len() && lower[i..i + needle_bs.len()] == needle_bs[..];
        let matches_fs =
            i + needle_fs.len() <= lower.len() && lower[i..i + needle_fs.len()] == needle_fs[..];
        if matches_bs || matches_fs {
            let sep = if matches_bs { '\\' } else { '/' };
            result.push(sep);
            result.push_str("Users");
            result.push(sep);
            result.push_str("<USER>");
            i += needle_bs.len();
            while i < chars.len()
                && chars[i] != '\\'
                && chars[i] != '/'
                && !chars[i].is_whitespace()
                && chars[i] != '"'
                && chars[i] != '\''
            {
                i += 1;
            }
        } else {
            result.push(chars[i]);
            i += 1;
        }
    }
    result
}

fn redact_known_token_prefixes(input: &str) -> String {
    let prefixes = [
        "sk-proj-",
        "sk-ant-",
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "github_pat_",
        "AIza",
        "xoxb-",
        "xoxp-",
        "hf_",
    ];
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        let mut matched = false;
        for pref in prefixes {
            if rest.starts_with(pref) {
                let mut end = i + pref.len();
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'_'
                        || bytes[end] == b'-'
                        || bytes[end] == b'.')
                {
                    end += 1;
                }
                // Only redact if token looks long enough to be a real secret (avoid short flags).
                if end - i >= pref.len() + 8 {
                    out.push_str("<REDACTED_TOKEN>");
                    i = end;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_kv_secrets(input: &str) -> String {
    let sensitive_keys = [
        "api-key",
        "api_key",
        "apikey",
        "access-token",
        "access_token",
        "auth-token",
        "auth_token",
        "token",
        "password",
        "passwd",
        "secret",
        "authorization",
        "bearer",
    ];
    let mut tokens: Vec<String> = Vec::new();
    let mut hide_next = false;

    for raw_tok in input.split_whitespace() {
        if hide_next {
            tokens.push("<REDACTED>".to_string());
            hide_next = false;
            continue;
        }
        let lower = raw_tok.to_lowercase();
        let trimmed_flag = lower.trim_start_matches('-');

        if trimmed_flag == "bearer" {
            tokens.push(raw_tok.to_string());
            hide_next = true;
            continue;
        }

        if let Some(eq_idx) = raw_tok.find('=') {
            let key_part = raw_tok[..eq_idx].to_lowercase();
            let clean_key = key_part.trim_start_matches('-');
            if sensitive_keys.iter().any(|k| clean_key.ends_with(k)) {
                tokens.push(format!("{}=<REDACTED>", &raw_tok[..eq_idx]));
                continue;
            }
        }

        if sensitive_keys.contains(&trimmed_flag) {
            tokens.push(raw_tok.to_string());
            hide_next = true;
            continue;
        }

        tokens.push(raw_tok.to_string());
    }

    tokens.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_passwords_and_user_paths() {
        let raw = r#"node.exe C:\Users\Alice\dev\app.js --api-key=sk-1234567890abcdef1234 --token mysecret999 Bearer abcdef1234567890 --password=hunter2"#;
        let clean = redact_sensitive_text(raw);
        assert!(!clean.contains("Alice"), "username leaked: {clean}");
        assert!(
            !clean.contains("1234567890abcdef"),
            "api key leaked: {clean}"
        );
        assert!(!clean.contains("mysecret999"), "token leaked: {clean}");
        assert!(!clean.contains("hunter2"), "password leaked: {clean}");
        assert!(clean.contains(r"C:\Users\<USER>\dev\app.js"));
    }
}
