use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, HBRUSH, HDC, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow, ScreenToClient, SetBkColor,
    SetTextColor, UpdateWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::{
    EM_SETCUEBANNER, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, MARGINS,
    WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    UnregisterHotKey, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_MENU,
    VK_NEXT, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, EN_CHANGE,
    ES_AUTOHSCROLL, ES_PASSWORD, FindWindowW, GetClientRect, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HICON, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
    HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IDC_HAND, IDI_APPLICATION, IMAGE_ICON, IsIconic, IsWindowVisible,
    IsZoomed, KillTimer, LR_DEFAULTCOLOR, LR_SHARED, LoadCursorW, LoadIconW, LoadImageW,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, MoveWindow, NCCALCSIZE_PARAMS,
    PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXFRAME, SM_CXICON, SM_CXPADDEDBORDER,
    SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SW_HIDE, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowPos,
    SetWindowTextW, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED,
    WM_ENDSESSION, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETFONT, WM_SETICON, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_TABSTOP,
    WS_THICKFRAME, WS_VISIBLE,
};

use crate::agent::{AgentEvent, AgentHandle, build_outbound_preview};
use crate::ai_ui::{
    AiUiState, HitAction, HitBox, PayloadPreviewModal, SettingsModalState, compute_ai_input_rect,
    compute_drawer_width, compute_settings_field_rects, paint_ai_drawer, paint_hud_explain_card,
    paint_payload_preview_modal, paint_settings_modal,
};
use crate::canvas::{BackBuffer, FRect, FontSet, GdiPlusGuard, Painter, TextAlign};
use crate::history::ProcessHistory;
use crate::i18n::{Lang, init_lang, is_zh, tr};
use crate::inspect::{InspectResult, InspectorHandle};
use crate::model::{
    ProcessKey, SortColumn, SortDir, collect_process_tree, format_age, format_bytes, format_cpu,
    format_filetime_local, format_rate, to_wide,
};
use crate::ops::{OpCommand, OpEvent, OpsHandle};
use crate::privacy::{load_ai_config, load_api_key, save_ai_config, save_api_key};
use crate::sampler::SamplerHandle;
use crate::system_integration::{
    TaskMgrToggleOutcome, is_autostart_enabled, is_taskmgr_replaced,
    request_elevated_taskmgr_toggle, set_autostart, set_taskmgr_replacement_direct,
};
use crate::theme::{Color, Theme, ThemeMode, detect_windows_theme};
use crate::tools::ToolContext;
use crate::view_model::{DisplayRow, SelectedTarget, ViewModel};

const WINDOW_CLASS: &str = "TaskRescueMainWindowClass";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\TaskRescue_SingleInstance_Mutex_v1";

const WM_APP_SNAPSHOT_READY: u32 = WM_APP + 1;
const WM_APP_OP_EVENT: u32 = WM_APP + 2;
const WM_APP_TRAY_ICON: u32 = WM_APP + 3;
const WM_APP_SHOW_WINDOW: u32 = WM_APP + 4;
const WM_APP_TOGGLE_THEME: u32 = WM_APP + 5;
const WM_APP_TOGGLE_HUD: u32 = WM_APP + 6;
const WM_APP_OPEN_KILL_MODAL: u32 = WM_APP + 7;
const WM_APP_INSPECT_READY: u32 = WM_APP + 8;
const WM_APP_AGENT_EVENT: u32 = WM_APP + 9;
const WM_APP_TOGGLE_AI_DRAWER: u32 = WM_APP + 10;
const WM_APP_OPEN_AI_SETTINGS: u32 = WM_APP + 11;
const WM_APP_OPEN_PAYLOAD_PREVIEW: u32 = WM_APP + 12;
const WM_APP_HUD_EXPLAIN: u32 = WM_APP + 13;
const WM_APP_AI_QUICK_EXPLAIN: u32 = WM_APP + 14;
const WM_APP_TOGGLE_WORKSPACE: u32 = WM_APP + 15;

const HOTKEY_ID: i32 = 1;
const TRAY_ICON_ID: u32 = 1;
const IDI_APP_ICON: *const u16 = std::ptr::without_provenance(1);
const TIMER_STATUS_TICK_ID: usize = 1;
const STATUS_TICK_MS: u32 = 250;

const IDC_SEARCH_EDIT: isize = 101;
const IDC_AI_INPUT_EDIT: isize = 102;
const IDC_SET_URL_EDIT: isize = 103;
const IDC_SET_KEY_EDIT: isize = 104;
const IDC_SET_MODEL_EDIT: isize = 105;

// Tray & context menu IDs
const IDM_TRAY_OPEN: usize = 2001;
const IDM_TRAY_HUD: usize = 2002;
const IDM_TRAY_THEME: usize = 2003;
const IDM_TRAY_STALL_5S: usize = 2004;
const IDM_TRAY_EXIT: usize = 2005;
const IDM_TRAY_AI_DRAWER: usize = 2006;
const IDM_TRAY_AI_SETTINGS: usize = 2007;
const IDM_TRAY_AUTOSTART: usize = 2008;
const IDM_TRAY_REPLACE_TASKMGR: usize = 2009;

const IDM_CTX_KILL: usize = 2101;
const IDM_CTX_KILL_TREE: usize = 2102;
const IDM_CTX_SUSPEND_TOGGLE: usize = 2103;
const IDM_CTX_FREEZE_TOGGLE: usize = 2104;
const IDM_CTX_AI_EXPLAIN: usize = 2105;

const FULL_WIDTH_96: i32 = 1040;
const FULL_AI_WIDTH_96: i32 = 1440;
const FULL_HEIGHT_96: i32 = 686;
const HUD_WIDTH_96: i32 = 680;
const HUD_HEIGHT_96: i32 = 424;

#[derive(Clone, Debug, Default)]
pub struct AppConfig {
    pub start_hidden: bool,
    pub start_hud: bool,
    pub initial_theme: Option<ThemeMode>,
    pub lang_override: Option<Lang>,
    pub repeat_stall_ms: u64,
    pub start_ai_open: bool,
    pub start_ai_settings: bool,
    pub start_workspace_view: bool,
}

#[derive(Copy, Clone)]
struct UiHandles {
    hwnd: HWND,
    search_hwnd: HWND,
    ai_input_hwnd: HWND,
    set_url_hwnd: HWND,
    set_key_hwnd: HWND,
    set_model_hwnd: HWND,
}

#[derive(Clone, Debug)]
struct ConfirmModal {
    target: SelectedTarget,
    tree_targets: Vec<(ProcessKey, String)>,
    default_tree: bool,
}

struct ScrollbarGeom {
    track: FRect,
    thumb: FRect,
    max_scroll: usize,
}

struct AppData {
    dpi: u32,
    theme_mode: ThemeMode,
    hud_mode: bool,
    fonts: FontSet,
    backbuffer: BackBuffer,
    edit_brush_subtle: HBRUSH,
    edit_brush_toolbar: HBRUSH,
    edit_brush_subtle_color: Color,
    edit_brush_toolbar_color: Color,
    tray_added: bool,
    hotkey_registered: bool,
    hotkey_label: String,
    vm: ViewModel,
    history: Arc<Mutex<ProcessHistory>>,
    sampler: SamplerHandle,
    ops: OpsHandle,
    inspector: InspectorHandle,
    agent: AgentHandle,
    ai: AiUiState,
    last_workspace_scan: Option<Instant>,
    status_message: String,
    last_summon_ms: Option<f64>,
    cpu_history: VecDeque<f32>,
    scroll_row: usize,
    visible_rows_cap: usize,
    titlebar_height: i32,
    search_edit_rect: FRect,
    list_area_rect: FRect,
    scrollbar: Option<ScrollbarGeom>,
    dragging_scrollbar: bool,
    drag_offset_y: i32,
    hits: Vec<HitBox>,
    hover_action: Option<HitAction>,
    tracking_mouse: bool,
    confirm_modal: Option<ConfirmModal>,
    user_touched_selection: bool,
    search_focused: bool,
}

thread_local! {
    static UI_HANDLES: Cell<Option<UiHandles>> = const { Cell::new(None) };
    static EXITING: Cell<bool> = const { Cell::new(false) };
    static APP_DATA: RefCell<Option<AppData>> = const { RefCell::new(None) };
}

fn ui() -> Option<UiHandles> {
    UI_HANDLES.with(|c| c.get())
}

fn with_data<R>(f: impl FnOnce(&mut AppData) -> R) -> Option<R> {
    APP_DATA.with(|cell| cell.borrow_mut().as_mut().map(f))
}

fn with_data_ref<R>(f: impl FnOnce(&AppData) -> R) -> Option<R> {
    APP_DATA.with(|cell| cell.borrow().as_ref().map(f))
}

pub fn run_app(cfg: AppConfig) -> Result<(), String> {
    init_lang(cfg.lang_override);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single-instance guard: wake the resident tray instance cleanly (including across
    // IFEO Task Manager launches or integrity boundaries) instead of spawning duplicates.
    let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
    let mutex_handle: HANDLE = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if !mutex_handle.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !cfg.start_hidden {
            let cls = to_wide(WINDOW_CLASS);
            for _ in 0..10 {
                let existing = unsafe { FindWindowW(cls.as_ptr(), null()) };
                if !existing.is_null() {
                    let mut existing_pid: u32 = 0;
                    unsafe {
                        GetWindowThreadProcessId(existing, &mut existing_pid);
                        if existing_pid != 0 {
                            AllowSetForegroundWindow(existing_pid);
                        }
                        PostMessageW(existing, WM_APP_SHOW_WINDOW, 0, 0);
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
        unsafe { CloseHandle(mutex_handle) };
        return Ok(());
    }

    let _gdip = GdiPlusGuard::init().ok_or_else(|| "GdiplusStartup 失败".to_string())?;

    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }

    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(null()) };
    let icon_big = load_app_icon(hinstance, true);
    let icon_small = load_app_icon(hinstance, false);
    let class_name = to_wide(WINDOW_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon_big,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: icon_small,
    };

    if unsafe { RegisterClassExW(&wc) } == 0 {
        if !mutex_handle.is_null() {
            unsafe { CloseHandle(mutex_handle) };
        }
        return Err(format!("RegisterClassExW 失败 (错误码 {})", unsafe {
            GetLastError()
        }));
    }

    let history = Arc::new(Mutex::new(ProcessHistory::new()));
    let sampler = SamplerHandle::start(WM_APP_SNAPSHOT_READY, cfg.repeat_stall_ms);
    let ops = OpsHandle::start(WM_APP_OP_EVENT);
    let inspector = InspectorHandle::start(WM_APP_INSPECT_READY);
    let agent = AgentHandle::start(WM_APP_AGENT_EVENT, Arc::clone(&history));
    let ai_config = load_ai_config();

    let start_ai_open = !cfg.start_hud && cfg.start_ai_open;
    let init_w = if cfg.start_hud {
        HUD_WIDTH_96
    } else if start_ai_open {
        FULL_AI_WIDTH_96
    } else {
        FULL_WIDTH_96
    };
    let init_h = if cfg.start_hud {
        HUD_HEIGHT_96
    } else {
        FULL_HEIGHT_96
    };
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let clamped_init_w = init_w.min((screen_w - 40).max(760));
    let x = ((screen_w - clamped_init_w) / 2).max(20);
    let y = ((screen_h - init_h) / 2).max(20);

    let title = to_wide(tr(
        "TaskRescue — 急救任务管理器",
        "TaskRescue — Emergency Task Manager",
    ));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN,
            x,
            y,
            clamped_init_w,
            init_h,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        if !mutex_handle.is_null() {
            unsafe { CloseHandle(mutex_handle) };
        }
        return Err(format!("CreateWindowExW 失败 (错误码 {})", unsafe {
            GetLastError()
        }));
    }

    unsafe {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon_big as LPARAM);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon_small as LPARAM);
        // Allow single-instance wakeup across integrity boundaries (for example IFEO launch).
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_APP_SHOW_WINDOW, MSGFLT_ALLOW, null_mut());
    }

    // Native Windows 11 rounded corners + soft DWM drop shadow on our borderless window.
    unsafe {
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&pref as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }

    let dpi = unsafe {
        let d = GetDpiForWindow(hwnd);
        if d == 0 { 96 } else { d }
    };
    let scaled_w = scale(init_w, dpi).min((screen_w - 32).max(720));
    let scaled_h = scale(init_h, dpi).min((screen_h - 48).max(520));
    let sx = ((screen_w - scaled_w) / 2).max(16);
    let sy = ((screen_h - scaled_h) / 2).max(16);
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            sx,
            sy,
            scaled_w,
            scaled_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    let fonts = FontSet::new(dpi);
    let theme_mode = cfg.initial_theme.unwrap_or_else(detect_windows_theme);
    let theme = Theme::for_mode(theme_mode);

    // Seamless borderless native EDITs (native CJK IME support across search, AI chat, and settings!).
    let edit_cls = to_wide("EDIT");
    let empty_w = to_wide("");
    let mk_edit =
        |id: isize, extra_style: u32, font: windows_sys::Win32::Graphics::Gdi::HFONT| -> HWND {
            let h = unsafe {
                CreateWindowExW(
                    0,
                    edit_cls.as_ptr(),
                    empty_w.as_ptr(),
                    WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32 | extra_style,
                    0,
                    0,
                    160,
                    18,
                    hwnd,
                    id as _,
                    hinstance,
                    null(),
                )
            };
            unsafe {
                SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            }
            h
        };
    let search_hwnd = mk_edit(
        IDC_SEARCH_EDIT,
        WS_VISIBLE,
        if cfg.start_hud {
            fonts.ui_lg
        } else {
            fonts.ui_reg
        },
    );
    let ai_input_hwnd = mk_edit(IDC_AI_INPUT_EDIT, 0, fonts.ui_sm);
    let set_url_hwnd = mk_edit(IDC_SET_URL_EDIT, 0, fonts.mono_xs);
    let set_key_hwnd = mk_edit(IDC_SET_KEY_EDIT, ES_PASSWORD as u32, fonts.mono_xs);
    let set_model_hwnd = mk_edit(IDC_SET_MODEL_EDIT, 0, fonts.mono_xs);
    set_search_cue_banner(search_hwnd, cfg.start_hud);

    let (hotkey_registered, hotkey_label) = unsafe {
        if RegisterHotKey(
            hwnd,
            HOTKEY_ID,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            b'K' as u32,
        ) != 0
        {
            (true, "Ctrl+Shift+K".to_string())
        } else if RegisterHotKey(
            hwnd,
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            b'K' as u32,
        ) != 0
        {
            (true, "Ctrl+Alt+K".to_string())
        } else {
            (false, "托盘唤起".to_string())
        }
    };

    let tray_added = add_tray_icon(hwnd, icon_small, &hotkey_label);
    sampler.attach_hwnd(hwnd);
    ops.attach_hwnd(hwnd);
    inspector.attach_hwnd(hwnd);
    agent.attach_hwnd(hwnd);

    let edit_brush_subtle = unsafe { CreateSolidBrush(theme.bg_subtle.colorref()) };
    let edit_brush_toolbar = unsafe { CreateSolidBrush(theme.bg_toolbar.colorref()) };

    let initial_status = if cfg.repeat_stall_ms > 0 {
        if is_zh() {
            format!(
                "采样停顿注入 {} ms 模式 · 验证 UI 不阻塞",
                cfg.repeat_stall_ms
            )
        } else {
            format!(
                "Sampler stall injection {} ms · verifying UI responsiveness",
                cfg.repeat_stall_ms
            )
        }
    } else if is_zh() {
        format!("普通权限核验模式 · 热键 {hotkey_label} · 按 A 打开 AI 顾问")
    } else {
        format!("Standard privilege mode · Hotkey {hotkey_label} · Press A for AI Advisor")
    };

    UI_HANDLES.with(|c| {
        c.set(Some(UiHandles {
            hwnd,
            search_hwnd,
            ai_input_hwnd,
            set_url_hwnd,
            set_key_hwnd,
            set_model_hwnd,
        }));
    });
    EXITING.with(|c| c.set(false));

    let mut vm = ViewModel::new();
    if cfg.start_workspace_view {
        vm.set_workspace_mode(true);
    }

    APP_DATA.with(|cell| {
        *cell.borrow_mut() = Some(AppData {
            dpi,
            theme_mode,
            hud_mode: cfg.start_hud,
            fonts,
            backbuffer: BackBuffer::new(),
            edit_brush_subtle,
            edit_brush_toolbar,
            edit_brush_subtle_color: theme.bg_subtle,
            edit_brush_toolbar_color: theme.bg_toolbar,
            tray_added,
            hotkey_registered,
            hotkey_label,
            vm,
            history,
            sampler,
            ops,
            inspector,
            agent,
            ai: AiUiState::new(ai_config, start_ai_open),
            last_workspace_scan: None,
            status_message: initial_status,
            last_summon_ms: None,
            cpu_history: VecDeque::with_capacity(32),
            scroll_row: 0,
            visible_rows_cap: 10,
            titlebar_height: scale(54, dpi),
            search_edit_rect: FRect::new(0, 0, 200, 20),
            list_area_rect: FRect::new(0, 0, 100, 100),
            scrollbar: None,
            dragging_scrollbar: false,
            drag_offset_y: 0,
            hits: Vec::with_capacity(96),
            hover_action: None,
            tracking_mouse: false,
            confirm_modal: None,
            user_touched_selection: false,
            search_focused: false,
        });
    });

    // Pull initial snapshot if already warm.
    with_data(|d| {
        if let Some(snap) = d.sampler.take_latest_for_ui() {
            record_cpu_sample(d, snap.total_cpu_percent);
            if let Ok(mut h) = d.history.lock() {
                h.record(&snap, d.vm.selected_key());
            }
            d.vm.on_snapshot(snap);
            d.vm.ensure_default_selection();
        }
    });
    if start_ai_open {
        maybe_request_local_inspect(true);
    }
    if cfg.start_workspace_view {
        request_workspace_scan(true);
    }
    if cfg.start_ai_settings {
        open_settings_modal();
    }
    position_child_edits();

    if !cfg.start_hidden {
        show_and_focus_window(None);
    }

    let mut msg: MSG = unsafe { zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        if handle_app_shortcut(&msg) {
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    cleanup_all_resources();
    UI_HANDLES.with(|c| c.set(None));
    if !mutex_handle.is_null() {
        unsafe { CloseHandle(mutex_handle) };
    }
    Ok(())
}

fn scale(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

fn set_search_cue_banner(search_hwnd: HWND, hud_mode: bool) {
    let cue = to_wide(if hud_mode {
        tr(
            "搜索进程名或 PID，回车/Del 结束…",
            "Filter by name or PID, Enter/Del to stop...",
        )
    } else {
        tr(
            "过滤进程名 / 工作区 / PID…",
            "Filter process, workspace, or PID...",
        )
    });
    unsafe {
        SendMessageW(search_hwnd, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
    }
}

fn load_app_icon(hinstance: HINSTANCE, large: bool) -> HICON {
    let (cx, cy) = unsafe {
        if large {
            (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))
        } else {
            (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON))
        }
    };
    let h = unsafe {
        LoadImageW(
            hinstance,
            IDI_APP_ICON,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
    };
    if !h.is_null() {
        h as HICON
    } else {
        unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }
    }
}

fn add_tray_icon(hwnd: HWND, icon: HICON, hotkey_label: &str) -> bool {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY_ICON;
    nid.hIcon = icon;

    let tip = format!(
        "{} ({hotkey_label})",
        tr("TaskRescue 急救任务管理器", "TaskRescue Task Manager")
    );
    let tip_w: Vec<u16> = tip.encode_utf16().collect();
    let max_copy = tip_w.len().min(nid.szTip.len() - 1);
    nid.szTip[..max_copy].copy_from_slice(&tip_w[..max_copy]);
    nid.szTip[max_copy] = 0;

    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 }
}

fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

