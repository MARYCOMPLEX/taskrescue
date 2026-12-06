use std::sync::atomic::{AtomicU8, Ordering};

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

const LANG_UNSET: u8 = 0;
const LANG_ZH: u8 = 1;
const LANG_EN: u8 = 2;

static CURRENT_LANG: AtomicU8 = AtomicU8::new(LANG_UNSET);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

/// Detect the active Windows user UI language (`LANG_CHINESE` primary ID `0x04` -> Zh, else En).
pub fn detect_system_lang() -> Lang {
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    if primary == 0x04 { Lang::Zh } else { Lang::En }
}

/// Initialize the process-wide language once at startup (optional CLI override; default follows OS).
pub fn init_lang(override_lang: Option<Lang>) -> Lang {
    let chosen = override_lang.unwrap_or_else(detect_system_lang);
    set_lang(chosen);
    chosen
}

pub fn set_lang(lang: Lang) {
    let code = match lang {
        Lang::Zh => LANG_ZH,
        Lang::En => LANG_EN,
    };
    CURRENT_LANG.store(code, Ordering::Release);
}

pub fn lang() -> Lang {
    match CURRENT_LANG.load(Ordering::Acquire) {
        LANG_ZH => Lang::Zh,
        LANG_EN => Lang::En,
        _ => {
            let detected = detect_system_lang();
            set_lang(detected);
            detected
        }
    }
}

#[inline]
pub fn is_zh() -> bool {
    lang() == Lang::Zh
}

#[inline]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_zh() { zh } else { en }
}

pub fn parse_lang_arg(s: &str) -> Option<Lang> {
    match s.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh_cn" | "cn" => Some(Lang::Zh),
        "en" | "en-us" | "en_us" => Some(Lang::En),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_language_overrides() {
        assert_eq!(parse_lang_arg("zh-CN"), Some(Lang::Zh));
        assert_eq!(parse_lang_arg("en"), Some(Lang::En));
        assert_eq!(parse_lang_arg("en-US"), Some(Lang::En));
        assert_eq!(parse_lang_arg("unknown"), None);
    }
}
