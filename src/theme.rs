use std::ptr::null_mut;

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

use crate::model::to_wide;

/// ARGB color (`0xAARRGGBB`) compatible directly with GDI+ and convertible to Win32 `COLORREF`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    pub const fn hex(rgb: u32) -> Self {
        Self(0xFF00_0000 | (rgb & 0x00FF_FFFF))
    }

    pub const fn with_alpha(self, alpha: u8) -> Self {
        Self(((alpha as u32) << 24) | (self.0 & 0x00FF_FFFF))
    }

    pub const fn argb(self) -> u32 {
        self.0
    }

    /// Win32 GDI `COLORREF` (`0x00BBGGRR`).
    pub const fn colorref(self) -> u32 {
        let r = (self.0 >> 16) & 0xFF;
        let g = (self.0 >> 8) & 0xFF;
        let b = self.0 & 0xFF;
        (b << 16) | (g << 8) | r
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        }
    }
}

/// Restrained monochrome-slate palette with muted semantic accents (zero neon/rainbow saturation).
#[derive(Copy, Clone, Debug)]
pub struct Theme {
    pub mode: ThemeMode,
    pub bg_window: Color,
    pub bg_toolbar: Color,
    pub bg_surface: Color,
    pub bg_subtle: Color,
    pub bg_hover: Color,
    pub bg_row_selected: Color,
    pub bg_row_hover: Color,
    pub bg_row_danger: Color,
    pub bg_row_amber: Color,
    pub bg_row_tombstone: Color,
    pub border_hairline: Color,
    pub border_strong: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub text_on_accent: Color,
    pub accent_blue: Color,
    pub accent_blue_hover: Color,
    pub accent_red: Color,
    pub accent_red_hover: Color,
    pub accent_amber: Color,
    pub accent_green: Color,
    pub accent_indigo: Color,
    pub accent_indigo_hover: Color,
    pub pill_high_bg: Color,
    pub pill_high_fg: Color,
    pub pill_susp_bg: Color,
    pub pill_susp_fg: Color,
    pub pill_exit_bg: Color,
    pub pill_exit_fg: Color,
    pub pill_fresh_bg: Color,
    pub pill_fresh_fg: Color,
    pub pill_green_bg: Color,
    pub pill_green_fg: Color,
    pub pill_ai_bg: Color,
    pub pill_ai_fg: Color,
    pub scrollbar_thumb: Color,
    pub scrollbar_thumb_hover: Color,
    pub modal_backdrop: Color,
}

impl Theme {
    pub const LIGHT: Theme = Theme {
        mode: ThemeMode::Light,
        bg_window: Color::hex(0xF4F5F7),
        bg_toolbar: Color::hex(0xFFFFFF),
        bg_surface: Color::hex(0xFFFFFF),
        bg_subtle: Color::hex(0xECEEF1),
        bg_hover: Color::hex(0xE2E5EA),
        bg_row_selected: Color::hex(0xEAF0F8),
        bg_row_hover: Color::hex(0xF5F6F8),
        bg_row_danger: Color::hex(0xFBF1F0),
        bg_row_amber: Color::hex(0xFAF5EA),
        bg_row_tombstone: Color::hex(0xF1F2F4),
        border_hairline: Color::hex(0xE3E6EB),
        border_strong: Color::hex(0xCCD1D9),
        text_primary: Color::hex(0x16181D),
        text_secondary: Color::hex(0x5A6270),
        text_tertiary: Color::hex(0x88909E),
        text_on_accent: Color::hex(0xFFFFFF),
        accent_blue: Color::hex(0x2B5C9B),
        accent_blue_hover: Color::hex(0x224A7D),
        accent_red: Color::hex(0xC4362C),
        accent_red_hover: Color::hex(0xA82A21),
        accent_amber: Color::hex(0x9F6200),
        accent_green: Color::hex(0x1E7A44),
        // Quiet graphite-slate accent for secondary AI/workspace chrome
        accent_indigo: Color::hex(0x2C3646),
        accent_indigo_hover: Color::hex(0x1E2530),
        pill_high_bg: Color::hex(0xF8E4E2),
        pill_high_fg: Color::hex(0xA3241B),
        pill_susp_bg: Color::hex(0xF5E9CE),
        pill_susp_fg: Color::hex(0x855100),
        pill_exit_bg: Color::hex(0xEAECEF),
        pill_exit_fg: Color::hex(0x636B78),
        pill_fresh_bg: Color::hex(0xE8EFF7),
        pill_fresh_fg: Color::hex(0x2B5C9B),
        pill_green_bg: Color::hex(0xE5F3EB),
        pill_green_fg: Color::hex(0x196739),
        pill_ai_bg: Color::hex(0xECEEF2),
        pill_ai_fg: Color::hex(0x364050),
        scrollbar_thumb: Color::rgba(0x16, 0x18, 0x1D, 0x36),
        scrollbar_thumb_hover: Color::rgba(0x16, 0x18, 0x1D, 0x62),
        modal_backdrop: Color::rgba(0x0E, 0x11, 0x16, 0x52),
    };