fn record_cpu_sample(d: &mut AppData, cpu: Option<f32>) {
    if let Some(v) = cpu {
        if d.cpu_history.len() >= 28 {
            d.cpu_history.pop_front();
        }
        d.cpu_history.push_back(v);
    }
}

fn request_repaint() {
    if let Some(u) = ui() {
        unsafe {
            InvalidateRect(u.hwnd, null(), 0);
        }
    }
}

fn read_edit_text(edit_hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(edit_hwnd) };
    let mut buf = vec![0u16; (len.max(0) as usize) + 1];
    let copied = unsafe { GetWindowTextW(edit_hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

fn set_edit_text(edit_hwnd: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        SetWindowTextW(edit_hwnd, w.as_ptr());
    }
}

fn compute_search_rect(main_w: i32, dpi: u32, hud_mode: bool) -> FRect {
    let s = |v: i32| scale(v, dpi);
    if hud_mode {
        let left = s(18 + 28 + 12);
        let right = (main_w - s(248)).max(left + s(120));
        FRect::new(left, s(18), right - left, s(22))
    } else {
        let pill_x = s(18);
        let pill_y = s(54) + 1 + s(10);
        let pill_w = s(248).min((main_w - s(630)).max(s(140)));
        let inner_x = pill_x + s(32);
        let inner_w = (pill_w - s(32 + 48)).max(s(50));
        FRect::new(inner_x, pill_y + s(8), inner_w, s(19))
    }
}

fn position_child_edits() {
    let Some(u) = ui() else { return };
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(u.hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(240);
    let h = (rc.bottom - rc.top).max(200);

    let info = with_data(|d| {
        let theme = Theme::for_mode(d.theme_mode);
        if theme.bg_subtle != d.edit_brush_subtle_color {
            if !d.edit_brush_subtle.is_null() {
                unsafe { DeleteObject(d.edit_brush_subtle as HGDIOBJ) };
            }
            d.edit_brush_subtle = unsafe { CreateSolidBrush(theme.bg_subtle.colorref()) };
            d.edit_brush_subtle_color = theme.bg_subtle;
        }
        if theme.bg_toolbar != d.edit_brush_toolbar_color {
            if !d.edit_brush_toolbar.is_null() {
                unsafe { DeleteObject(d.edit_brush_toolbar as HGDIOBJ) };
            }
            d.edit_brush_toolbar = unsafe { CreateSolidBrush(theme.bg_toolbar.colorref()) };
            d.edit_brush_toolbar_color = theme.bg_toolbar;
        }

        let drawer_w = if !d.hud_mode && d.ai.drawer_open {
            compute_drawer_width(w, d.dpi)
        } else {
            0
        };
        let main_w = if drawer_w > 0 { w - drawer_w - 1 } else { w };

        let search_r = compute_search_rect(main_w, d.dpi, d.hud_mode);
        d.search_edit_rect = search_r;

        let any_modal = d.confirm_modal.is_some() || d.ai.has_any_modal();
        let show_search = !any_modal && (d.search_focused || !d.vm.filter_text().is_empty());
        let search_font = if d.hud_mode {
            d.fonts.ui_lg
        } else {
            d.fonts.ui_reg
        };

        let ai_r = compute_ai_input_rect(w, h, d.dpi);
        d.ai.input_rect = ai_r;
        let show_ai_input = !d.hud_mode
            && d.ai.drawer_open
            && !any_modal
            && (d.ai.input_focused || d.ai.input_has_text);

        let show_settings = d.confirm_modal.is_none()
            && d.ai.payload_modal.is_none()
            && d.ai.settings_modal.is_some();
        let (r_url, r_key, r_model) = compute_settings_field_rects(w, h, d.dpi);
        if let Some(ref mut sm) = d.ai.settings_modal {
            sm.url_rect = r_url;
            sm.key_rect = r_key;
            sm.model_rect = r_model;
        }

        (
            search_r,
            show_search,
            search_font,
            d.hud_mode,
            ai_r,
            show_ai_input,
            d.fonts.ui_sm,
            show_settings,
            r_url,
            r_key,
            r_model,
            d.fonts.mono_xs,
        )
    });

    if let Some((
        sr,
        show_search,
        s_font,
        hud_mode,
        ar,
        show_ai,
        ai_font,
        show_set,
        r_url,
        r_key,
        r_model,
        m_font,
    )) = info
    {
        unsafe {
            SendMessageW(u.search_hwnd, WM_SETFONT, s_font as WPARAM, 0);
            MoveWindow(u.search_hwnd, sr.x, sr.y, sr.w, sr.h, 1);
            ShowWindow(u.search_hwnd, if show_search { SW_SHOW } else { SW_HIDE });
            InvalidateRect(u.search_hwnd, null(), 1);

            SendMessageW(u.ai_input_hwnd, WM_SETFONT, ai_font as WPARAM, 0);
            MoveWindow(u.ai_input_hwnd, ar.x, ar.y, ar.w, ar.h, 1);
            ShowWindow(u.ai_input_hwnd, if show_ai { SW_SHOW } else { SW_HIDE });
            InvalidateRect(u.ai_input_hwnd, null(), 1);

            for (eh, er) in [
                (u.set_url_hwnd, r_url),
                (u.set_key_hwnd, r_key),
                (u.set_model_hwnd, r_model),
            ] {
                SendMessageW(eh, WM_SETFONT, m_font as WPARAM, 0);
                MoveWindow(eh, er.x, er.y, er.w, er.h, 1);
                ShowWindow(eh, if show_set { SW_SHOW } else { SW_HIDE });
                InvalidateRect(eh, null(), 1);
            }
        }
        set_search_cue_banner(u.search_hwnd, hud_mode);
    }
}

fn focus_search_edit(select_all: bool) {
    let Some(u) = ui() else { return };
    with_data(|d| {
        d.search_focused = true;
        d.ai.input_focused = false;
    });
    position_child_edits();
    unsafe {
        SetFocus(u.search_hwnd);
        if select_all {
            SendMessageW(u.search_hwnd, 0x00B1, 0, -1); // EM_SETSEL
        }
    }
    request_repaint();
}

fn focus_ai_input_edit() {
    let Some(u) = ui() else { return };
    with_data(|d| {
        d.ai.input_focused = true;
        d.search_focused = false;
    });
    position_child_edits();
    unsafe {
        SetFocus(u.ai_input_hwnd);
    }
    request_repaint();
}

fn unfocus_edits() {
    let Some(u) = ui() else { return };
    with_data(|d| {
        d.search_focused = false;
        d.ai.input_focused = false;
    });
    unsafe { SetFocus(u.hwnd) };
    position_child_edits();
    request_repaint();
}

fn maybe_request_local_inspect(force: bool) {
    with_data(|d| {
        let needed = d.ai.drawer_open || (d.hud_mode && d.ai.hud_explain_open);
        if !needed {
            return;
        }
        let Some(key) = d.vm.selected_key() else {
            return;
        };
        if !force && d.ai.last_inspected_key == Some(key) && d.ai.selected_dossier.is_some() {
            return;
        }
        let Some(snap) = d.vm.snapshot().cloned() else {
            return;
        };
        let Some(m) = snap.get(key) else {
            return;
        };
        d.ai.last_inspected_key = Some(key);
        let trend = d
            .history
            .lock()
            .unwrap()
            .trend_for(key, m.private_commit_bytes, m.cpu_percent);
        d.inspector
            .request_single(snap, key, trend, d.ai.ai_config.allow_extended_metadata);
    });
}

fn request_workspace_scan(force: bool) {
    with_data(|d| {
        if !d.vm.is_workspace_mode() {
            return;
        }
        if !force
            && let Some(last) = d.last_workspace_scan
            && last.elapsed() < Duration::from_secs(4)
        {
            return;
        }
        if let Some(snap) = d.vm.snapshot().cloned() {
            d.last_workspace_scan = Some(Instant::now());
            d.inspector
                .request_workspace_map(snap, d.ai.ai_config.allow_extended_metadata);
        }
    });
}

fn toggle_workspace_view_action() {
    with_data(|d| {
        let next = !d.vm.is_workspace_mode();
        d.vm.set_workspace_mode(next);
        d.scroll_row = 0;
        ensure_selected_visible(d);
        d.status_message = if next {
            tr(
                "已切换至工作区分组视图",
                "Switched to Workspace grouping view",
            )
            .to_string()
        } else {
            tr("已恢复实时排序视图", "Restored live sorted view").to_string()
        };
    });
    request_workspace_scan(true);
    request_repaint();
}

fn toggle_ai_drawer_action() {
    let Some(u) = ui() else { return };
    let resize_info = with_data(|d| {
        if d.hud_mode {
            d.hud_mode = false;
            d.ai.drawer_open = true;
            d.ai.hud_explain_open = false;
        } else {
            d.ai.drawer_open = !d.ai.drawer_open;
        }
        if !d.ai.drawer_open {
            d.ai.input_focused = false;
        }
        let target_w96 = if d.ai.drawer_open {
            FULL_AI_WIDTH_96
        } else {
            FULL_WIDTH_96
        };
        d.status_message = if d.ai.drawer_open {
            tr(
                "已展开 AI 顾问（左侧进程操作始终保持可用）",
                "AI Advisor opened (process controls remain active on the left)",
            )
            .to_string()
        } else {
            tr(
                "已收起 AI 顾问（按 A 可再次展开）",
                "AI Advisor collapsed (press A to reopen)",
            )
            .to_string()
        };
        (
            scale(target_w96, d.dpi),
            scale(FULL_HEIGHT_96, d.dpi),
            d.ai.drawer_open,
        )
    });

    if let Some((tw, th, is_open)) = resize_info {
        let is_zoomed = unsafe { IsZoomed(u.hwnd) != 0 };
        if !is_zoomed {
            let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
            let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
            let mut wr: RECT = unsafe { zeroed() };
            unsafe { GetWindowRect(u.hwnd, &mut wr) };
            let cur_h = (wr.bottom - wr.top).max(th);
            let final_w = tw.min((screen_w - 32).max(760));
            let final_h = cur_h.min((screen_h - 48).max(520));
            let mut nx = wr.left;
            if nx + final_w > screen_w - 12 {
                nx = (screen_w - final_w - 16).max(12);
            }
            let ny = wr.top.clamp(12, (screen_h - final_h - 12).max(12));
            unsafe {
                SetWindowPos(u.hwnd, null_mut(), nx, ny, final_w, final_h, SWP_NOZORDER);
            }
        }
        if is_open {
            maybe_request_local_inspect(true);
        }
        position_child_edits();
        request_repaint();
    }
}

fn trigger_ai_analysis(prompt: String, preset_mode: &str) {
    let api_key = load_api_key().unwrap_or_default();
    let started = with_data(|d| {
        let Some(snap) = d.vm.snapshot().cloned() else {
            d.status_message =
                tr("正在等待系统快照，请稍候", "Waiting for initial snapshot").to_string();
            return false;
        };
        if !d.ai.drawer_open && !d.hud_mode {
            d.ai.drawer_open = true;
        }
        let (pinned_key, pinned_name) = if preset_mode == "memory_cleanup" {
            (None, None)
        } else {
            match d.vm.selected_target() {
                Some(sel) if !sel.is_exited => (Some(sel.key), Some(sel.name)),
                _ => (None, None),
            }
        };
        let run_id = d.agent.start_analysis(
            prompt,
            preset_mode,
            pinned_key,
            pinned_name.clone(),
            snap,
            d.ai.ai_config.clone(),
            api_key,
        );
        d.ai.active_run_id = run_id;
        d.ai.running = true;
        d.ai.pinned_key = pinned_key;
        d.ai.pinned_name = pinned_name;
        d.ai.traces.clear();
        d.ai.response_text.clear();
        d.ai.error_note = None;
        d.ai.proposals.clear();
        d.ai.scroll_y = 0;
        true
    })
    .unwrap_or(false);

    if started {
        maybe_request_local_inspect(false);
        request_repaint();
    }
}

fn send_ai_chat_input() {
    let Some(u) = ui() else { return };
    let text = read_edit_text(u.ai_input_hwnd).trim().to_string();
    if text.is_empty() {
        trigger_ai_analysis(
            tr(
                "简要说明当前选中进程属于哪项工作，以及停止它可能带来的影响。",
                "Briefly explain what work the selected process belongs to and what stopping it would affect.",
            )
            .into(),
            "explain_selected",
        );
        return;
    }
    set_edit_text(u.ai_input_hwnd, "");
    with_data(|d| d.ai.input_has_text = false);
    trigger_ai_analysis(text, "custom");
}

fn cancel_ai_analysis() {
    with_data(|d| {
        d.agent.cancel_current();
        d.ai.running = false;
        d.status_message = tr("已取消当前分析", "Analysis cancelled").to_string();
    });
    request_repaint();
}

fn open_settings_modal() {
    let Some(u) = ui() else { return };
    let has_saved_key = load_api_key().is_some();
    let initial_fields = with_data(|d| {
        d.confirm_modal = None;
        d.ai.payload_modal = None;
        let draft = d.ai.ai_config.clone();
        let url = draft.base_url.clone();
        let model = draft.model.clone();
        d.ai.settings_modal = Some(SettingsModalState {
            draft,
            has_saved_key,
            probe_status: String::new(),
            probing: false,
            url_rect: FRect::new(0, 0, 0, 0),
            key_rect: FRect::new(0, 0, 0, 0),
            model_rect: FRect::new(0, 0, 0, 0),
        });
        (url, model)
    });

    if let Some((url, model)) = initial_fields {
        set_edit_text(u.set_url_hwnd, &url);
        set_edit_text(u.set_key_hwnd, "");
        set_edit_text(u.set_model_hwnd, &model);
        position_child_edits();
        request_repaint();
    }
}

fn close_settings_modal() {
    with_data(|d| d.ai.settings_modal = None);
    position_child_edits();
    request_repaint();
}

fn apply_settings_preset(code: u8) {
    let Some(u) = ui() else { return };
    let preset = match code {
        0 => "deepseek",
        1 => "openai",
        2 => "ollama",
        _ => "custom",
    };
    let updated = with_data(|d| {
        if let Some(ref mut sm) = d.ai.settings_modal {
            sm.draft.apply_preset(preset);
            sm.probe_status.clear();
            Some((sm.draft.base_url.clone(), sm.draft.model.clone()))
        } else {
            None
        }
    })
    .flatten();

    if let Some((url, model)) = updated {
        set_edit_text(u.set_url_hwnd, &url);
        set_edit_text(u.set_model_hwnd, &model);
        request_repaint();
    }
}

fn save_settings_modal() {
    let Some(u) = ui() else { return };
    let url = read_edit_text(u.set_url_hwnd).trim().to_string();
    let typed_key = read_edit_text(u.set_key_hwnd).trim().to_string();
    let model = read_edit_text(u.set_model_hwnd).trim().to_string();

    if !typed_key.is_empty()
        && let Err(e) = save_api_key(&typed_key)
    {
        with_data(|d| {
            if let Some(ref mut sm) = d.ai.settings_modal {
                sm.probe_status = format!("{}: {e}", tr("保存失败", "Save failed"));
            }
        });
        request_repaint();
        return;
    }

    let cfg_to_save = with_data(|d| {
        let mut sm = d.ai.settings_modal.take()?;
        sm.draft.base_url = url;
        sm.draft.model = model;
        d.ai.ai_config = sm.draft.clone();
        d.status_message = if is_zh() {
            format!("已保存模型配置：{}", d.ai.ai_config.short_label())
        } else {
            format!("Saved model settings: {}", d.ai.ai_config.short_label())
        };
        Some(sm.draft)
    })
    .flatten();

    if let Some(cfg) = cfg_to_save
        && let Err(e) = save_ai_config(&cfg)
    {
        with_data(|d| {
            d.status_message = if is_zh() {
                format!("配置保存失败：{e}")
            } else {
                format!("Failed to save settings: {e}")
            };
        });
    }

    set_edit_text(u.set_key_hwnd, "");
    maybe_request_local_inspect(true);
    position_child_edits();
    request_repaint();
}

fn probe_settings_modal() {
    let Some(u) = ui() else { return };
    let url = read_edit_text(u.set_url_hwnd).trim().to_string();
    let typed_key = read_edit_text(u.set_key_hwnd).trim().to_string();
    let model = read_edit_text(u.set_model_hwnd).trim().to_string();
    let effective_key = if typed_key.is_empty() {
        load_api_key().unwrap_or_default()
    } else {
        typed_key
    };

    with_data(|d| {
        if let Some(ref mut sm) = d.ai.settings_modal {
            sm.draft.base_url = url;
            sm.draft.model = model;
            sm.probing = true;
            sm.probe_status.clear();
            d.agent.probe_capabilities(sm.draft.clone(), effective_key);
        }
    });
    request_repaint();
}

fn open_payload_preview_modal() {
    let url_override = ui().and_then(|u| {
        let in_settings = with_data_ref(|d| d.ai.settings_modal.is_some()).unwrap_or(false);
        if in_settings {
            Some((
                read_edit_text(u.set_url_hwnd).trim().to_string(),
                read_edit_text(u.set_model_hwnd).trim().to_string(),
            ))
        } else {
            None
        }
    });

    with_data(|d| {
        let mut cfg =
            d.ai.settings_modal
                .as_ref()
                .map(|sm| sm.draft.clone())
                .unwrap_or_else(|| d.ai.ai_config.clone());
        if let Some((u_txt, m_txt)) = url_override {
            if !u_txt.is_empty() {
                cfg.base_url = u_txt;
            }
            if !m_txt.is_empty() {
                cfg.model = m_txt;
            }
        }
        let json_text = if let Some(snap) = d.vm.snapshot().cloned() {
            let mut ctx = ToolContext::new(
                snap,
                Arc::clone(&d.history),
                cfg.clone(),
                d.vm.selected_key(),
            );
            build_outbound_preview(
                &mut ctx,
                tr(
                    "这个进程属于哪项工作，停止它会影响什么？",
                    "What work does this process belong to, and what would stopping it affect?",
                ),
            )
        } else {
            tr(
                "{\"note\": \"正在等待系统快照…\"}",
                "{\"note\": \"Waiting for system snapshot...\"}",
            )
            .to_string()
        };
        d.ai.payload_modal = Some(PayloadPreviewModal {
            json_text,
            send_raw_cmdline: cfg.send_raw_cmdline,
            scroll_y: 0,
            max_scroll_y: 0,
            viewport_rect: FRect::new(0, 0, 0, 0),
        });
    });
    position_child_edits();
    request_repaint();
}

fn close_payload_preview_modal() {
    with_data(|d| d.ai.payload_modal = None);
    position_child_edits();
    request_repaint();
}

fn execute_proposal_select(idx: usize) {
    with_data(|d| {
        let Some(prop) = d.ai.proposals.get(idx).cloned() else {
            return;
        };
        if d.vm.select_key(prop.key) {
            d.user_touched_selection = true;
            ensure_selected_visible(d);
            d.status_message = if is_zh() {
                format!("已选中：{} (PID {})", prop.name, prop.key.pid)
            } else {
                format!("Selected {} (PID {})", prop.name, prop.key.pid)
            };
        } else {
            d.status_message = if is_zh() {
                format!("目标 {} (PID {}) 不在当前列表", prop.name, prop.key.pid)
            } else {
                format!(
                    "Target {} (PID {}) is not in the current list",
                    prop.name, prop.key.pid
                )
            };
        }
    });
    maybe_request_local_inspect(false);
    request_repaint();
}

fn execute_proposal_suspend(idx: usize) {
    with_data(|d| {
        let Some(prop) = d.ai.proposals.get(idx).cloned() else {
            return;
        };
        if !prop.can_propose_suspend {
            d.status_message = tr(
                "本地策略已阻止挂起受保护进程",
                "Blocked: protected process cannot be suspended",
            )
            .to_string();
            return;
        }
        let still_alive =
            d.vm.snapshot()
                .is_some_and(|s| s.by_key.contains_key(&prop.key));
        if !still_alive {
            d.status_message = if is_zh() {
                format!(
                    "已阻止：{} (PID {}) 已退出或实例已变更",
                    prop.name, prop.key.pid
                )
            } else {
                format!(
                    "Blocked: {} (PID {}) has exited or changed",
                    prop.name, prop.key.pid
                )
            };
            return;
        }
        d.status_message = if is_zh() {
            format!("正在挂起 {} (PID {})…", prop.name, prop.key.pid)
        } else {
            format!("Suspending {} (PID {})...", prop.name, prop.key.pid)
        };
        d.ops.send(OpCommand::SuspendOne {
            key: prop.key,
            name: prop.name,
        });
    });
    request_repaint();
}

fn execute_proposal_kill(idx: usize) {
    let prop_opt = with_data_ref(|d| d.ai.proposals.get(idx).cloned()).flatten();
    let Some(prop) = prop_opt else { return };
    if !prop.can_propose_terminate {
        with_data(|d| {
            d.status_message = tr(
                "本地策略已拦截：不允许结束受保护进程",
                "Blocked: protected process cannot be terminated",
            )
            .to_string();
        });
        request_repaint();
        return;
    }
    open_kill_modal_for_key(prop.key, &prop.name, false);
}

fn show_and_focus_window(summon_start: Option<Instant>) {
    let Some(u) = ui() else { return };

    with_data(|d| {
        if let Some(snap) = d.sampler.take_latest_for_ui() {
            record_cpu_sample(d, snap.total_cpu_percent);
            if let Ok(mut h) = d.history.lock() {
                h.record(&snap, d.vm.selected_key());
            }
            d.vm.on_snapshot(snap);
        }
        d.vm.ensure_default_selection();
        clamp_scroll(d);
    });

    position_child_edits();

    unsafe {
        if IsIconic(u.hwnd) != 0 {
            ShowWindow(u.hwnd, SW_RESTORE);
        } else {
            ShowWindow(u.hwnd, SW_SHOW);
        }
        SetWindowPos(u.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE);
        SetWindowPos(u.hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE);
        SetForegroundWindow(u.hwnd);
        SetFocus(u.hwnd);
        RedrawWindow(u.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
        UpdateWindow(u.hwnd);
    }

    if let Some(t0) = summon_start {
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        with_data(|d| d.last_summon_ms = Some(elapsed_ms));
        request_repaint();
    }

    with_data(|d| d.sampler.set_visible(true));
    maybe_request_local_inspect(false);
    request_workspace_scan(false);
    unsafe {
        SetTimer(u.hwnd, TIMER_STATUS_TICK_ID, STATUS_TICK_MS, None);
    }
}

fn hide_to_tray() {
    let Some(u) = ui() else { return };
    with_data(|d| {
        d.confirm_modal = None;
        d.ai.settings_modal = None;
        d.ai.payload_modal = None;
        d.sampler.set_visible(false);
    });
    unsafe {
        KillTimer(u.hwnd, TIMER_STATUS_TICK_ID);
        ShowWindow(u.hwnd, SW_HIDE);
    }
}

fn toggle_theme_action() {
    with_data(|d| {
        d.theme_mode = d.theme_mode.toggle();
        d.status_message = match d.theme_mode {
            ThemeMode::Light => tr("已切换至浅色主题", "Switched to Light theme").to_string(),
            ThemeMode::Dark => tr("已切换至深色主题", "Switched to Dark theme").to_string(),
        };
    });
    position_child_edits();
    request_repaint();
}

fn toggle_hud_action() {
    let Some(u) = ui() else { return };
    let target_dims = with_data(|d| {
        d.hud_mode = !d.hud_mode;
        d.confirm_modal = None;
        d.ai.settings_modal = None;
        d.ai.payload_modal = None;
        d.ai.hud_explain_open = false;
        d.scroll_row = 0;
        let (bw, bh) = if d.hud_mode {
            (HUD_WIDTH_96, HUD_HEIGHT_96)
        } else if d.ai.drawer_open {
            (FULL_AI_WIDTH_96, FULL_HEIGHT_96)
        } else {
            (FULL_WIDTH_96, FULL_HEIGHT_96)
        };
        d.status_message = if d.hud_mode {
            tr(
                "极速急救模式（按 ? 快速说明 · Tab 展开完整窗口）",
                "Spotlight mode (press ? for quick explanation · Tab for full window)",
            )
            .to_string()
        } else if is_zh() {
            format!(
                "完整监视模式（热键 {} · A 展开 AI 顾问 · Tab 切换极速悬浮）",
                d.hotkey_label
            )
        } else {
            format!(
                "Full monitor (Hotkey {} · A for AI Advisor · Tab for Spotlight)",
                d.hotkey_label
            )
        };
        (scale(bw, d.dpi), scale(bh, d.dpi), d.hud_mode)
    });

    if let Some((w, h, _hud_mode)) = target_dims {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let fw = w.min((screen_w - 32).max(640));
        let fh = h.min((screen_h - 48).max(380));
        let x = ((screen_w - fw) / 2).max(16);
        let y = ((screen_h - fh) / 2).max(16);
        with_data(|d| {
            d.search_focused = false;
            d.ai.input_focused = false;
        });
        unsafe {
            if IsZoomed(u.hwnd) != 0 {
                ShowWindow(u.hwnd, SW_RESTORE);
            }
            SetWindowPos(u.hwnd, null_mut(), x, y, fw, fh, SWP_NOZORDER);
            SetFocus(u.hwnd);
        }
        position_child_edits();
        request_repaint();
    }
}

fn open_kill_modal_for_key(key: ProcessKey, fallback_name: &str, default_tree: bool) {
    let opened = with_data(|d| {
        if key.pid == std::process::id() {
            d.status_message = tr(
                "已拦截：不能结束 TaskRescue 自身",
                "Blocked: cannot terminate TaskRescue itself",
            )
            .to_string();
            return false;
        }
        if key.pid == 0 || key.pid == 4 {
            d.status_message = if is_zh() {
                format!(
                    "已拦截：{fallback_name} (PID {}) 为系统核心进程，禁止结束",
                    key.pid
                )
            } else {
                format!(
                    "Blocked: {fallback_name} (PID {}) is a core system process",
                    key.pid
                )
            };
            return false;
        }
        let Some(snap) = d.vm.snapshot() else {
            d.status_message = tr("尚未就绪，请稍候", "Not ready yet").to_string();
            return false;
        };
        let Some(m) = snap.get(key) else {
            d.status_message = if is_zh() {
                format!(
                    "已阻止：{fallback_name} (PID {}) 已退出或实例已变更，不会误杀其他进程",
                    key.pid
                )
            } else {
                format!(
                    "Blocked: {fallback_name} (PID {}) has exited or changed; no action taken",
                    key.pid
                )
            };
            return false;
        };
        let target = SelectedTarget {
            key,
            name: m.name.clone(),
            cpu_percent: m.cpu_percent,
            private_commit_bytes: m.private_commit_bytes,
            working_set_bytes: m.working_set_bytes,
            is_exited: false,
            is_suspended: d.vm.is_suspended(key),
        };
        let mut tree_targets = Vec::new();
        for k in collect_process_tree(snap, key) {
            let name = snap
                .get(k)
                .map(|pm| pm.name.clone())
                .unwrap_or_else(|| format!("PID {}", k.pid));
            tree_targets.push((k, name));
        }
        d.ai.settings_modal = None;
        d.ai.payload_modal = None;
        d.confirm_modal = Some(ConfirmModal {
            target,
            tree_targets,
            default_tree,
        });
        true
    })
    .unwrap_or(false);

    if opened {
        position_child_edits();
        if let Some(u) = ui() {
            unsafe {
                SetFocus(u.hwnd);
            }
        }
    }
    request_repaint();
}

fn open_kill_modal(default_tree: bool) {
    let sel = with_data(|d| {
        let Some(target) = d.vm.selected_target() else {
            d.status_message = tr("请先选中一个进程", "Select a process first").to_string();
            return None;
        };
        if target.is_exited {
            d.status_message = if is_zh() {
                format!(
                    "目标 {} (PID {}) 已退出，无需操作",
                    target.name, target.key.pid
                )
            } else {
                format!(
                    "Target {} (PID {}) has already exited",
                    target.name, target.key.pid
                )
            };
            return None;
        }
        Some((target.key, target.name))
    })
    .flatten();

    if let Some((key, name)) = sel {
        open_kill_modal_for_key(key, &name, default_tree);
    } else {
        request_repaint();
    }
}

fn close_kill_modal() {
    with_data(|d| d.confirm_modal = None);
    position_child_edits();
    request_repaint();
}

fn confirm_modal_execute(as_tree: bool) {
    let modal = with_data(|d| d.confirm_modal.take()).flatten();
    if let Some(m) = modal {
        with_data(|d| {
            if as_tree {
                for (k, _) in &m.tree_targets {
                    d.vm.mark_kill_pending(*k);
                }
                d.status_message = if is_zh() {
                    format!(
                        "已提交结束进程树：{} ({} 个目标)…",
                        m.target.name,
                        m.tree_targets.len()
                    )
                } else {
                    format!(
                        "Terminating process tree: {} ({} targets)...",
                        m.target.name,
                        m.tree_targets.len()
                    )
                };
                d.ops.send(OpCommand::TerminateTree {
                    root_name: m.target.name,
                    targets: m.tree_targets,
                });
            } else {
                d.vm.mark_kill_pending(m.target.key);
                d.status_message = if is_zh() {
                    format!(
                        "已提交结束请求：{} (PID {})…",
                        m.target.name, m.target.key.pid
                    )
                } else {
                    format!(
                        "Terminating {} (PID {})...",
                        m.target.name, m.target.key.pid
                    )
                };
                d.ops.send(OpCommand::TerminateOne {
                    key: m.target.key,
                    name: m.target.name,
                });
            }
        });
    }
    position_child_edits();
    request_repaint();
}

fn dispatch_suspend_toggle() {
    with_data(|d| {
        let Some(target) = d.vm.selected_target() else {
            d.status_message = tr("请先选中一个进程", "Select a process first").to_string();
            return;
        };
        if target.is_exited {
            d.status_message = if is_zh() {
                format!("目标 {} (PID {}) 已退出", target.name, target.key.pid)
            } else {
                format!("Target {} (PID {}) has exited", target.name, target.key.pid)
            };
            return;
        }
        if target.is_suspended {
            d.status_message = if is_zh() {
                format!("正在恢复 {} (PID {})…", target.name, target.key.pid)
            } else {
                format!("Resuming {} (PID {})...", target.name, target.key.pid)
            };
            d.ops.send(OpCommand::ResumeOne {
                key: target.key,
                name: target.name,
            });
        } else {
            d.status_message = if is_zh() {
                format!("正在挂起 {} (PID {})…", target.name, target.key.pid)
            } else {
                format!("Suspending {} (PID {})...", target.name, target.key.pid)
            };
            d.ops.send(OpCommand::SuspendOne {
                key: target.key,
                name: target.name,
            });
        }
    });
    request_repaint();
}

fn toggle_freeze_action() {
    with_data(|d| {
        let frozen = d.vm.toggle_freeze_order();
        d.status_message = if frozen {
            tr(
                "已锁定行序（数值实时刷新，行位置不跳动）",
                "Row order frozen (values still update live)",
            )
            .to_string()
        } else {
            tr(
                "已解锁行序（恢复实时排序）",
                "Row order unfrozen (live sorting resumed)",
            )
            .to_string()
        };
        ensure_selected_visible(d);
    });
    request_repaint();
}

fn force_refresh_action() {
    with_data(|d| {
        d.vm.force_resort();
        d.sampler.request_refresh();
        d.status_message =
            tr("已请求立即刷新快照", "Immediate snapshot refresh requested").to_string();
        clamp_scroll(d);
    });
    maybe_request_local_inspect(true);
    request_workspace_scan(true);
    request_repaint();
}

fn inject_stall_5s_action() {
    with_data(|d| {
        d.sampler.inject_one_shot_stall(Duration::from_secs(5));
        d.status_message = tr(
            "已注入 5 秒采样停顿：可测试搜索、选行与操作是否保持响应",
            "Injected 5s sampler stall: UI, search, and process actions remain responsive",
        )
        .to_string();
    });
    request_repaint();
}

fn clamp_scroll(d: &mut AppData) {
    let total = d.vm.row_count();
    let max_scroll = total.saturating_sub(d.visible_rows_cap.max(1));
    if d.scroll_row > max_scroll {
        d.scroll_row = max_scroll;
    }
}

fn ensure_selected_visible(d: &mut AppData) {
    clamp_scroll(d);
    let Some(idx) = d.vm.selected_index() else {
        return;
    };
    let cap = d.visible_rows_cap.max(1);
    if idx < d.scroll_row {
        d.scroll_row = idx;
    } else if idx >= d.scroll_row + cap {
        d.scroll_row = idx + 1 - cap;
    }
}

fn move_selection_by(delta: isize) {
    with_data(|d| {
        let count = d.vm.row_count();
        if count == 0 {
            return;
        }
        let next = match d.vm.selected_index() {
            Some(cur) => {
                let raw = (cur as isize + delta).clamp(0, (count - 1) as isize);
                raw as usize
            }
            None => 0,
        };
        d.vm.select_row_index(next);
        d.user_touched_selection = true;
        ensure_selected_visible(d);
    });
    maybe_request_local_inspect(false);
    request_repaint();
}

fn execute_hit_action(action: HitAction) {
    let Some(u) = ui() else { return };
    match action {
        HitAction::Sort(col) => {
            with_data(|d| {
                d.vm.set_sort(col);
                d.scroll_row = 0;
                ensure_selected_visible(d);
            });
            request_repaint();
        }
        HitAction::ToggleFreeze => toggle_freeze_action(),
        HitAction::ToggleSuspend => dispatch_suspend_toggle(),
        HitAction::OpenKillOne => open_kill_modal(false),
        HitAction::OpenKillTree => open_kill_modal(true),
        HitAction::Refresh => force_refresh_action(),
        HitAction::ToggleTheme => toggle_theme_action(),
        HitAction::ToggleHud => toggle_hud_action(),
        HitAction::ToggleWorkspaceView => toggle_workspace_view_action(),
        HitAction::ToggleAiDrawer => toggle_ai_drawer_action(),
        HitAction::OpenAiSettings => open_settings_modal(),
        HitAction::SettingsPreviewPayload => open_payload_preview_modal(),
        HitAction::AiQuickExplain => trigger_ai_analysis(
            tr(
                "简要说明当前选中进程属于哪项工作，以及停止它可能带来的影响。",
                "Briefly explain what work the selected process belongs to and what stopping it would affect.",
            )
            .into(),
            "explain_selected",
        ),
        HitAction::AiQuickCompare => trigger_ai_analysis(
            tr(
                "对比当前选中进程的全部同名实例（区分各自用途、工作区、端口和建议）。",
                "Compare all same-name instances of the selected process (roles, workspaces, ports, recommendations).",
            )
            .into(),
            "compare_same_name",
        ),
        HitAction::AiQuickCleanup => trigger_ai_analysis(
            tr(
                "分析当前系统的内存与 CPU 占用，列出值得人工核对的待优化候选项。",
                "Analyze current CPU and memory pressure and list candidates worth reviewing for cleanup.",
            )
            .into(),
            "memory_cleanup",
        ),
        HitAction::AiFocusInput => focus_ai_input_edit(),
        HitAction::AiSend => send_ai_chat_input(),
        HitAction::AiCancel => cancel_ai_analysis(),
        HitAction::ToggleEvidenceExpand => {
            with_data(|d| d.ai.evidence_expanded = !d.ai.evidence_expanded);
            request_repaint();
        }
        HitAction::ProposalSelect(i) => execute_proposal_select(i),
        HitAction::ProposalSuspend(i) => execute_proposal_suspend(i),
        HitAction::ProposalKill(i) => execute_proposal_kill(i),
        HitAction::SettingsPreset(code) => apply_settings_preset(code),
        HitAction::SettingsToggleSendRawCmd => {
            with_data(|d| {
                if let Some(ref mut sm) = d.ai.settings_modal {
                    sm.draft.send_raw_cmdline = !sm.draft.send_raw_cmdline;
                }
            });
            request_repaint();
        }
        HitAction::SettingsToggleExtendedMeta => {
            with_data(|d| {
                if let Some(ref mut sm) = d.ai.settings_modal {
                    sm.draft.allow_extended_metadata = !sm.draft.allow_extended_metadata;
                }
            });
            request_repaint();
        }
        HitAction::SettingsToggleOffline => {
            with_data(|d| {
                if let Some(ref mut sm) = d.ai.settings_modal {
                    sm.draft.offline_local_only = !sm.draft.offline_local_only;
                    sm.probe_status.clear();
                }
            });
            request_repaint();
        }
        HitAction::SettingsProbe => probe_settings_modal(),
        HitAction::SettingsCancel => close_settings_modal(),
        HitAction::SettingsSave => save_settings_modal(),
        HitAction::PayloadClose => close_payload_preview_modal(),
        HitAction::HudToggleExplain => {
            with_data(|d| d.ai.hud_explain_open = !d.ai.hud_explain_open);
            maybe_request_local_inspect(true);
            request_repaint();
        }
        HitAction::HudOpenFullAi => {
            toggle_ai_drawer_action();
            trigger_ai_analysis(
                tr(
                    "简要说明当前选中进程属于哪项工作，以及停止它可能带来的影响。",
                    "Briefly explain what work the selected process belongs to and what stopping it would affect.",
                )
                .into(),
                "explain_selected",
            );
        }
        HitAction::WinMin => unsafe {
            ShowWindow(u.hwnd, SW_MINIMIZE);
        },
        HitAction::WinMax => unsafe {
            if IsZoomed(u.hwnd) != 0 {
                ShowWindow(u.hwnd, SW_RESTORE);
            } else {
                ShowWindow(u.hwnd, SW_MAXIMIZE);
            }
        },
        HitAction::WinClose => hide_to_tray(),
        HitAction::FocusSearch => focus_search_edit(false),
        HitAction::Row(idx) => {
            with_data(|d| {
                d.vm.select_row_index(idx);
                d.user_touched_selection = true;
                ensure_selected_visible(d);
            });
            maybe_request_local_inspect(false);
            unfocus_edits();
        }
        HitAction::ScrollbarTrack | HitAction::NoopInsideCard => {}
        HitAction::ModalCancel | HitAction::ModalBackdrop => close_kill_modal(),
        HitAction::ModalConfirmOne => confirm_modal_execute(false),
        HitAction::ModalConfirmTree => confirm_modal_execute(true),
    }
}

fn begin_exit() {
    if EXITING.with(|c| c.replace(true)) {
        return;
    }
    if let Some(u) = ui() {
        unsafe {
            KillTimer(u.hwnd, TIMER_STATUS_TICK_ID);
            DestroyWindow(u.hwnd);
        }
    }
}

fn cleanup_all_resources() {
    let hwnd = ui().map_or(null_mut(), |u| u.hwnd);
    let data = APP_DATA.with(|cell| cell.borrow_mut().take());
    if let Some(mut d) = data {
        if d.hotkey_registered && !hwnd.is_null() {
            unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) };
            d.hotkey_registered = false;
        }
        if d.tray_added && !hwnd.is_null() {
            remove_tray_icon(hwnd);
            d.tray_added = false;
        }
        if !d.edit_brush_subtle.is_null() {
            unsafe { DeleteObject(d.edit_brush_subtle as HGDIOBJ) };
            d.edit_brush_subtle = null_mut();
        }
        if !d.edit_brush_toolbar.is_null() {
            unsafe { DeleteObject(d.edit_brush_toolbar as HGDIOBJ) };
            d.edit_brush_toolbar = null_mut();
        }
        d.agent.stop();
        d.inspector.stop();
        d.ops.shutdown_and_resume_all();
        d.sampler.stop();
    }
}

fn toggle_autostart_action() {
    let target = !is_autostart_enabled();
    let msg = match set_autostart(target, None) {
        Ok(()) => {
            if target {
                tr(
                    "已开启开机自启（登录时静默驻留系统托盘）",
                    "Start with Windows enabled (launches minimized to tray)",
                )
                .to_string()
            } else {
                tr("已关闭开机自启", "Start with Windows disabled").to_string()
            }
        }
        Err(e) => {
            if is_zh() {
                format!("修改开机自启失败：{e}")
            } else {
                format!("Failed to update Start with Windows: {e}")
            }
        }
    };
    with_data(|d| d.status_message = msg);
    request_repaint();
}

fn toggle_replace_taskmgr_action(hwnd: HWND) {
    let target = !is_taskmgr_replaced();
    let msg = match set_taskmgr_replacement_direct(target, None) {
        Ok(TaskMgrToggleOutcome::Applied | TaskMgrToggleOutcome::AlreadyInState) => {
            if target {
                tr(
                    "已接管系统「任务管理器」入口（任务栏右键或 Ctrl+Shift+Esc 将打开 TaskRescue）",
                    "Windows Task Manager replaced (taskbar menu and Ctrl+Shift+Esc now open TaskRescue)",
                )
                .to_string()
            } else {
                tr(
                    "已恢复系统原版「任务管理器」入口",
                    "Restored default Windows Task Manager",
                )
                .to_string()
            }
        }
        Ok(TaskMgrToggleOutcome::ElevationRequired) => {
            match request_elevated_taskmgr_toggle(hwnd as isize, target) {
                Ok(()) => {
                    if target {
                        tr(
                            "已提交管理员授权以接管系统「任务管理器」入口",
                            "Elevation requested to replace Windows Task Manager",
                        )
                        .to_string()
                    } else {
                        tr(
                            "已提交管理员授权以恢复系统原版「任务管理器」",
                            "Elevation requested to restore Windows Task Manager",
                        )
                        .to_string()
                    }
                }
                Err(e) => e,
            }
        }
        Err(e) => {
            if is_zh() {
                format!("更新任务管理器接管失败：{e}")
            } else {
                format!("Failed to update Task Manager replacement: {e}")
            }
        }
    };
    with_data(|d| d.status_message = msg);
    request_repaint();
}

fn show_tray_menu(hwnd: HWND) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let (hotkey, hud, is_dark, ai_open) = with_data_ref(|d| {
        (
            d.hotkey_label.clone(),
            d.hud_mode,
            d.theme_mode == ThemeMode::Dark,
            d.ai.drawer_open,
        )
    })
    .unwrap_or_default();

    let open_lbl = to_wide(&if is_zh() {
        format!("打开窗口 ({hotkey})")
    } else {
        format!("Open Window ({hotkey})")
    });
    let ai_lbl = to_wide(if ai_open {
        tr("收起 AI 顾问 (A)", "Hide AI Advisor (A)")
    } else {
        tr("打开 AI 顾问 (A)", "Open AI Advisor (A)")
    });
    let settings_lbl = to_wide(tr("模型与隐私设置…", "Model & Privacy Settings..."));
    let hud_lbl = to_wide(if hud {
        tr("切换至完整窗口 (Tab)", "Switch to Full Window (Tab)")
    } else {
        tr("切换至极速悬浮模式 (Tab)", "Switch to Spotlight HUD (Tab)")
    });
    let theme_lbl = to_wide(if is_dark {
        tr("切换至浅色模式", "Switch to Light Theme")
    } else {
        tr("切换至深色模式", "Switch to Dark Theme")
    });
    let stall_lbl = to_wide(tr(
        "模拟采样停顿 5 秒（测试不阻塞）",
        "Simulate 5s Sampler Stall",
    ));
    let autostart_on = is_autostart_enabled();
    let autostart_lbl = to_wide(tr("开机自启（静默驻留托盘）", "Start with Windows (Tray)"));
    let taskmgr_on = is_taskmgr_replaced();
    let taskmgr_lbl = to_wide(tr(
        "接管系统「任务管理器」入口",
        "Replace Windows Task Manager",
    ));
    let exit_lbl = to_wide(tr("退出 TaskRescue", "Quit TaskRescue"));

    unsafe {
        AppendMenuW(menu, MF_STRING, IDM_TRAY_OPEN, open_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_AI_DRAWER, ai_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_AI_SETTINGS, settings_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_HUD, hud_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_THEME, theme_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING | if autostart_on { MF_CHECKED } else { 0 },
            IDM_TRAY_AUTOSTART,
            autostart_lbl.as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | if taskmgr_on { MF_CHECKED } else { 0 },
            IDM_TRAY_REPLACE_TASKMGR,
            taskmgr_lbl.as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_STALL_5S, stall_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_TRAY_EXIT, exit_lbl.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
    }
}

fn show_row_context_menu(hwnd: HWND) {
    let info = with_data_ref(|d| (d.vm.selected_target(), d.vm.is_order_frozen()));
    let Some((Some(target), frozen)) = info else {
        return;
    };

    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let zh = is_zh();
    let ai_lbl = to_wide(&if zh {
        format!("AI 分析 {} (PID {})", target.name, target.key.pid)
    } else {
        format!("Analyze {} (PID {}) with AI", target.name, target.key.pid)
    });
    let kill_lbl = to_wide(&if zh {
        format!("结束进程 {} (PID {}) [Del]", target.name, target.key.pid)
    } else {
        format!("End Process {} (PID {}) [Del]", target.name, target.key.pid)
    });
    let tree_lbl = to_wide(tr("结束进程树 [Shift+Del]", "End Process Tree [Shift+Del]"));
    let susp_lbl = to_wide(if target.is_suspended {
        tr("恢复运行 [Ctrl+P]", "Resume Process [Ctrl+P]")
    } else {
        tr("挂起进程 [Ctrl+P]", "Suspend Process [Ctrl+P]")
    });
    let freeze_lbl = to_wide(if frozen {
        tr("解锁行序 [F]", "Unfreeze Order [F]")
    } else {
        tr("锁定行序 [F]", "Freeze Order [F]")
    });

    unsafe {
        AppendMenuW(menu, MF_STRING, IDM_CTX_AI_EXPLAIN, ai_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, IDM_CTX_KILL, kill_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_CTX_KILL_TREE, tree_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, IDM_CTX_SUSPEND_TOGGLE, susp_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, IDM_CTX_FREEZE_TOGGLE, freeze_lbl.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
    }
}

fn is_key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn handle_app_shortcut(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return false;
    }
    let Some(u) = ui() else { return false };
    if unsafe { IsWindowVisible(u.hwnd) == 0 } {
        return false;
    }

    let vk = msg.wParam as u16;
    let ctrl = is_key_down(VK_CONTROL);
    let shift = is_key_down(VK_SHIFT);
    let alt = is_key_down(VK_MENU);

    // Priority 1: Payload Preview modal
    let payload_open = with_data_ref(|d| d.ai.payload_modal.is_some()).unwrap_or(false);
    if payload_open {
        if vk == VK_ESCAPE || vk == VK_RETURN {
            close_payload_preview_modal();
        }
        return true;
    }

    // Priority 2: Model & Privacy Settings modal (let typing pass to native EDITs; intercept Esc)
    let settings_open = with_data_ref(|d| d.ai.settings_modal.is_some()).unwrap_or(false);
    if settings_open {
        if vk == VK_ESCAPE {
            close_settings_modal();
            return true;
        }
        return false;
    }

    // Priority 3: Confirmation sheet modal
    let modal_info = with_data_ref(|d| d.confirm_modal.as_ref().map(|m| m.default_tree));
    if let Some(Some(default_tree)) = modal_info {
        if vk == VK_ESCAPE {
            close_kill_modal();
        } else if vk == VK_RETURN {
            confirm_modal_execute(default_tree);
        }
        return true;
    }

    let focus = unsafe { GetFocus() };
    let in_search = focus == u.search_hwnd;
    let in_ai_input = focus == u.ai_input_hwnd;

    if ctrl && !alt && vk == b'Q' as u16 {
        begin_exit();
        return true;
    }

    // AI Chat input box: Enter sends, Esc unfocuses
    if in_ai_input {
        if vk == VK_RETURN && !shift {
            send_ai_chat_input();
            return true;
        }
        if vk == VK_ESCAPE {
            unfocus_edits();
            return true;
        }
        return false;
    }

    // Ctrl+F -> Focus search box
    if ctrl && !alt && vk == b'F' as u16 {
        focus_search_edit(true);
        return true;
    }

    if vk == VK_F5 {
        force_refresh_action();
        return true;
    }

    // Tab switches seamlessly between Full Window and Spotlight Quick-Kill HUD!
    if vk == VK_TAB && !ctrl && !alt {
        toggle_hud_action();
        return true;
    }

    if ctrl && !alt && !shift && (b'1' as u16..=b'6' as u16).contains(&vk) {
        let col = match vk - b'1' as u16 {
            0 => SortColumn::Cpu,
            1 => SortColumn::PrivateCommit,
            2 => SortColumn::WorkingSet,
            3 => SortColumn::IoRate,
            4 => SortColumn::Name,
            _ => SortColumn::Pid,
        };
        execute_hit_action(HitAction::Sort(col));
        return true;
    }

    if vk == VK_ESCAPE {
        let has_filter = with_data_ref(|d| !d.vm.filter_text().is_empty()).unwrap_or(false);
        if in_search && has_filter {
            set_edit_text(u.search_hwnd, "");
            with_data(|d| {
                d.vm.set_filter("");
                d.scroll_row = 0;
            });
            request_repaint();
        } else {
            hide_to_tray();
        }
        return true;
    }

    // Up/Down navigation works seamlessly even while typing in the search box!
    if vk == VK_DOWN {
        move_selection_by(1);
        return true;
    }
    if vk == VK_UP {
        move_selection_by(-1);
        return true;
    }
    if !in_search {
        if vk == VK_NEXT {
            let page = with_data_ref(|d| d.visible_rows_cap.max(1) as isize).unwrap_or(8);
            move_selection_by(page);
            return true;
        }
        if vk == VK_PRIOR {
            let page = with_data_ref(|d| d.visible_rows_cap.max(1) as isize).unwrap_or(8);
            move_selection_by(-page);
            return true;
        }
        if vk == VK_HOME {
            move_selection_by(-100_000);
            return true;
        }
        if vk == VK_END {
            move_selection_by(100_000);
            return true;
        }
    }

    // Enter inside search box: in HUD mode opens kill modal immediately, in Full mode focuses list.
    if in_search && vk == VK_RETURN {
        let hud = with_data_ref(|d| d.hud_mode).unwrap_or(false);
        if hud {
            open_kill_modal(false);
        } else {
            unfocus_edits();
        }
        return true;
    }

    // Ctrl+P works everywhere
    if ctrl && !alt && !shift && vk == b'P' as u16 {
        dispatch_suspend_toggle();
        return true;
    }

    if in_search {
        return false;
    }

    // List-focused shortcuts
    if !ctrl && !alt && !shift && vk == b'A' as u16 {
        toggle_ai_drawer_action();
        return true;
    }
    if !ctrl && !alt && !shift && vk == b'W' as u16 {
        toggle_workspace_view_action();
        return true;
    }
    if !ctrl && !alt && !shift && vk == b'F' as u16 {
        toggle_freeze_action();
        return true;
    }
    if !ctrl && !alt && vk == 0xBF {
        let hud = with_data_ref(|d| d.hud_mode).unwrap_or(false);
        if shift && hud {
            // `?` in Spotlight HUD opens inline local attribution explanation!
            execute_hit_action(HitAction::HudToggleExplain);
        } else {
            focus_search_edit(false);
        }
        return true;
    }
    if vk == VK_DELETE && !ctrl && !alt {
        open_kill_modal(shift);
        return true;
    }
    if vk == VK_RETURN && !ctrl && !alt {
        open_kill_modal(shift);
        return true;
    }

    false
}

// ══════════════════════════════════════════════════════════════════════════════
// Apple-Grade Double-Buffered GDI+ Custom Painting (Full Window + HUD + Modal)
// ══════════════════════════════════════════════════════════════════════════════

fn paint_window(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = unsafe { zeroed() };
    let target_dc: HDC = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    with_data(|d| {
        let mem_dc = d.backbuffer.ensure(target_dc, w, h);
        d.hits.clear();
        d.scrollbar = None;
        let painter = Painter::begin(mem_dc);
        let theme = Theme::for_mode(d.theme_mode);

        if d.hud_mode {
            paint_spotlight_hud(&painter, d, &theme, w, h);
        } else {
            paint_full_window(&painter, d, &theme, w, h);
        }

        if let Some(modal) = d.confirm_modal.clone() {
            paint_confirm_modal(&painter, d, &theme, w, h, &modal);
        } else if d.ai.payload_modal.is_some() {
            let dpi = d.dpi;
            let mode = d.theme_mode;
            let hover = d.hover_action;
            if let Some(ref mut pm) = d.ai.payload_modal {
                paint_payload_preview_modal(
                    &painter,
                    pm,
                    &d.fonts,
                    &theme,
                    mode,
                    dpi,
                    w,
                    h,
                    hover,
                    &mut d.hits,
                );
            }
        } else if d.ai.settings_modal.is_some() {
            let dpi = d.dpi;
            let mode = d.theme_mode;
            let hover = d.hover_action;
            if let Some(ref mut sm) = d.ai.settings_modal {
                paint_settings_modal(
                    &painter,
                    sm,
                    &d.fonts,
                    &theme,
                    mode,
                    dpi,
                    w,
                    h,
                    hover,
                    &mut d.hits,
                );
            }
        }

        // Crisp 1px outer frame hairline
        painter.stroke_round_rect(
            FRect::new(0, 0, w, h),
            if unsafe { IsZoomed(hwnd) != 0 } {
                0.0
            } else {
                8.0
            },
            theme.border_strong.with_alpha(200),
            1.0,
        );

        painter.flush();
        drop(painter);
        d.backbuffer.present(target_dc);
    });

    unsafe { EndPaint(hwnd, &ps) };
}

fn paint_full_window(p: &Painter, d: &mut AppData, t: &Theme, w: i32, h: i32) {
    let dpi = d.dpi;
    let s = |v: i32| scale(v, dpi);
    let now = Instant::now();

    // Base window background
    p.fill_rect(FRect::new(0, 0, w, h), t.bg_window);

    // ── 1. Unified Apple Titlebar (54px) ──
    let tb_h = s(54);
    d.titlebar_height = tb_h;
    p.fill_rect(FRect::new(0, 0, w, tb_h), t.bg_toolbar);

    // Brand icon + title + hotkey pill
    let brand_r = FRect::new(s(18), (tb_h - s(28)) / 2, s(28), s(28));
    p.draw_brand_icon(brand_r);
    let brand_x = brand_r.x + brand_r.w + s(10);
    let (bw, _) = p.measure_text("TaskRescue", d.fonts.brand);
    p.draw_text(
        "TaskRescue",
        FRect::new(brand_x, 0, bw + s(6), tb_h),
        d.fonts.brand,
        t.text_primary,
        TextAlign::Left,
    );

    let (hk_w, _) = p.measure_text(&d.hotkey_label, d.fonts.mono_xs);
    let hk_r = FRect::new(
        brand_x + bw + s(10),
        (tb_h - s(22)) / 2,
        hk_w + s(14),
        s(22),
    );
    p.fill_round_rect(hk_r, 6.0, t.bg_subtle);
    p.stroke_round_rect(hk_r, 6.0, t.border_strong.with_alpha(160), 1.0);
    p.draw_text(
        &d.hotkey_label,
        hk_r,
        d.fonts.mono_xs,
        t.text_secondary,
        TextAlign::Center,
    );

    // Center: Apple Segmented Sort Control
    let seg_cols = [
        (SortColumn::Cpu, "CPU"),
        (SortColumn::PrivateCommit, tr("私有提交", "Private")),
        (SortColumn::WorkingSet, tr("工作集", "Working Set")),
        (SortColumn::IoRate, tr("I/O 速率", "I/O Rate")),
    ];
    let seg_pad_x = s(14);
    let mut seg_widths = [0i32; 4];
    let mut seg_total = s(6);
    for (i, (_, lbl)) in seg_cols.iter().enumerate() {
        let (tw, _) = p.measure_text(lbl, d.fonts.ui_sm_bold);
        let sw = tw + seg_pad_x * 2;
        seg_widths[i] = sw;
        seg_total += sw + if i > 0 { s(2) } else { 0 };
    }
    let seg_h = s(30);
    let seg_x = ((w - seg_total) / 2).max(hk_r.x + hk_r.w + s(14));
    let seg_y = (tb_h - seg_h) / 2;
    let seg_outer = FRect::new(seg_x, seg_y, seg_total, seg_h);
    p.fill_round_rect(seg_outer, 9.0, t.bg_subtle);

    let mut cur_sx = seg_x + s(3);
    for (i, (col, lbl)) in seg_cols.iter().enumerate() {
        let sw = seg_widths[i];
        let sr = FRect::new(cur_sx, seg_y + s(3), sw, seg_h - s(6));
        let active = d.vm.sort_col() == *col;
        let hovered = d.hover_action == Some(HitAction::Sort(*col));
        if active {
            p.fill_round_rect(sr, 7.0, t.bg_surface);
            p.stroke_round_rect(sr, 7.0, t.border_hairline.with_alpha(190), 1.0);
        } else if hovered {
            p.fill_round_rect(sr, 7.0, t.bg_hover);
        }
        p.draw_text(
            lbl,
            sr,
            if active {
                d.fonts.ui_sm_bold
            } else {
                d.fonts.ui_sm
            },
            if active {
                t.text_primary
            } else {
                t.text_secondary
            },
            TextAlign::Center,
        );
        d.hits.push(HitBox {
            rect: sr,
            action: HitAction::Sort(*col),
        });
        cur_sx += sw + s(2);
    }

    // Right titlebar controls: [测试5s] [HUD] [Theme] | [─] [□] [×]
    let btn_sz = s(28);
    let btn_y = (tb_h - btn_sz) / 2;
    let mut rx = w - s(12);

    // Close / Max / Min
    for (action, kind) in [
        (HitAction::WinClose, 2),
        (HitAction::WinMax, 1),
        (HitAction::WinMin, 0),
    ] {
        rx -= btn_sz;
        let r = FRect::new(rx, btn_y, btn_sz, btn_sz);
        let hovered = d.hover_action == Some(action);
        if hovered {
            let bg = if kind == 2 { t.accent_red } else { t.bg_subtle };
            p.fill_round_rect(r, 7.0, bg);
        }
        let fg = if hovered && kind == 2 {
            t.text_on_accent
        } else {
            t.text_secondary
        };
        let cx = r.x as f32 + r.w as f32 * 0.5;
        let cy = r.y as f32 + r.h as f32 * 0.5;
        match kind {
            0 => p.draw_icon_win_min(cx, cy, fg),
            1 => p.draw_icon_win_max(cx, cy, fg),
            _ => p.draw_icon_win_close(cx, cy, fg),
        }
        d.hits.push(HitBox { rect: r, action });
        rx -= s(3);
    }

    // Subtle vertical divider
    rx -= s(4);
    p.fill_rect(
        FRect::new(rx, (tb_h - s(16)) / 2, 1, s(16)),
        t.border_hairline,
    );
    rx -= s(7);

    // Theme switch (Sun/Moon)
    rx -= btn_sz;
    let theme_r = FRect::new(rx, btn_y, btn_sz, btn_sz);
    if d.hover_action == Some(HitAction::ToggleTheme) {
        p.fill_round_rect(theme_r, 7.0, t.bg_subtle);
    }
    p.draw_icon_theme(
        theme_r.x as f32 + theme_r.w as f32 * 0.5,
        theme_r.y as f32 + theme_r.h as f32 * 0.5,
        s(15) as f32,
        d.theme_mode == ThemeMode::Dark,
        t.text_secondary,
    );
    d.hits.push(HitBox {
        rect: theme_r,
        action: HitAction::ToggleTheme,
    });
    rx -= s(4);

    // Spotlight HUD toggle
    rx -= btn_sz;
    let hud_r = FRect::new(rx, btn_y, btn_sz, btn_sz);
    if d.hover_action == Some(HitAction::ToggleHud) {
        p.fill_round_rect(hud_r, 7.0, t.bg_subtle);
    }
    p.draw_icon_hud_toggle(
        hud_r.x as f32 + hud_r.w as f32 * 0.5,
        hud_r.y as f32 + hud_r.h as f32 * 0.5,
        s(15) as f32,
        false,
        t.text_secondary,
    );
    d.hits.push(HitBox {
        rect: hud_r,
        action: HitAction::ToggleHud,
    });
    rx -= s(6);

    // Restrained monochrome AI Advisor collapsible toggle button (collapsed by default)
    let ai_lbl = tr("AI 顾问", "AI Advisor");
    let (alw, _) = p.measure_text(ai_lbl, d.fonts.ui_xs_bold);
    let ai_w = alw + s(20);
    rx -= ai_w;
    let ai_r = FRect::new(rx, (tb_h - s(24)) / 2, ai_w, s(24));
    let ai_hov = d.hover_action == Some(HitAction::ToggleAiDrawer);
    let (ai_bg, ai_fg, ai_border) = if d.ai.drawer_open {
        (
            if ai_hov {
                t.accent_indigo_hover
            } else {
                t.accent_indigo
            },
            t.text_on_accent,
            None,
        )
    } else {
        (
            if ai_hov { t.bg_hover } else { t.bg_subtle },
            t.text_primary,
            Some(t.border_strong.with_alpha(160)),
        )
    };
    p.fill_round_rect(ai_r, 7.0, ai_bg);
    if let Some(bc) = ai_border {
        p.stroke_round_rect(ai_r, 7.0, bc, 1.0);
    }
    p.draw_text(ai_lbl, ai_r, d.fonts.ui_xs_bold, ai_fg, TextAlign::Center);
    d.hits.push(HitBox {
        rect: ai_r,
        action: HitAction::ToggleAiDrawer,
    });

    // Titlebar bottom hairline
    p.fill_rect(FRect::new(0, tb_h, w, 1), t.border_hairline);

    // Responsive split layout: left pane holds Rescue Engine (`main_w`), right pane holds collapsible AI Advisor Drawer!
    let drawer_w = if d.ai.drawer_open {
        compute_drawer_width(w, dpi)
    } else {
        0
    };
    let main_w = if drawer_w > 0 { w - drawer_w - 1 } else { w };

    // ── 2. Command & Action Bar (52px, scoped to main_w) ──
    let cmd_y = tb_h + 1;
    let cmd_h = s(52);
    p.fill_rect(FRect::new(0, cmd_y, main_w, cmd_h), t.bg_toolbar);

    // Apple Search Pill wrapping the native EDIT control
    let pill_x = s(18);
    let pill_y = cmd_y + s(9);
    let pill_h = s(34);
    let pill_w = s(248).min((main_w - s(630)).max(s(140)));
    let search_pill = FRect::new(pill_x, pill_y, pill_w, pill_h);
    p.fill_round_rect(search_pill, 10.0, t.bg_subtle);
    p.stroke_round_rect(search_pill, 10.0, t.border_hairline, 1.0);
    p.draw_icon_search(
        (pill_x + s(16)) as f32,
        (pill_y + pill_h / 2) as f32,
        s(14) as f32,
        t.text_secondary,
    );
    if !d.search_focused && d.vm.filter_text().is_empty() {
        p.draw_text(
            tr(
                "过滤进程名 / 工作区 / PID…",
                "Filter process, workspace, or PID...",
            ),
            FRect::new(pill_x + s(32), pill_y, pill_w - s(80), pill_h),
            d.fonts.ui_reg,
            t.text_tertiary,
            TextAlign::Left,
        );
    }
    let kbd_f = FRect::new(pill_x + pill_w - s(46), pill_y + s(7), s(40), s(20));
    p.fill_round_rect(kbd_f, 5.0, t.bg_surface);
    p.draw_text(
        "Ctrl+F",
        kbd_f,
        d.fonts.mono_xs,
        t.text_secondary,
        TextAlign::Center,
    );
    d.hits.push(HitBox {
        rect: search_pill,
        action: HitAction::FocusSearch,
    });

    // Workspace-Grouped View toggle pill right beside Search Pill
    let ws_on = d.vm.is_workspace_mode();
    let ws_lbl = if ws_on {
        tr("工作区分组", "Workspaces")
    } else {
        tr("按工作区", "Workspace")
    };
    let (wlw, _) = p.measure_text(ws_lbl, d.fonts.ui_xs_bold);
    let ws_w = s(24) + wlw + s(12);
    let ws_r = FRect::new(
        pill_x + pill_w + s(8),
        cmd_y + (cmd_h - s(32)) / 2,
        ws_w,
        s(32),
    );
    let ws_hov = d.hover_action == Some(HitAction::ToggleWorkspaceView);
    let (ws_bg, ws_fg, ws_bd) = if ws_on {
        (
            if ws_hov {
                t.accent_blue_hover
            } else {
                t.accent_blue
            },
            t.text_on_accent,
            None,
        )
    } else {
        (
            if ws_hov { t.bg_hover } else { t.bg_surface },
            t.text_primary,
            Some(t.border_strong),
        )
    };
    p.fill_round_rect(ws_r, 8.0, ws_bg);
    if let Some(bc) = ws_bd {
        p.stroke_round_rect(ws_r, 8.0, bc, 1.0);
    }
    p.draw_icon_folder(
        (ws_r.x + s(13)) as f32,
        (ws_r.y + ws_r.h / 2) as f32,
        s(13) as f32,
        ws_fg,
    );
    p.draw_text(
        ws_lbl,
        FRect::new(ws_r.x + s(24), ws_r.y, wlw + s(6), ws_r.h),
        if ws_on {
            d.fonts.ui_xs_bold
        } else {
            d.fonts.ui_xs
        },
        ws_fg,
        TextAlign::Left,
    );
    d.hits.push(HitBox {
        rect: ws_r,
        action: HitAction::ToggleWorkspaceView,
    });

    // Right Action Pills (scoped cleanly to main_w)
    let mut ax = main_w - s(18);
    let ab_h = s(32);
    let ab_y = cmd_y + (cmd_h - ab_h) / 2;

    // Refresh square button
    ax -= ab_h;
    let ref_r = FRect::new(ax, ab_y, ab_h, ab_h);
    let ref_bg = if d.hover_action == Some(HitAction::Refresh) {
        t.bg_hover
    } else {
        t.bg_surface
    };
    p.fill_round_rect(ref_r, 8.0, ref_bg);
    p.stroke_round_rect(ref_r, 8.0, t.border_strong, 1.0);
    p.draw_icon_refresh(
        ref_r.x as f32 + ref_r.w as f32 * 0.5,
        ref_r.y as f32 + ref_r.h as f32 * 0.5,
        s(14) as f32,
        t.text_secondary,
    );
    d.hits.push(HitBox {
        rect: ref_r,
        action: HitAction::Refresh,
    });
    ax -= s(8);

    // Helper for Apple tactile action pills
    let draw_pill_btn = |right_x: &mut i32,
                         label: &str,
                         kbd: Option<&str>,
                         action: HitAction,
                         style: u8,
                         hits: &mut Vec<HitBox>,
                         hover: Option<HitAction>| {
        let (lw, _) = p.measure_text(label, d.fonts.ui_sm_bold);
        let kw = kbd
            .map(|k| p.measure_text(k, d.fonts.mono_xs).0 + s(6))
            .unwrap_or(0);
        let icon_w = s(16);
        let btn_w = s(11) + icon_w + s(6) + lw + kw + s(11);
        *right_x -= btn_w;
        let r = FRect::new(*right_x, ab_y, btn_w, ab_h);
        let is_hov = hover == Some(action);

        let (bg, border, fg) = match style {
            1 => (
                if is_hov {
                    t.accent_red_hover
                } else {
                    t.accent_red
                },
                None,
                t.text_on_accent,
            ),
            2 => (
                if is_hov {
                    t.accent_blue_hover
                } else {
                    t.accent_blue
                },
                None,
                t.text_on_accent,
            ),
            _ => (
                if is_hov { t.bg_hover } else { t.bg_surface },
                Some(t.border_strong),
                t.text_primary,
            ),
        };
        p.fill_round_rect(r, 8.0, bg);
        if let Some(bc) = border {
            p.stroke_round_rect(r, 8.0, bc, 1.0);
        }

        let icx = (r.x + s(11) + icon_w / 2) as f32;
        let icy = (r.y + r.h / 2) as f32;
        let isz = s(14) as f32;
        match action {
            HitAction::OpenKillOne => p.draw_icon_stop(icx, icy, isz, fg),
            HitAction::OpenKillTree => p.draw_icon_tree(icx, icy, isz, fg),
            HitAction::ToggleSuspend => p.draw_icon_pause(icx, icy, isz, fg),
            HitAction::ToggleFreeze => p.draw_icon_lock(icx, icy, isz, fg),
            _ => {}
        }

        let tx = r.x + s(11) + icon_w + s(6);
        p.draw_text(
            label,
            FRect::new(tx, r.y, lw + s(4), r.h),
            if style == 0 {
                d.fonts.ui_sm
            } else {
                d.fonts.ui_sm_bold
            },
            fg,
            TextAlign::Left,
        );
        if let Some(k) = kbd {
            let kfg = if style == 0 {
                t.text_tertiary
            } else {
                fg.with_alpha(205)
            };
            p.draw_text(
                k,
                FRect::new(tx + lw + s(6), r.y, kw, r.h),
                d.fonts.mono_xs,
                kfg,
                TextAlign::Left,
            );
        }
        hits.push(HitBox { rect: r, action });
        *right_x -= s(8);
    };

    let hover = d.hover_action;
    draw_pill_btn(
        &mut ax,
        tr("结束进程", "End Task"),
        Some("Del"),
        HitAction::OpenKillOne,
        1,
        &mut d.hits,
        hover,
    );
    draw_pill_btn(
        &mut ax,
        tr("结束进程树", "End Tree"),
        None,
        HitAction::OpenKillTree,
        0,
        &mut d.hits,
        hover,
    );
    draw_pill_btn(
        &mut ax,
        tr("挂起 / 恢复", "Suspend"),
        Some("Ctrl+P"),
        HitAction::ToggleSuspend,
        0,
        &mut d.hits,
        hover,
    );
    let frozen = d.vm.is_order_frozen();
    draw_pill_btn(
        &mut ax,
        if frozen {
            tr("已锁定行序", "Frozen")
        } else {
            tr("锁定行序", "Freeze")
        },
        Some("F"),
        HitAction::ToggleFreeze,
        if frozen { 2 } else { 0 },
        &mut d.hits,
        hover,
    );

    // Command bar bottom hairline
    let body_top = cmd_y + cmd_h;
    p.fill_rect(FRect::new(0, body_top, main_w, 1), t.border_hairline);

    // ── 3. Telemetry Summary Cards Strip (4 Apple cards inside main_w) ──
    let pad = s(16);
    let cards_y = body_top + 1 + s(12);
    let cards_h = s(84);
    let card_gap = s(10);
    let cards_total_w = (main_w - pad * 2).max(200);
    let card_w = (cards_total_w - card_gap * 3) / 4;

    let snap = d.vm.snapshot().cloned();
    let total_cpu = snap.as_ref().and_then(|sn| sn.total_cpu_percent);
    let total_io = snap.as_ref().and_then(|sn| sn.total_io_bps);
    let (mem_used, mem_total, mem_pct, logical_cpus) = snap
        .as_ref()
        .map(|sn| {
            (
                sn.mem_used_bytes,
                sn.mem_total_bytes,
                sn.mem_load_percent,
                sn.logical_cpus,
            )
        })
        .unwrap_or((0, 0, 0, 1));

    // Card 1: Total CPU + Sparkline
    let c1 = FRect::new(pad, cards_y, card_w, cards_h);
    p.fill_round_rect(c1, 12.0, t.bg_surface);
    p.stroke_round_rect(c1, 12.0, t.border_hairline, 1.0);
    let cpu_val_str = format_cpu(total_cpu);
    let cpu_hot = total_cpu.unwrap_or(0.0) >= 50.0;
    let cpu_accent = if cpu_hot {
        t.accent_red
    } else if total_cpu.unwrap_or(0.0) >= 25.0 {
        t.accent_amber
    } else {
        t.accent_blue
    };
    let zh = is_zh();
    p.draw_text(
        tr("总 CPU 占用", "Total CPU"),
        FRect::new(c1.x + s(14), c1.y + s(10), c1.w - s(28), s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &cpu_val_str,
        FRect::new(c1.x + s(14), c1.y + s(29), c1.w - s(96), s(26)),
        d.fonts.metric_big,
        if cpu_hot {
            t.accent_red
        } else {
            t.text_primary
        },
        TextAlign::Left,
    );
    let cpu_sub = if zh {
        format!(
            "{logical_cpus} 逻辑核 · {}",
            if cpu_hot {
                "高负载告警"
            } else {
                "运行平稳"
            }
        )
    } else {
        format!(
            "{logical_cpus} logical cores · {}",
            if cpu_hot { "High load" } else { "Steady" }
        )
    };
    p.draw_text(
        &cpu_sub,
        FRect::new(c1.x + s(14), c1.y + s(58), c1.w - s(28), s(16)),
        d.fonts.ui_xs,
        t.text_tertiary,
        TextAlign::Left,
    );
    let hist: Vec<f32> = d.cpu_history.iter().copied().collect();
    p.draw_sparkline(
        FRect::new(c1.x + c1.w - s(88), c1.y + s(32), s(74), s(24)),
        &hist,
        cpu_accent,
    );

    // Card 2: Memory Usage + Gauge Bar
    let c2 = FRect::new(c1.x + card_w + card_gap, cards_y, card_w, cards_h);
    p.fill_round_rect(c2, 12.0, t.bg_surface);
    p.stroke_round_rect(c2, 12.0, t.border_hairline, 1.0);
    p.draw_text(
        tr("内存占用", "Memory Usage"),
        FRect::new(c2.x + s(14), c2.y + s(10), c2.w - s(28), s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    let mem_str = if mem_total > 0 {
        format_bytes(mem_used)
    } else {
        "—".to_string()
    };
    p.draw_text(
        &mem_str,
        FRect::new(c2.x + s(14), c2.y + s(29), c2.w - s(92), s(26)),
        d.fonts.metric_big,
        t.text_primary,
        TextAlign::Left,
    );
    let mem_sub = if mem_total > 0 {
        if zh {
            format!("物理内存 {}", format_bytes(mem_total))
        } else {
            format!("Total RAM {}", format_bytes(mem_total))
        }
    } else {
        tr("正在读取…", "Reading...").to_string()
    };
    p.draw_text(
        &mem_sub,
        FRect::new(c2.x + s(14), c2.y + s(58), c2.w - s(28), s(16)),
        d.fonts.ui_xs,
        t.text_tertiary,
        TextAlign::Left,
    );
    let gauge_w = s(64);
    let gauge_x = c2.x + c2.w - gauge_w - s(14);
    p.draw_text(
        &format!("{mem_pct}%"),
        FRect::new(gauge_x, c2.y + s(26), gauge_w, s(15)),
        d.fonts.mono_xs,
        t.text_secondary,
        TextAlign::Right,
    );
    p.fill_round_rect(
        FRect::new(gauge_x, c2.y + s(45), gauge_w, s(6)),
        3.0,
        t.bg_subtle,
    );
    let mem_fill_w = ((gauge_w as f32) * (mem_pct.min(100) as f32 / 100.0)).round() as i32;
    let mem_color = if mem_pct >= 85 {
        t.accent_red
    } else if mem_pct >= 70 {
        t.accent_amber
    } else {
        t.accent_blue
    };
    if mem_fill_w > 0 {
        p.fill_round_rect(
            FRect::new(gauge_x, c2.y + s(45), mem_fill_w.max(4), s(6)),
            3.0,
            mem_color,
        );
    }

    // Card 3: Process I/O Throughput
    let c3 = FRect::new(c2.x + card_w + card_gap, cards_y, card_w, cards_h);
    p.fill_round_rect(c3, 12.0, t.bg_surface);
    p.stroke_round_rect(c3, 12.0, t.border_hairline, 1.0);
    p.draw_text(
        tr("进程 I/O 吞吐", "Process I/O"),
        FRect::new(c3.x + s(14), c3.y + s(10), c3.w - s(28), s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &format_rate(total_io),
        FRect::new(c3.x + s(14), c3.y + s(29), c3.w - s(28), s(26)),
        d.fonts.metric_big,
        t.text_primary,
        TextAlign::Left,
    );
    p.draw_text(
        tr("文件 · 网络 · 设备合计", "File · Network · Device"),
        FRect::new(c3.x + s(14), c3.y + s(58), c3.w - s(28), s(16)),
        d.fonts.ui_xs,
        t.text_tertiary,
        TextAlign::Left,
    );

    // Card 4: Rescue Engine Health
    let c4_w = (pad + cards_total_w) - (c3.x + card_w + card_gap);
    let c4 = FRect::new(c3.x + card_w + card_gap, cards_y, c4_w, cards_h);
    let (age_secs, age_str, dur_ms, snap_err) = match snap.as_ref() {
        Some(sn) => {
            let age = sn.age(now);
            (
                age.as_secs_f64(),
                format_age(age),
                (sn.sample_duration_us as f64) / 1000.0,
                sn.last_error.is_some(),
            )
        }
        None => (0.0, tr("初始化…", "Starting...").to_string(), 0.0, false),
    };
    let is_stalled = age_secs >= 2.5 || snap_err;
    if is_stalled {
        p.fill_round_rect(c4, 12.0, t.bg_row_amber);
        p.stroke_round_rect(c4, 12.0, t.accent_amber.with_alpha(150), 1.2);
        p.draw_text(
            tr("采样引擎（停顿/阻塞中）", "Sampler Stalled"),
            FRect::new(c4.x + s(14), c4.y + s(10), c4.w - s(28), s(16)),
            d.fonts.ui_xs_bold,
            t.accent_amber,
            TextAlign::Left,
        );
        p.draw_text(
            &age_str,
            FRect::new(c4.x + s(14), c4.y + s(29), c4.w - s(28), s(26)),
            d.fonts.metric_big,
            t.accent_amber,
            TextAlign::Left,
        );
        p.draw_text(
            tr(
                "UI 与结束进程不受阻塞",
                "UI and termination remain responsive",
            ),
            FRect::new(c4.x + s(14), c4.y + s(58), c4.w - s(28), s(16)),
            d.fonts.ui_xs,
            t.text_secondary,
            TextAlign::Left,
        );
    } else {
        p.fill_round_rect(c4, 12.0, t.bg_surface);
        p.stroke_round_rect(c4, 12.0, t.border_hairline, 1.0);
        p.draw_text(
            tr("急救快照健康度", "Snapshot Freshness"),
            FRect::new(c4.x + s(14), c4.y + s(10), c4.w - s(28), s(16)),
            d.fonts.ui_xs_bold,
            t.text_secondary,
            TextAlign::Left,
        );
        p.draw_text(
            &age_str,
            FRect::new(c4.x + s(14), c4.y + s(29), c4.w - s(36), s(26)),
            d.fonts.metric_big,
            t.accent_green,
            TextAlign::Left,
        );
        let sub = match d.last_summon_ms {
            Some(ms) if zh => format!("采样 {dur_ms:.1} ms · 唤出 {ms:.1} ms"),
            Some(ms) => format!("Sample {dur_ms:.1} ms · Open {ms:.1} ms"),
            None if zh => format!("采样 {dur_ms:.1} ms · 热键就绪"),
            None => format!("Sample {dur_ms:.1} ms · Hotkey ready"),
        };
        p.draw_text(
            &sub,
            FRect::new(c4.x + s(14), c4.y + s(58), c4.w - s(28), s(16)),
            d.fonts.ui_xs,
            t.text_tertiary,
            TextAlign::Left,
        );
        p.fill_circle(
            (c4.x + c4.w - s(20)) as f32,
            (c4.y + s(42)) as f32,
            s(4) as f32,
            t.accent_green,
        );
    }

    // ── 4. Apple Inset Virtual Process Table Card ──
    let footer_h = s(34);
    let table_y = cards_y + cards_h + s(12);
    let table_h = (h - footer_h - 1 - table_y - s(12)).max(s(120));
    let table_r = FRect::new(pad, table_y, cards_total_w, table_h);
    p.fill_round_rect(table_r, 12.0, t.bg_surface);
    p.stroke_round_rect(table_r, 12.0, t.border_hairline, 1.0);

    // Table column layout
    let row_pad_x = s(18);
    let sb_reserve = s(12);
    let col_gap = s(10);
    let col_io_w = s(114);
    let col_ws_w = s(104);
    let col_priv_w = s(104);
    let col_cpu_w = s(142);
    let col_pid_w = s(74);
    let fixed_sum = col_pid_w + col_cpu_w + col_priv_w + col_ws_w + col_io_w + col_gap * 5;
    let inner_w = (table_r.w - row_pad_x * 2 - sb_reserve).max(s(300));
    let col_name_w = (inner_w - fixed_sum).max(s(140));

    let x_name = table_r.x + row_pad_x;
    let x_pid = x_name + col_name_w + col_gap;
    let x_cpu = x_pid + col_pid_w + col_gap;
    let x_priv = x_cpu + col_cpu_w + col_gap;
    let x_ws = x_priv + col_priv_w + col_gap;
    let x_io = x_ws + col_ws_w + col_gap;

    // Header row (34px)
    let hdr_h = s(34);
    let hdr_y = table_r.y + s(2);
    let sort_col = d.vm.sort_col();
    let sort_dir = d.vm.sort_dir();
    let arrow = match sort_dir {
        SortDir::Desc => " ▼",
        SortDir::Asc => " ▲",
    };
    let name_hdr = if d.vm.is_workspace_mode() {
        tr("进程名称 · 工作区分组", "Process · Grouped by Workspace")
    } else {
        tr("进程名称", "Process")
    };
    let header_cols: [(SortColumn, &str, i32, i32, TextAlign); 6] = [
        (
            SortColumn::Name,
            name_hdr,
            x_name,
            col_name_w,
            TextAlign::Left,
        ),
        (SortColumn::Pid, "PID", x_pid, col_pid_w, TextAlign::Right),
        (SortColumn::Cpu, "CPU", x_cpu, col_cpu_w, TextAlign::Right),
        (
            SortColumn::PrivateCommit,
            tr("私有提交", "Private"),
            x_priv,
            col_priv_w,
            TextAlign::Right,
        ),
        (
            SortColumn::WorkingSet,
            tr("工作集", "Working Set"),
            x_ws,
            col_ws_w,
            TextAlign::Right,
        ),
        (
            SortColumn::IoRate,
            tr("I/O 速率", "I/O Rate"),
            x_io,
            col_io_w,
            TextAlign::Right,
        ),
    ];
    for (col, base_lbl, cx, cw, align) in header_cols {
        let is_sorted = sort_col == col;
        let lbl = if is_sorted {
            format!("{base_lbl}{arrow}")
        } else {
            base_lbl.to_string()
        };
        let hr = FRect::new(cx, hdr_y, cw, hdr_h);
        p.draw_text(
            &lbl,
            hr,
            if is_sorted {
                d.fonts.ui_xs_bold
            } else {
                d.fonts.ui_xs
            },
            if is_sorted {
                t.accent_blue
            } else {
                t.text_secondary
            },
            align,
        );
        d.hits.push(HitBox {
            rect: hr,
            action: HitAction::Sort(col),
        });
    }

    let list_top = hdr_y + hdr_h;
    p.fill_rect(
        FRect::new(table_r.x + 1, list_top, table_r.w - 2, 1),
        t.border_hairline,
    );

    // Virtual Rows Area
    let rows_y = list_top + s(5);
    let rows_h = (table_r.y + table_r.h - rows_y - s(6)).max(s(40));
    d.list_area_rect = FRect::new(table_r.x, rows_y, table_r.w, rows_h);

    let row_h = s(40);
    let row_gap = s(2);
    let stride = row_h + row_gap;
    let vis_cap = ((rows_h + row_gap) / stride).max(1) as usize;
    d.visible_rows_cap = vis_cap;
    clamp_scroll(d);

    let total_rows = d.vm.row_count();
    let sel_key = d.vm.selected_key();
    let end_row = (d.scroll_row + vis_cap).min(total_rows);

    p.set_clip(FRect::new(table_r.x + 2, rows_y, table_r.w - 4, rows_h));

    for idx in d.scroll_row..end_row {
        let ry = rows_y + ((idx - d.scroll_row) as i32) * stride;
        let row_r = FRect::new(table_r.x + s(6), ry, table_r.w - s(12) - sb_reserve, row_h);
        let Some(disp_row) = d.vm.row_at(idx).cloned() else {
            continue;
        };
        let key = disp_row.key();
        let is_selected = sel_key == Some(key);
        let is_hovered = d.hover_action == Some(HitAction::Row(idx));
        let is_tombstone = disp_row.is_tombstone();
        let is_suspended = d.vm.is_suspended(key);
        let is_pending = d.vm.is_pending_kill(key);

        let metrics = match &disp_row {
            DisplayRow::Live(k) => snap.as_ref().and_then(|sn| sn.get(*k)),
            DisplayRow::Tombstone(_) => None,
        };
        let cpu_opt = metrics.and_then(|m| m.cpu_percent);
        let is_high_cpu = cpu_opt.unwrap_or(0.0) >= 50.0;

        // Row background pill
        if is_selected {
            p.fill_round_rect(row_r, 8.0, t.bg_row_selected);
            p.stroke_round_rect(row_r, 8.0, t.accent_blue.with_alpha(120), 1.0);
        } else if is_pending {
            p.fill_round_rect(row_r, 8.0, t.bg_row_danger);
        } else if is_suspended {
            p.fill_round_rect(row_r, 8.0, t.bg_row_amber.with_alpha(190));
        } else if is_tombstone {
            p.fill_round_rect(row_r, 8.0, t.bg_row_tombstone);
        } else if is_hovered {
            p.fill_round_rect(row_r, 8.0, t.bg_row_hover);
        }

        // Process icon squircle
        let icon_sz = s(24);
        let icon_r = FRect::new(x_name, ry + (row_h - icon_sz) / 2, icon_sz, icon_sz);
        p.fill_round_rect(
            icon_r,
            6.0,
            t.bg_subtle.with_alpha(if is_tombstone { 150 } else { 255 }),
        );
        let (proc_name, proc_lower, priv_b, ws_b, io_opt) = match (&disp_row, metrics) {
            (DisplayRow::Live(_), Some(m)) => (
                m.name.as_str(),
                m.name_lower.as_str(),
                m.private_commit_bytes,
                m.working_set_bytes,
                m.io_bps,
            ),
            (DisplayRow::Tombstone(tb), _) => (
                tb.name.as_str(),
                "",
                tb.last_private_commit_bytes,
                tb.last_working_set_bytes,
                None,
            ),
            _ => ("", "", 0, 0, None),
        };
        let glyph_color = if is_tombstone {
            t.text_tertiary
        } else if is_high_cpu || is_pending {
            t.accent_red
        } else if is_suspended {
            t.accent_amber
        } else {
            t.accent_blue
        };
        p.draw_process_glyph(
            icon_r.x as f32 + icon_r.w as f32 * 0.5,
            icon_r.y as f32 + icon_r.h as f32 * 0.5,
            s(14) as f32,
            proc_lower,
            glyph_color,
        );

        // Determine semantic status pill (quiet monochrome workspace tag when Workspace Mode is active)
        let ws_badge_owned: Option<String> = if d.vm.is_workspace_mode() {
            d.vm.workspace_tag(key).and_then(|(_, ws)| ws.clone())
        } else {
            None
        };
        let pill_spec: Option<(&str, Color, Color)> = if is_pending {
            Some((tr("结束中…", "Stopping..."), t.pill_high_bg, t.pill_high_fg))
        } else if is_tombstone {
            Some((tr("已退出", "Exited"), t.pill_exit_bg, t.pill_exit_fg))
        } else if is_suspended {
            Some((tr("已挂起", "Suspended"), t.pill_susp_bg, t.pill_susp_fg))
        } else if is_high_cpu {
            Some((tr("高占用", "High CPU"), t.pill_high_bg, t.pill_high_fg))
        } else if let Some(ref wlbl) = ws_badge_owned {
            Some((wlbl.as_str(), t.pill_ai_bg, t.pill_ai_fg))
        } else if cpu_opt.is_none() {
            Some((tr("首次采样", "Warming"), t.pill_fresh_bg, t.pill_fresh_fg))
        } else {
            None
        };

        let name_x = icon_r.x + icon_r.w + s(10);
        let name_font = if is_selected || is_high_cpu {
            d.fonts.ui_med
        } else {
            d.fonts.ui_reg
        };
        let (nw_raw, _) = p.measure_text(proc_name, name_font);
        let pill_space = pill_spec
            .map(|(lbl, _, _)| p.measure_text(lbl, d.fonts.ui_xs).0 + s(32))
            .unwrap_or(0);
        let max_name_w = (col_name_w - icon_sz - s(10) - pill_space).max(s(60));
        let draw_name_w = nw_raw.min(max_name_w);

        p.draw_text(
            proc_name,
            FRect::new(name_x, ry, draw_name_w + s(4), row_h),
            name_font,
            if is_tombstone {
                t.text_tertiary
            } else {
                t.text_primary
            },
            TextAlign::Left,
        );

        if let Some((plbl, pbg, pfg)) = pill_spec {
            let (plw, _) = p.measure_text(plbl, d.fonts.ui_xs);
            let pw = plw + s(22);
            let ph = s(20);
            let px = name_x + draw_name_w + s(9);
            let py = ry + (row_h - ph) / 2;
            if px + pw <= x_name + col_name_w {
                let pr = FRect::new(px, py, pw, ph);
                p.fill_round_rect(pr, 999.0, pbg);
                p.fill_circle((px + s(9)) as f32, (py + ph / 2) as f32, s(3) as f32, pfg);
                p.draw_text(
                    plbl,
                    FRect::new(px + s(15), py, plw + s(4), ph),
                    d.fonts.ui_xs,
                    pfg,
                    TextAlign::Left,
                );
            }
        }

        // PID column
        p.draw_text(
            &key.pid.to_string(),
            FRect::new(x_pid, ry, col_pid_w, row_h),
            d.fonts.mono_sm,
            if is_tombstone {
                t.text_tertiary
            } else {
                t.text_secondary
            },
            TextAlign::Right,
        );

        // CPU inline heat bar + tabular percentage
        let cpu_txt_w = s(58);
        let bar_w = s(56);
        let bar_h = s(5);
        let bar_x = x_cpu + col_cpu_w - cpu_txt_w - s(10) - bar_w;
        let bar_y = ry + (row_h - bar_h) / 2;
        if let Some(pct) = cpu_opt {
            p.fill_round_rect(FRect::new(bar_x, bar_y, bar_w, bar_h), 3.0, t.bg_subtle);
            let fw = ((bar_w as f32) * (pct.clamp(0.0, 100.0) / 100.0)).round() as i32;
            let bar_col = if pct >= 50.0 {
                t.accent_red
            } else if pct >= 15.0 {
                t.accent_amber
            } else {
                t.accent_blue
            };
            if fw > 0 {
                p.fill_round_rect(FRect::new(bar_x, bar_y, fw.max(3), bar_h), 3.0, bar_col);
            }
        }
        p.draw_text(
            &format_cpu(cpu_opt),
            FRect::new(x_cpu + col_cpu_w - cpu_txt_w, ry, cpu_txt_w, row_h),
            if is_high_cpu {
                d.fonts.mono_sm_bold
            } else {
                d.fonts.mono_sm
            },
            if is_high_cpu {
                t.accent_red
            } else if is_tombstone {
                t.text_tertiary
            } else {
                t.text_primary
            },
            TextAlign::Right,
        );

        // Private Commit
        let priv_str = format_bytes(priv_b);
        p.draw_text(
            &priv_str,
            FRect::new(x_priv, ry, col_priv_w, row_h),
            if priv_b >= 1024 * 1024 * 1024 {
                d.fonts.mono_sm_bold
            } else {
                d.fonts.mono_sm
            },
            if is_tombstone {
                t.text_tertiary
            } else {
                t.text_primary
            },
            TextAlign::Right,
        );

        // Working Set
        p.draw_text(
            &format_bytes(ws_b),
            FRect::new(x_ws, ry, col_ws_w, row_h),
            d.fonts.mono_sm,
            if is_tombstone {
                t.text_tertiary
            } else {
                t.text_secondary
            },
            TextAlign::Right,
        );

        // I/O Rate
        let io_hot = io_opt.unwrap_or(0) >= 10 * 1024 * 1024;
        p.draw_text(
            &format_rate(io_opt),
            FRect::new(x_io, ry, col_io_w, row_h),
            if io_hot {
                d.fonts.mono_sm_bold
            } else {
                d.fonts.mono_sm
            },
            if is_tombstone {
                t.text_tertiary
            } else if io_hot {
                t.text_primary
            } else {
                t.text_secondary
            },
            TextAlign::Right,
        );

        d.hits.push(HitBox {
            rect: row_r,
            action: HitAction::Row(idx),
        });
    }

    p.reset_clip();

    // Sleek Apple overlay scrollbar thumb
    if total_rows > vis_cap {
        let sb_w = s(6);
        let track = FRect::new(
            table_r.x + table_r.w - sb_w - s(4),
            rows_y + s(2),
            sb_w,
            rows_h - s(4),
        );
        let max_scroll = total_rows - vis_cap;
        let thumb_h = ((track.h as f32) * (vis_cap as f32 / total_rows as f32))
            .round()
            .max(s(28) as f32) as i32;
        let thumb_travel = (track.h - thumb_h).max(1);
        let thumb_y = track.y
            + ((d.scroll_row as f32 / max_scroll as f32) * thumb_travel as f32).round() as i32;
        let thumb = FRect::new(track.x, thumb_y, sb_w, thumb_h);
        let sb_col = if d.dragging_scrollbar || d.hover_action == Some(HitAction::ScrollbarTrack) {
            t.scrollbar_thumb_hover
        } else {
            t.scrollbar_thumb
        };
        p.fill_round_rect(thumb, 3.0, sb_col);
        d.scrollbar = Some(ScrollbarGeom {
            track,
            thumb,
            max_scroll,
        });
        d.hits.push(HitBox {
            rect: FRect::new(track.x - s(4), track.y, sb_w + s(8), track.h),
            action: HitAction::ScrollbarTrack,
        });
    }

    // ── 4.5 Collapsible Right AI Process Advisor Drawer ──
    if d.ai.drawer_open && drawer_w > 0 {
        let drawer_r = FRect::new(main_w, tb_h + 1, w - main_w, h - footer_h - 1 - (tb_h + 1));
        let cur_sel = d.vm.selected_key();
        let hover = d.hover_action;
        paint_ai_drawer(
            p,
            &mut d.ai,
            &d.fonts,
            t,
            dpi,
            drawer_r,
            cur_sel,
            hover,
            &mut d.hits,
        );
    }

    // ── 5. Minimal Apple Status Footer (34px) ──
    let foot_y = h - footer_h;
    p.fill_rect(FRect::new(0, foot_y - 1, w, 1), t.border_hairline);
    p.fill_rect(FRect::new(0, foot_y, w, footer_h), t.bg_toolbar);

    let dot_col = if is_stalled {
        t.accent_amber
    } else {
        t.accent_green
    };
    p.fill_circle(
        s(22) as f32,
        (foot_y + footer_h / 2) as f32,
        s(3) as f32 + 0.5,
        dot_col,
    );

    let left_text = match d.vm.selected_target() {
        Some(sel) if !sel.is_exited => {
            if zh {
                format!(
                    "已选中 {} (PID {} · 创建于 {})  |  {}",
                    sel.name,
                    sel.key.pid,
                    format_filetime_local(sel.key.create_time),
                    d.status_message
                )
            } else {
                format!(
                    "Selected {} (PID {} · Started {})  |  {}",
                    sel.name,
                    sel.key.pid,
                    format_filetime_local(sel.key.create_time),
                    d.status_message
                )
            }
        }
        _ => {
            if zh {
                format!("共 {total_rows} 进程  |  {}", d.status_message)
            } else {
                format!("{total_rows} processes  |  {}", d.status_message)
            }
        }
    };
    let right_hints = tr(
        "A AI 顾问 · W 工作区 · Tab 悬浮 · F 锁序 · Del 结束 · Esc 托盘",
        "A AI · W Workspace · Tab HUD · F Freeze · Del Stop · Esc Tray",
    );
    let (rh_w, _) = p.measure_text(right_hints, d.fonts.ui_xs);
    let left_w = (w - s(34) - rh_w - s(32)).max(s(120));
    p.draw_text(
        &left_text,
        FRect::new(s(34), foot_y, left_w, footer_h),
        d.fonts.ui_xs,
        t.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        right_hints,
        FRect::new(w - rh_w - s(18), foot_y, rh_w + s(4), footer_h),
        d.fonts.ui_xs,
        t.text_tertiary,
        TextAlign::Right,
    );
}

fn paint_spotlight_hud(p: &Painter, d: &mut AppData, t: &Theme, w: i32, h: i32) {
    let dpi = d.dpi;
    let s = |v: i32| scale(v, dpi);
    let now = Instant::now();

    p.fill_rect(FRect::new(0, 0, w, h), t.bg_window);

    // ── 1. Spotlight Search Header (56px) ──
    let hdr_h = s(56);
    d.titlebar_height = hdr_h;
    p.fill_rect(FRect::new(0, 0, w, hdr_h), t.bg_toolbar);

    let brand_r = FRect::new(s(18), (hdr_h - s(28)) / 2, s(28), s(28));
    p.draw_brand_icon(brand_r);

    // Right controls: freshness chip + expand + theme + close
    let btn_sz = s(26);
    let btn_y = (hdr_h - btn_sz) / 2;
    let mut rx = w - s(12);

    // Close
    rx -= btn_sz;
    let close_r = FRect::new(rx, btn_y, btn_sz, btn_sz);
    let c_hov = d.hover_action == Some(HitAction::WinClose);
    if c_hov {
        p.fill_round_rect(close_r, 7.0, t.accent_red);
    }
    p.draw_icon_win_close(
        close_r.x as f32 + close_r.w as f32 * 0.5,
        close_r.y as f32 + close_r.h as f32 * 0.5,
        if c_hov {
            t.text_on_accent
        } else {
            t.text_secondary
        },
    );
    d.hits.push(HitBox {
        rect: close_r,
        action: HitAction::WinClose,
    });
    rx -= s(4);

    // Theme toggle
    rx -= btn_sz;
    let theme_r = FRect::new(rx, btn_y, btn_sz, btn_sz);
    if d.hover_action == Some(HitAction::ToggleTheme) {
        p.fill_round_rect(theme_r, 7.0, t.bg_subtle);
    }
    p.draw_icon_theme(
        theme_r.x as f32 + theme_r.w as f32 * 0.5,
        theme_r.y as f32 + theme_r.h as f32 * 0.5,
        s(14) as f32,
        d.theme_mode == ThemeMode::Dark,
        t.text_secondary,
    );
    d.hits.push(HitBox {
        rect: theme_r,
        action: HitAction::ToggleTheme,
    });
    rx -= s(4);

    // Expand to full window button
    rx -= btn_sz;
    let exp_r = FRect::new(rx, btn_y, btn_sz, btn_sz);
    if d.hover_action == Some(HitAction::ToggleHud) {
        p.fill_round_rect(exp_r, 7.0, t.bg_subtle);
    }
    p.draw_icon_hud_toggle(
        exp_r.x as f32 + exp_r.w as f32 * 0.5,
        exp_r.y as f32 + exp_r.h as f32 * 0.5,
        s(14) as f32,
        true,
        t.text_secondary,
    );
    d.hits.push(HitBox {
        rect: exp_r,
        action: HitAction::ToggleHud,
    });
    rx -= s(8);

    // Freshness chip
    let snap = d.vm.snapshot().cloned();
    let (age_secs, age_str) = match snap.as_ref() {
        Some(sn) => {
            let a = sn.age(now);
            (a.as_secs_f64(), format_age(a))
        }
        None => (0.0, "初始化".to_string()),
    };
    let is_stalled = age_secs >= 2.5;
    let chip_txt = match d.last_summon_ms {
        Some(ms) => format!("{age_str} · {ms:.1}ms"),
        None => age_str,
    };
    let (ctw, _) = p.measure_text(&chip_txt, d.fonts.ui_xs_bold);
    let chip_w = ctw + s(30);
    let chip_h = s(24);
    rx -= chip_w;
    let chip_r = FRect::new(rx, (hdr_h - chip_h) / 2, chip_w, chip_h);
    p.fill_round_rect(
        chip_r,
        999.0,
        if is_stalled {
            t.bg_row_amber
        } else {
            t.bg_subtle
        },
    );
    p.fill_circle(
        (chip_r.x + s(11)) as f32,
        (chip_r.y + chip_h / 2) as f32,
        s(3) as f32,
        if is_stalled {
            t.accent_amber
        } else {
            t.accent_green
        },
    );
    p.draw_text(
        &chip_txt,
        FRect::new(chip_r.x + s(20), chip_r.y, ctw + s(6), chip_h),
        d.fonts.ui_xs_bold,
        if is_stalled {
            t.accent_amber
        } else {
            t.text_primary
        },
        TextAlign::Left,
    );

    // Spotlight search placeholder & clickable hit-box
    let spot_input_x = brand_r.x + brand_r.w + s(12);
    let spot_input_w = (chip_r.x - spot_input_x - s(10)).max(s(80));
    let spot_input_r = FRect::new(spot_input_x, s(10), spot_input_w, hdr_h - s(20));
    if !d.search_focused && d.vm.filter_text().is_empty() {
        p.draw_text(
            tr(
                "搜索进程名或 PID，回车/Del 结束…",
                "Filter by name or PID, Enter/Del to stop...",
            ),
            spot_input_r,
            d.fonts.ui_lg,
            t.text_tertiary,
            TextAlign::Left,
        );
    }
    d.hits.push(HitBox {
        rect: spot_input_r,
        action: HitAction::FocusSearch,
    });

    p.fill_rect(FRect::new(0, hdr_h, w, 1), t.border_hairline);

    // ── 2. Top Hogs List ──
    let sec_y = hdr_h + s(10);
    let sec_lbl = if is_zh() {
        format!(
            "TOP 资源占用（按 {} 排序 · {}）",
            d.vm.sort_col().label(),
            if d.vm.is_order_frozen() {
                "已锁定行序"
            } else {
                "实时排序"
            }
        )
    } else {
        format!(
            "TOP PROCESSES (BY {} · {})",
            d.vm.sort_col().label().to_uppercase(),
            if d.vm.is_order_frozen() {
                "FROZEN"
            } else {
                "LIVE"
            }
        )
    };
    p.draw_text(
        &sec_lbl,
        FRect::new(s(20), sec_y, w - s(40), s(18)),
        d.fonts.ui_xs_bold,
        t.text_tertiary,
        TextAlign::Left,
    );

    let foot_h = s(44);
    let explain_h = if d.ai.hud_explain_open { s(74) } else { 0 };
    let rows_y = sec_y + s(24);
    let rows_h = (h - foot_h - 1 - explain_h - rows_y - s(8)).max(s(46));
    d.list_area_rect = FRect::new(0, rows_y, w, rows_h);

    let row_h = s(44);
    let row_gap = s(4);
    let stride = row_h + row_gap;
    let vis_cap = ((rows_h + row_gap) / stride).max(1) as usize;
    d.visible_rows_cap = vis_cap;
    clamp_scroll(d);

    let total_rows = d.vm.row_count();
    let sel_key = d.vm.selected_key();
    let end_row = (d.scroll_row + vis_cap).min(total_rows);

    p.set_clip(FRect::new(s(8), rows_y, w - s(16), rows_h));

    for idx in d.scroll_row..end_row {
        let ry = rows_y + ((idx - d.scroll_row) as i32) * stride;
        let row_r = FRect::new(s(12), ry, w - s(24), row_h);
        let Some(disp_row) = d.vm.row_at(idx).cloned() else {
            continue;
        };
        let key = disp_row.key();
        let is_selected = sel_key == Some(key);
        let is_hovered = d.hover_action == Some(HitAction::Row(idx));
        let is_tombstone = disp_row.is_tombstone();
        let is_suspended = d.vm.is_suspended(key);
        let metrics = match &disp_row {
            DisplayRow::Live(k) => snap.as_ref().and_then(|sn| sn.get(*k)),
            DisplayRow::Tombstone(_) => None,
        };
        let cpu_opt = metrics.and_then(|m| m.cpu_percent);
        let is_high = cpu_opt.unwrap_or(0.0) >= 50.0;

        if is_selected {
            p.fill_round_rect(row_r, 10.0, t.bg_row_selected);
            p.stroke_round_rect(row_r, 10.0, t.accent_blue.with_alpha(135), 1.0);
        } else if is_hovered {
            p.fill_round_rect(row_r, 10.0, t.bg_row_hover);
        }

        let (name, priv_b, io_opt) = match (&disp_row, metrics) {
            (DisplayRow::Live(_), Some(m)) => (m.name.as_str(), m.private_commit_bytes, m.io_bps),
            (DisplayRow::Tombstone(tb), _) => {
                (tb.name.as_str(), tb.last_private_commit_bytes, None)
            }
            _ => ("", 0, None),
        };

        let left_x = row_r.x + s(12);
        let name_font = if is_selected {
            d.fonts.ui_med
        } else {
            d.fonts.ui_reg
        };
        let (nw, _) = p.measure_text(name, name_font);
        let draw_nw = nw.min(s(220));
        p.draw_text(
            name,
            FRect::new(left_x, ry, draw_nw + s(4), row_h),
            name_font,
            if is_tombstone {
                t.text_tertiary
            } else {
                t.text_primary
            },
            TextAlign::Left,
        );

        let pid_str = format!("PID {}", key.pid);
        let (pw, _) = p.measure_text(&pid_str, d.fonts.mono_xs);
        let pid_x = left_x + draw_nw + s(10);
        p.draw_text(
            &pid_str,
            FRect::new(pid_x, ry, pw + s(4), row_h),
            d.fonts.mono_xs,
            t.text_secondary,
            TextAlign::Left,
        );

        let badge = if is_tombstone {
            Some(("已退出", t.pill_exit_bg, t.pill_exit_fg))
        } else if is_suspended {
            Some(("已挂起", t.pill_susp_bg, t.pill_susp_fg))
        } else if is_high {
            Some(("高占用", t.pill_high_bg, t.pill_high_fg))
        } else {
            None
        };
        if let Some((bl, bbg, bfg)) = badge {
            let (bw, _) = p.measure_text(bl, d.fonts.ui_xs);
            let bx = pid_x + pw + s(10);
            let br = FRect::new(bx, ry + (row_h - s(20)) / 2, bw + s(20), s(20));
            p.fill_round_rect(br, 999.0, bbg);
            p.fill_circle(
                (bx + s(8)) as f32,
                (ry + row_h / 2) as f32,
                s(3) as f32,
                bfg,
            );
            p.draw_text(
                bl,
                FRect::new(bx + s(14), br.y, bw + s(4), br.h),
                d.fonts.ui_xs,
                bfg,
                TextAlign::Left,
            );
        }

        // Right metrics: CPU | Mem | I/O
        let io_w = s(88);
        let mem_w = s(82);
        let cpu_w = s(64);
        let mx = row_r.x + row_r.w - s(12);
        p.draw_text(
            &format_rate(io_opt),
            FRect::new(mx - io_w, ry, io_w, row_h),
            d.fonts.mono_sm,
            t.text_secondary,
            TextAlign::Right,
        );
        p.draw_text(
            &format_bytes(priv_b),
            FRect::new(mx - io_w - mem_w - s(10), ry, mem_w, row_h),
            d.fonts.mono_sm,
            t.text_secondary,
            TextAlign::Right,
        );
        p.draw_text(
            &format_cpu(cpu_opt),
            FRect::new(mx - io_w - mem_w - cpu_w - s(20), ry, cpu_w, row_h),
            d.fonts.mono_md,
            if is_high {
                t.accent_red
            } else {
                t.text_primary
            },
            TextAlign::Right,
        );

        d.hits.push(HitBox {
            rect: row_r,
            action: HitAction::Row(idx),
        });
    }
    p.reset_clip();

    // ── 2.5 Spotlight HUD `?` Inline Quick-Attribution Card ──
    if d.ai.hud_explain_open {
        let card_r = FRect::new(
            s(12),
            h - foot_h - 1 - explain_h + s(4),
            w - s(24),
            explain_h - s(10),
        );
        let hover = d.hover_action;
        paint_hud_explain_card(
            p,
            d.ai.selected_dossier.as_deref(),
            &d.fonts,
            t,
            dpi,
            card_r,
            hover,
            &mut d.hits,
        );
    }

    // ── 3. Spotlight Footer ──
    let fy = h - foot_h;
    p.fill_rect(FRect::new(0, fy - 1, w, 1), t.border_hairline);
    p.fill_rect(FRect::new(0, fy, w, foot_h), t.bg_toolbar);

    let kill_label = match d.vm.selected_target() {
        Some(sel) => {
            if is_zh() {
                format!("结束 {}  Del", sel.name)
            } else {
                format!("End {}  Del", sel.name)
            }
        }
        None => tr("结束进程  Del", "End Process  Del").to_string(),
    };
    let (klw, _) = p.measure_text(&kill_label, d.fonts.ui_xs_bold);
    let kb_w = (klw + s(24)).min(s(200));
    let kb_h = s(28);
    let kb_r = FRect::new(w - kb_w - s(14), fy + (foot_h - kb_h) / 2, kb_w, kb_h);
    let kbg = if d.hover_action == Some(HitAction::OpenKillOne) {
        t.accent_red_hover
    } else {
        t.accent_red
    };
    p.fill_round_rect(kb_r, 8.0, kbg);
    p.draw_text(
        &kill_label,
        kb_r,
        d.fonts.ui_xs_bold,
        t.text_on_accent,
        TextAlign::Center,
    );
    d.hits.push(HitBox {
        rect: kb_r,
        action: HitAction::OpenKillOne,
    });

    let ex_lbl = tr("解释 ?", "Explain ?");
    let (elw, _) = p.measure_text(ex_lbl, d.fonts.ui_xs_bold);
    let ex_w = elw + s(18);
    let ex_r = FRect::new(kb_r.x - ex_w - s(8), fy + (foot_h - kb_h) / 2, ex_w, kb_h);
    let ex_hov = d.hover_action == Some(HitAction::HudToggleExplain);
    let (ebg, efg) = if d.ai.hud_explain_open {
        (t.accent_indigo, t.text_on_accent)
    } else if ex_hov {
        (t.bg_hover, t.text_primary)
    } else {
        (t.bg_subtle, t.text_primary)
    };
    p.fill_round_rect(ex_r, 8.0, ebg);
    p.draw_text(ex_lbl, ex_r, d.fonts.ui_xs_bold, efg, TextAlign::Center);
    d.hits.push(HitBox {
        rect: ex_r,
        action: HitAction::HudToggleExplain,
    });

    p.draw_text(
        tr(
            "Tab 完整窗口 · ? 解释 · ↑↓ 选行 · F 锁序 · Ctrl+P 挂起",
            "Tab Full · ? Explain · Up/Down Select · F Freeze · Ctrl+P Pause",
        ),
        FRect::new(s(14), fy, (ex_r.x - s(22)).max(s(80)), foot_h),
        d.fonts.ui_xs,
        t.text_secondary,
        TextAlign::Left,
    );
}

fn paint_confirm_modal(
    p: &Painter,
    d: &mut AppData,
    t: &Theme,
    w: i32,
    h: i32,
    modal: &ConfirmModal,
) {
    let dpi = d.dpi;
    let s = |v: i32| scale(v, dpi);

    // Replace hit list so background controls cannot be accidentally clicked while modal is open.
    d.hits.clear();

    // Frosted dark backdrop
    p.fill_rect(FRect::new(0, 0, w, h), t.modal_backdrop);
    d.hits.push(HitBox {
        rect: FRect::new(0, 0, w, h),
        action: HitAction::ModalBackdrop,
    });

    let mw = s(506).min(w - s(36));
    let mh = s(312);
    let mx = (w - mw) / 2;
    let my = (h - mh) / 2;
    let mr = FRect::new(mx, my, mw, mh);

    // Soft elevation shadow rings + crisp Apple modal card
    p.fill_round_rect(
        FRect::new(mx - 2, my + 8, mw + 4, mh + 6),
        20.0,
        Color::rgba(
            0,
            0,
            0,
            if d.theme_mode == ThemeMode::Dark {
                110
            } else {
                42
            },
        ),
    );
    p.fill_round_rect(mr, 18.0, t.bg_surface);
    p.stroke_round_rect(mr, 18.0, t.border_strong, 1.0);

    // Prevent clicks inside card from dismissing modal
    d.hits.push(HitBox {
        rect: mr,
        action: HitAction::ScrollbarTrack, // harmless no-op inside card
    });

    // Header: Shield icon squircle + Title + Subtitle
    let pad = s(24);
    let icon_r = FRect::new(mx + pad, my + pad, s(44), s(44));
    p.fill_round_rect(icon_r, 12.0, t.bg_row_danger);
    p.draw_icon_shield_alert(
        icon_r.x as f32 + icon_r.w as f32 * 0.5,
        icon_r.y as f32 + icon_r.h as f32 * 0.5,
        s(24) as f32,
        t.accent_red,
    );

    let tx = icon_r.x + icon_r.w + s(14);
    let tw = mw - pad * 2 - s(44) - s(14);
    let zh = is_zh();
    let title = if modal.default_tree {
        if zh {
            format!(
                "确认结束进程树 “{}”（共 {} 个）？",
                modal.target.name,
                modal.tree_targets.len()
            )
        } else {
            format!(
                "End process tree \"{}\" ({} processes)?",
                modal.target.name,
                modal.tree_targets.len()
            )
        }
    } else if zh {
        format!("确认结束 “{}” ？", modal.target.name)
    } else {
        format!("End process \"{}\"?", modal.target.name)
    };
    p.draw_text(
        &title,
        FRect::new(tx, my + pad, tw, s(24)),
        d.fonts.title,
        t.text_primary,
        TextAlign::Left,
    );
    p.draw_text_wrapped(
        tr(
            "将在同一系统句柄上二次核验 PID 与创建时间，并拦截系统关键进程。",
            "Verifies PID and exact creation time on the same OS handle and blocks critical system processes.",
        ),
        FRect::new(tx, my + pad + s(27), tw, s(34)),
        d.fonts.ui_sm,
        t.text_secondary,
    );

    // 2x2 Identity Verification Card
    let card_y = my + pad + s(66);
    let card_h = s(106);
    let card_r = FRect::new(mx + pad, card_y, mw - pad * 2, card_h);
    p.fill_round_rect(card_r, 12.0, t.bg_window);
    p.stroke_round_rect(card_r, 12.0, t.border_hairline, 1.0);

    let half_w = (card_r.w - s(28)) / 2;
    let c1x = card_r.x + s(14);
    let c2x = c1x + half_w + s(10);
    let r1y = card_r.y + s(12);
    let r2y = card_r.y + s(58);

    p.draw_text(
        tr("进程 PID", "Process PID"),
        FRect::new(c1x, r1y, half_w, s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &modal.target.key.pid.to_string(),
        FRect::new(c1x, r1y + s(18), half_w, s(20)),
        d.fonts.mono_md,
        t.text_primary,
        TextAlign::Left,
    );

    p.draw_text(
        tr("精确创建时间", "Creation Time"),
        FRect::new(c2x, r1y, half_w, s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    p.draw_text(
        &format_filetime_local(modal.target.key.create_time),
        FRect::new(c2x, r1y + s(18), half_w, s(20)),
        d.fonts.mono_md,
        t.text_primary,
        TextAlign::Left,
    );

    p.draw_text(
        tr("当前 CPU 占用", "Current CPU"),
        FRect::new(c1x, r2y, half_w, s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    let cpu_hot = modal.target.cpu_percent.unwrap_or(0.0) >= 50.0;
    p.draw_text(
        &format_cpu(modal.target.cpu_percent),
        FRect::new(c1x, r2y + s(18), half_w, s(20)),
        d.fonts.mono_md,
        if cpu_hot {
            t.accent_red
        } else {
            t.text_primary
        },
        TextAlign::Left,
    );

    p.draw_text(
        tr("私有提交 / 工作集", "Private / Working Set"),
        FRect::new(c2x, r2y, half_w, s(16)),
        d.fonts.ui_xs_bold,
        t.text_secondary,
        TextAlign::Left,
    );
    let mem_pair = format!(
        "{} / {}",
        format_bytes(modal.target.private_commit_bytes),
        format_bytes(modal.target.working_set_bytes)
    );
    p.draw_text(
        &mem_pair,
        FRect::new(c2x, r2y + s(18), half_w, s(20)),
        d.fonts.mono_md,
        t.text_primary,
        TextAlign::Left,
    );

    // Safety check line
    let safe_y = card_y + card_h + s(16);
    p.fill_circle(
        (mx + pad + s(4)) as f32,
        (safe_y + s(9)) as f32,
        s(3) as f32 + 0.5,
        t.accent_green,
    );
    let safe_txt = if modal.tree_targets.len() > 1 {
        if zh {
            format!(
                "检测到 {} 个关联后代进程 · 结束后将等待退出确认",
                modal.tree_targets.len() - 1
            )
        } else {
            format!(
                "{} descendant processes detected · awaits OS exit confirmation",
                modal.tree_targets.len() - 1
            )
        }
    } else {
        tr(
            "将核验 IsProcessCritical 防蓝屏 · 结束后将等待退出确认",
            "Checks IsProcessCritical before termination · awaits OS exit confirmation",
        )
        .to_string()
    };
    p.draw_text(
        &safe_txt,
        FRect::new(mx + pad + s(14), safe_y, mw - pad * 2 - s(14), s(18)),
        d.fonts.ui_xs,
        t.text_secondary,
        TextAlign::Left,
    );

    // Footer buttons
    let btn_y = my + mh - pad - s(34);
    let btn_h = s(34);
    let mut bx = mx + mw - pad;

    let draw_mbtn = |right_x: &mut i32,
                     lbl: &str,
                     action: HitAction,
                     variant: u8,
                     hits: &mut Vec<HitBox>,
                     hover: Option<HitAction>| {
        let (lw, _) = p.measure_text(lbl, d.fonts.ui_sm_bold);
        let bw = lw + s(28);
        *right_x -= bw;
        let r = FRect::new(*right_x, btn_y, bw, btn_h);
        let hov = hover == Some(action);
        let (bg, fg) = match variant {
            2 => (
                if hov {
                    t.accent_red_hover
                } else {
                    t.accent_red
                },
                t.text_on_accent,
            ),
            1 => (
                if hov { t.pill_high_bg } else { t.bg_row_danger },
                t.accent_red,
            ),
            _ => (if hov { t.bg_hover } else { t.bg_subtle }, t.text_primary),
        };
        p.fill_round_rect(r, 9.0, bg);
        p.draw_text(
            lbl,
            r,
            if variant == 0 {
                d.fonts.ui_sm
            } else {
                d.fonts.ui_sm_bold
            },
            fg,
            TextAlign::Center,
        );
        hits.push(HitBox { rect: r, action });
        *right_x -= s(10);
    };

    let hov = d.hover_action;
    if modal.default_tree {
        let tree_btn_lbl = if zh {
            format!("确认结束进程树 ({})", modal.tree_targets.len())
        } else {
            format!("End Tree ({})", modal.tree_targets.len())
        };
        draw_mbtn(
            &mut bx,
            &tree_btn_lbl,
            HitAction::ModalConfirmTree,
            2,
            &mut d.hits,
            hov,
        );
        draw_mbtn(
            &mut bx,
            tr("仅结束单进程", "Single Process"),
            HitAction::ModalConfirmOne,
            1,
            &mut d.hits,
            hov,
        );
    } else {
        draw_mbtn(
            &mut bx,
            tr("确认结束进程", "End Process"),
            HitAction::ModalConfirmOne,
            2,
            &mut d.hits,
            hov,
        );
        draw_mbtn(
            &mut bx,
            tr("结束进程树", "End Tree"),
            HitAction::ModalConfirmTree,
            1,
            &mut d.hits,
            hov,
        );
    }
    draw_mbtn(
        &mut bx,
        tr("取消 (Esc)", "Cancel (Esc)"),
        HitAction::ModalCancel,
        0,
        &mut d.hits,
        hov,
    );
}

fn hit_test_action(x: i32, y: i32) -> Option<HitAction> {
    with_data_ref(|d| {
        // Iterate in reverse so topmost drawn element (e.g. modal buttons over backdrop) wins!
        for hb in d.hits.iter().rev() {
            if hb.rect.contains(x, y) {
                return Some(hb.action);
            }
        }
        None
    })
    .flatten()
}

fn mouse_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_NCCALCSIZE => {
            if wparam != 0 && unsafe { IsZoomed(hwnd) != 0 } {
                let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
                let border =
                    unsafe { GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER) };
                params.rgrc[0].left += border;
                params.rgrc[0].top += border;
                params.rgrc[0].right -= border;
                params.rgrc[0].bottom -= border;
            }
            0
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            let mut wr: RECT = unsafe { zeroed() };
            unsafe { GetWindowRect(hwnd, &mut wr) };

            let is_zoomed = unsafe { IsZoomed(hwnd) != 0 };
            let modal_open = with_data_ref(|d| d.confirm_modal.is_some() || d.ai.has_any_modal())
                .unwrap_or(false);

            if !is_zoomed {
                let edge = 6;
                let left = pt.x - wr.left < edge;
                let right = wr.right - pt.x < edge;
                let top = pt.y - wr.top < edge;
                let bottom = wr.bottom - pt.y < edge;
                if top && left {
                    return HTTOPLEFT as LRESULT;
                }
                if top && right {
                    return HTTOPRIGHT as LRESULT;
                }
                if bottom && left {
                    return HTBOTTOMLEFT as LRESULT;
                }
                if bottom && right {
                    return HTBOTTOMRIGHT as LRESULT;
                }
                if left {
                    return HTLEFT as LRESULT;
                }
                if right {
                    return HTRIGHT as LRESULT;
                }
                if top {
                    return HTTOP as LRESULT;
                }
                if bottom {
                    return HTBOTTOM as LRESULT;
                }
            }

            unsafe { ScreenToClient(hwnd, &mut pt) };
            let tb_h = with_data_ref(|d| d.titlebar_height).unwrap_or(54);
            if !modal_open && pt.y >= 0 && pt.y < tb_h && hit_test_action(pt.x, pt.y).is_none() {
                return HTCAPTION as LRESULT;
            }
            HTCLIENT as LRESULT
        }
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) as u32 == HTCLIENT {
                let is_interactive = with_data_ref(|d| {
                    matches!(
                        d.hover_action,
                        Some(
                            HitAction::Sort(_)
                                | HitAction::ToggleFreeze
                                | HitAction::ToggleSuspend
                                | HitAction::OpenKillOne
                                | HitAction::OpenKillTree
                                | HitAction::Refresh
                                | HitAction::ToggleTheme
                                | HitAction::ToggleHud
                                | HitAction::ToggleWorkspaceView
                                | HitAction::ToggleAiDrawer
                                | HitAction::OpenAiSettings
                                | HitAction::AiQuickExplain
                                | HitAction::AiQuickCompare
                                | HitAction::AiQuickCleanup
                                | HitAction::AiSend
                                | HitAction::AiCancel
                                | HitAction::ToggleEvidenceExpand
                                | HitAction::ProposalSelect(_)
                                | HitAction::ProposalSuspend(_)
                                | HitAction::ProposalKill(_)
                                | HitAction::SettingsPreset(_)
                                | HitAction::SettingsToggleSendRawCmd
                                | HitAction::SettingsToggleExtendedMeta
                                | HitAction::SettingsToggleOffline
                                | HitAction::SettingsProbe
                                | HitAction::SettingsPreviewPayload
                                | HitAction::SettingsCancel
                                | HitAction::SettingsSave
                                | HitAction::PayloadClose
                                | HitAction::HudToggleExplain
                                | HitAction::HudOpenFullAi
                                | HitAction::WinMin
                                | HitAction::WinMax
                                | HitAction::WinClose
                                | HitAction::ModalCancel
                                | HitAction::ModalConfirmOne
                                | HitAction::ModalConfirmTree
                        )
                    )
                })
                .unwrap_or(false);
                let cursor_id = if is_interactive { IDC_HAND } else { IDC_ARROW };
                unsafe { SetCursor(LoadCursorW(null_mut(), cursor_id)) };
                return 1;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            let ctrl_hwnd = lparam as HWND;
            let is_hud_search = ui().map(|u| u.search_hwnd == ctrl_hwnd).unwrap_or(false);
            let res = with_data_ref(|d| {
                let t = Theme::for_mode(d.theme_mode);
                if is_hud_search && d.hud_mode {
                    (
                        t.text_primary.colorref(),
                        d.edit_brush_toolbar_color.colorref(),
                        d.edit_brush_toolbar,
                    )
                } else {
                    (
                        t.text_primary.colorref(),
                        d.edit_brush_subtle_color.colorref(),
                        d.edit_brush_subtle,
                    )
                }
            });
            if let Some((fg, bg, brush)) = res {
                unsafe {
                    SetTextColor(hdc, fg);
                    SetBkColor(hdc, bg);
                }
                return brush as LRESULT;
            }
            0
        }
        WM_SIZE => {
            position_child_edits();
            request_repaint();
            0
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            with_data(|d| {
                if new_dpi > 0 && new_dpi != d.dpi {
                    d.dpi = new_dpi;
                    d.fonts = FontSet::new(new_dpi);
                }
            });
            position_child_edits();
            request_repaint();
            0
        }
        WM_PAINT => {
            paint_window(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lparam);
            let dragging = with_data(|d| {
                if !d.tracking_mouse {
                    d.tracking_mouse = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                }
                if d.dragging_scrollbar {
                    if let Some(sb) = &d.scrollbar {
                        let travel = (sb.track.h - sb.thumb.h).max(1);
                        let rel = (y - sb.track.y - d.drag_offset_y).clamp(0, travel);
                        d.scroll_row =
                            ((rel as f32 / travel as f32) * sb.max_scroll as f32).round() as usize;
                    }
                    return true;
                }
                false
            })
            .unwrap_or(false);

            if dragging {
                request_repaint();
                return 0;
            }

            let next_hover = hit_test_action(x, y);
            let changed = with_data(|d| {
                if d.hover_action != next_hover {
                    d.hover_action = next_hover;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if changed {
                request_repaint();
            }
            0
        }
        WM_MOUSELEAVE => {
            with_data(|d| {
                d.tracking_mouse = false;
                d.hover_action = None;
            });
            request_repaint();
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lparam);
            if let Some(action) = hit_test_action(x, y) {
                if action == HitAction::ScrollbarTrack {
                    let started_drag = with_data(|d| {
                        if let Some(sb) = &d.scrollbar {
                            if sb.thumb.contains(x, y) {
                                d.dragging_scrollbar = true;
                                d.drag_offset_y = y - sb.thumb.y;
                            } else {
                                // Jump scrollbar directly to clicked track position
                                let travel = (sb.track.h - sb.thumb.h).max(1);
                                let rel = (y - sb.track.y - sb.thumb.h / 2).clamp(0, travel);
                                d.scroll_row = ((rel as f32 / travel as f32) * sb.max_scroll as f32)
                                    .round()
                                    as usize;
                                d.dragging_scrollbar = true;
                                d.drag_offset_y = sb.thumb.h / 2;
                            }
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                    if started_drag {
                        unsafe { SetCapture(hwnd) };
                        request_repaint();
                    }
                } else {
                    execute_hit_action(action);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let was_dragging = with_data(|d| {
                let w = d.dragging_scrollbar;
                d.dragging_scrollbar = false;
                w
            })
            .unwrap_or(false);
            if was_dragging {
                unsafe { ReleaseCapture() };
                request_repaint();
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = mouse_xy(lparam);
            if let Some(HitAction::Row(idx)) = hit_test_action(x, y) {
                with_data(|d| d.vm.select_row_index(idx));
                open_kill_modal(false);
            }
            0
        }
        WM_RBUTTONUP => {
            let (x, y) = mouse_xy(lparam);
            if let Some(HitAction::Row(idx)) = hit_test_action(x, y) {
                with_data(|d| d.vm.select_row_index(idx));
                request_repaint();
                show_row_context_menu(hwnd);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let mut pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            unsafe { ScreenToClient(hwnd, &mut pt) };
            let px_step: i32 = if delta > 0 { -48 } else { 48 };
            let row_step: isize = if delta > 0 { -3 } else { 3 };

            let scrolled = with_data(|d| {
                if let Some(ref mut pm) = d.ai.payload_modal {
                    pm.scroll_y = (pm.scroll_y + px_step).clamp(0, pm.max_scroll_y);
                    return true;
                }
                if d.confirm_modal.is_some() || d.ai.settings_modal.is_some() {
                    return false;
                }
                if !d.hud_mode && d.ai.drawer_open && d.ai.viewport_rect.contains(pt.x, pt.y) {
                    d.ai.scroll_y = (d.ai.scroll_y + px_step).clamp(0, d.ai.max_scroll_y);
                    return true;
                }
                let max_scroll = d.vm.row_count().saturating_sub(d.visible_rows_cap.max(1));
                let next = (d.scroll_row as isize + row_step).clamp(0, max_scroll as isize);
                d.scroll_row = next as usize;
                true
            })
            .unwrap_or(false);
            if scrolled {
                request_repaint();
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID {
                show_and_focus_window(Some(Instant::now()));
            }
            0
        }
        WM_APP_SHOW_WINDOW => {
            show_and_focus_window(Some(Instant::now()));
            0
        }
        WM_APP_TOGGLE_THEME => {
            toggle_theme_action();
            0
        }
        WM_APP_TOGGLE_HUD => {
            toggle_hud_action();
            0
        }
        WM_APP_OPEN_KILL_MODAL => {
            open_kill_modal(wparam != 0);
            0
        }
        WM_APP_TOGGLE_AI_DRAWER => {
            toggle_ai_drawer_action();
            0
        }
        WM_APP_OPEN_AI_SETTINGS => {
            open_settings_modal();
            0
        }
        WM_APP_OPEN_PAYLOAD_PREVIEW => {
            open_payload_preview_modal();
            0
        }
        WM_APP_HUD_EXPLAIN => {
            execute_hit_action(HitAction::HudToggleExplain);
            0
        }
        WM_APP_AI_QUICK_EXPLAIN => {
            let already_open = with_data_ref(|d| d.ai.drawer_open).unwrap_or(false);
            if !already_open {
                toggle_ai_drawer_action();
            }
            let mode = match wparam {
                1 => ("对比当前选中进程的全部同名实例。", "compare_same_name"),
                2 => (
                    "分析当前系统内存与 CPU 资源占用，列出待核对候选项。",
                    "memory_cleanup",
                ),
                _ => (
                    "解释当前选中进程属于我的哪项工作，停掉会影响什么。",
                    "explain_selected",
                ),
            };
            trigger_ai_analysis(mode.0.into(), mode.1);
            0
        }
        WM_APP_TOGGLE_WORKSPACE => {
            toggle_workspace_view_action();
            0
        }
        WM_APP_SNAPSHOT_READY => {
            let updated = with_data(|d| {
                if let Some(snap) = d.sampler.take_latest_for_ui() {
                    let has_rates = snap.total_cpu_percent.is_some();
                    record_cpu_sample(d, snap.total_cpu_percent);
                    if let Ok(mut h) = d.history.lock() {
                        h.record(&snap, d.vm.selected_key());
                    }
                    d.vm.on_snapshot(snap);
                    if !d.user_touched_selection && has_rates && d.vm.row_count() > 0 {
                        d.vm.select_row_index(0);
                    }
                    clamp_scroll(d);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if updated {
                maybe_request_local_inspect(false);
                request_workspace_scan(false);
                if unsafe { IsWindowVisible(hwnd) != 0 } {
                    request_repaint();
                }
            }
            0
        }
        WM_APP_INSPECT_READY => {
            with_data(|d| {
                let results = d.inspector.drain_results();
                for res in results {
                    match res {
                        InspectResult::Single(dos) => {
                            if d.vm.selected_key() == Some(dos.key) {
                                let changed_key =
                                    d.ai.selected_dossier
                                        .as_ref()
                                        .map(|old| old.key != dos.key)
                                        .unwrap_or(true);
                                if changed_key {
                                    d.ai.evidence_expanded = false;
                                }
                                d.ai.selected_dossier = Some(Arc::from(*dos));
                            }
                        }
                        InspectResult::WorkspaceMap(map) => {
                            d.vm.update_workspace_map(map);
                            clamp_scroll(d);
                        }
                    }
                }
            });
            request_repaint();
            0
        }
        WM_APP_AGENT_EVENT => {
            with_data(|d| {
                let events = d.agent.drain_events();
                for ev in events {
                    match ev {
                        AgentEvent::Started {
                            run_id,
                            pinned_key,
                            pinned_name,
                            using_remote_llm,
                        } => {
                            if run_id == d.ai.active_run_id {
                                d.ai.running = true;
                                d.ai.using_remote_llm = using_remote_llm;
                                d.ai.pinned_key = pinned_key;
                                d.ai.pinned_name = pinned_name;
                            }
                        }
                        AgentEvent::ToolTrace { run_id, trace } => {
                            if run_id == d.ai.active_run_id {
                                d.ai.traces.push(trace);
                            }
                        }
                        AgentEvent::TextDelta { run_id, chunk } => {
                            if run_id == d.ai.active_run_id {
                                d.ai.response_text.push_str(&chunk);
                            }
                        }
                        AgentEvent::Finished {
                            run_id,
                            proposals,
                            error,
                        } => {
                            if run_id == d.ai.active_run_id {
                                d.ai.running = false;
                                d.ai.proposals = proposals;
                                d.ai.error_note = error;
                            }
                        }
                        AgentEvent::ProbeResult { message } => {
                            if let Some(ref mut sm) = d.ai.settings_modal {
                                sm.probing = false;
                                sm.probe_status = message;
                            }
                        }
                    }
                }
            });
            request_repaint();
            0
        }
        WM_APP_OP_EVENT => {
            with_data(|d| {
                let events = d.ops.drain_events();
                let mut need_refresh = false;
                for ev in events {
                    match ev {
                        OpEvent::Status {
                            text,
                            request_sampler_refresh,
                        } => {
                            d.status_message = text;
                            need_refresh |= request_sampler_refresh;
                        }
                        OpEvent::KillPending { key } => d.vm.mark_kill_pending(key),
                        OpEvent::KillFinished {
                            key,
                            exited,
                            message,
                        } => {
                            d.vm.mark_kill_finished(key, exited);
                            d.status_message = message;
                            need_refresh = true;
                        }
                        OpEvent::TreeFinished { keys, message } => {
                            d.vm.clear_pending_keys(&keys);
                            d.status_message = message;
                            need_refresh = true;
                        }
                        OpEvent::SuspendedChanged {
                            key,
                            suspended,
                            message,
                        } => {
                            d.vm.set_suspended(key, suspended);
                            d.status_message = message;
                        }
                    }
                }
                if need_refresh {
                    d.sampler.request_refresh();
                }
            });
            request_repaint();
            0
        }
        WM_APP_TRAY_ICON => {
            let event = (lparam & 0xFFFF) as u32;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    if unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 } {
                        hide_to_tray();
                    } else {
                        show_and_focus_window(Some(Instant::now()));
                    }
                }
                WM_RBUTTONUP => show_tray_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_STATUS_TICK_ID && unsafe { IsWindowVisible(hwnd) != 0 } {
                request_repaint();
            }
            0
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            match id {
                x if x == IDC_SEARCH_EDIT as usize && code == 0x0200 => {
                    with_data(|d| d.search_focused = false);
                    position_child_edits();
                    request_repaint();
                }
                x if x == IDC_SEARCH_EDIT as usize && code == EN_CHANGE => {
                    if let Some(u) = ui() {
                        let text = read_edit_text(u.search_hwnd);
                        with_data(|d| {
                            d.vm.set_filter(&text);
                            d.scroll_row = 0;
                            d.vm.ensure_default_selection();
                        });
                        maybe_request_local_inspect(false);
                        request_repaint();
                    }
                }
                x if x == IDC_AI_INPUT_EDIT as usize && code == 0x0200 => {
                    with_data(|d| d.ai.input_focused = false);
                    position_child_edits();
                    request_repaint();
                }
                x if x == IDC_AI_INPUT_EDIT as usize && code == EN_CHANGE => {
                    if let Some(u) = ui() {
                        let has_txt = !read_edit_text(u.ai_input_hwnd).is_empty();
                        with_data(|d| d.ai.input_has_text = has_txt);
                    }
                }
                IDM_TRAY_OPEN => show_and_focus_window(Some(Instant::now())),
                IDM_TRAY_AI_DRAWER => {
                    show_and_focus_window(Some(Instant::now()));
                    toggle_ai_drawer_action();
                }
                IDM_TRAY_AI_SETTINGS => {
                    show_and_focus_window(Some(Instant::now()));
                    open_settings_modal();
                }
                IDM_TRAY_HUD => {
                    show_and_focus_window(Some(Instant::now()));
                    toggle_hud_action();
                }
                IDM_TRAY_THEME => toggle_theme_action(),
                IDM_TRAY_AUTOSTART => toggle_autostart_action(),
                IDM_TRAY_REPLACE_TASKMGR => toggle_replace_taskmgr_action(hwnd),
                IDM_TRAY_STALL_5S => inject_stall_5s_action(),
                IDM_TRAY_EXIT => begin_exit(),
                IDM_CTX_AI_EXPLAIN => {
                    let already_open = with_data_ref(|d| d.ai.drawer_open).unwrap_or(false);
                    if !already_open {
                        toggle_ai_drawer_action();
                    }
                    trigger_ai_analysis(
                        tr(
                            "简要说明当前选中进程属于哪项工作，以及停止它可能带来的影响。",
                            "Briefly explain what work the selected process belongs to and what stopping it would affect.",
                        )
                        .into(),
                        "explain_selected",
                    );
                }
                IDM_CTX_KILL => open_kill_modal(false),
                IDM_CTX_KILL_TREE => open_kill_modal(true),
                IDM_CTX_SUSPEND_TOGGLE => dispatch_suspend_toggle(),
                IDM_CTX_FREEZE_TOGGLE => toggle_freeze_action(),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            if EXITING.with(|c| c.get()) {
                unsafe { DestroyWindow(hwnd) };
            } else {
                hide_to_tray();
            }
            0
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                cleanup_all_resources();
            }
            0
        }
        WM_DESTROY => {
            cleanup_all_resources();
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