    pub const DARK: Theme = Theme {
        mode: ThemeMode::Dark,
        bg_window: Color::hex(0x141518),
        bg_toolbar: Color::hex(0x1B1D21),
        bg_surface: Color::hex(0x212328),
        bg_subtle: Color::hex(0x2B2E35),
        bg_hover: Color::hex(0x343841),
        bg_row_selected: Color::hex(0x1D2B3E),
        bg_row_hover: Color::hex(0x272A31),
        bg_row_danger: Color::hex(0x2D1D1E),
        bg_row_amber: Color::hex(0x2C2417),
        bg_row_tombstone: Color::hex(0x1B1C20),
        border_hairline: Color::hex(0x2E3139),
        border_strong: Color::hex(0x3E424D),
        text_primary: Color::hex(0xECEEF2),
        text_secondary: Color::hex(0x9BA2B0),
        text_tertiary: Color::hex(0x6C7382),
        text_on_accent: Color::hex(0xFFFFFF),
        accent_blue: Color::hex(0x4F84CE),
        accent_blue_hover: Color::hex(0x6496D9),
        accent_red: Color::hex(0xD44A42),
        accent_red_hover: Color::hex(0xE15E56),
        accent_amber: Color::hex(0xD49838),
        accent_green: Color::hex(0x3FA66A),
        // Quiet charcoal-slate accent for secondary AI/workspace chrome
        accent_indigo: Color::hex(0x3B4657),
        accent_indigo_hover: Color::hex(0x4A576B),
        pill_high_bg: Color::hex(0x3A2122),
        pill_high_fg: Color::hex(0xEC8A84),
        pill_susp_bg: Color::hex(0x372D1B),
        pill_susp_fg: Color::hex(0xE2B568),
        pill_exit_bg: Color::hex(0x2A2D34),
        pill_exit_fg: Color::hex(0x9BA2B0),
        pill_fresh_bg: Color::hex(0x1E2D40),
        pill_fresh_fg: Color::hex(0x8BB5EB),
        pill_green_bg: Color::hex(0x1A2E22),
        pill_green_fg: Color::hex(0x70CF97),
        pill_ai_bg: Color::hex(0x2A2E37),
        pill_ai_fg: Color::hex(0xC5CCD8),
        scrollbar_thumb: Color::rgba(0xEC, 0xEE, 0xF2, 0x36),
        scrollbar_thumb_hover: Color::rgba(0xEC, 0xEE, 0xF2, 0x64),
        modal_backdrop: Color::rgba(0x00, 0x00, 0x00, 0x99),
    };

    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::LIGHT,
            ThemeMode::Dark => Self::DARK,
        }
    }
}

/// Read Windows' `AppsUseLightTheme` setting so TaskRescue matches the system theme automatically.
pub fn detect_windows_theme() -> ThemeMode {
    let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = to_wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 && data == 0 {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}
