use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateRectRgn, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW,
    EnumFontFamiliesExW, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, GetDC, HBITMAP, HDC, HFONT, HGDIOBJ,
    LOGFONTW, ReleaseDC, SRCCOPY, SelectClipRgn, SelectObject, SetBkMode, SetTextColor,
    TEXTMETRICW, TRANSPARENT,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    CombineModeReplace, FillModeWinding, FlushIntentionSync, GdipAddPathArc, GdipAddPathLine,
    GdipClosePathFigure, GdipCreateFromHDC, GdipCreateLineBrushFromRect, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath,
    GdipDeletePen, GdipDrawEllipse, GdipDrawLine, GdipDrawLines, GdipDrawPath, GdipFillEllipse,
    GdipFillPath, GdipFillRectangle, GdipFlush, GdipResetClip, GdipSetClipRectI, GdipSetPenEndCap,
    GdipSetPenLineJoin, GdipSetPenStartCap, GdipSetPixelOffsetMode, GdipSetSmoothingMode,
    GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, GpBrush, GpGraphics, GpLineGradient,
    GpPath, GpPen, GpSolidFill, LineCapRound, LineJoinRound, LinearGradientModeVertical,
    PixelOffsetModeHighQuality, PointF, RectF, SmoothingModeAntiAlias, UnitPixel,
    WrapModeTileFlipXY,
};

use crate::i18n::is_zh;
use crate::model::to_wide;
use crate::theme::Color;

/// RAII lifetime guard for Windows GDI+.
pub struct GdiPlusGuard {
    token: usize,
}

impl GdiPlusGuard {
    pub fn init() -> Option<Self> {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let status = unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
        if status == 0 {
            Some(Self { token })
        } else {
            None
        }
    }
}

impl Drop for GdiPlusGuard {
    fn drop(&mut self) {
        if self.token != 0 {
            unsafe {
                GdiplusShutdown(self.token);
            }
        }
    }
}

/// Reusable double-buffered offscreen bitmap for zero-flicker custom painting.
pub struct BackBuffer {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    width: i32,
    height: i32,
}

impl BackBuffer {
    pub fn new() -> Self {
        Self {
            mem_dc: null_mut(),
            bitmap: null_mut(),
            old_obj: null_mut(),
            width: 0,
            height: 0,
        }
    }

    pub(crate) fn ensure(&mut self, target_dc: HDC, width: i32, height: i32) -> HDC {
        let w = width.max(1);
        let h = height.max(1);
        if self.mem_dc.is_null() || self.width != w || self.height != h {
            self.release();
            unsafe {
                let dc = CreateCompatibleDC(target_dc);
                let bmp = CreateCompatibleBitmap(target_dc, w, h);
                let old = SelectObject(dc, bmp as HGDIOBJ);
                self.mem_dc = dc;
                self.bitmap = bmp;
                self.old_obj = old;
                self.width = w;
                self.height = h;
            }
        }
        self.mem_dc
    }

    pub(crate) fn present(&self, target_dc: HDC) {
        if !self.mem_dc.is_null() && self.width > 0 && self.height > 0 {
            unsafe {
                BitBlt(
                    target_dc,
                    0,
                    0,
                    self.width,
                    self.height,
                    self.mem_dc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
        }
    }

    fn release(&mut self) {
        if !self.mem_dc.is_null() {
            unsafe {
                if !self.old_obj.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap as HGDIOBJ);
                }
                DeleteDC(self.mem_dc);
            }
            self.mem_dc = null_mut();
            self.bitmap = null_mut();
            self.old_obj = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }
}

impl Default for BackBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.release();
    }
}

/// DPI-scaled ClearType font hierarchy matching the Figma Apple design tokens.
pub struct FontSet {
    pub brand: HFONT,
    pub title: HFONT,
    pub metric_big: HFONT,
    pub ui_lg: HFONT,
    pub ui_med: HFONT,
    pub ui_reg: HFONT,
    pub ui_sm: HFONT,
    pub ui_sm_bold: HFONT,
    pub ui_xs: HFONT,
    pub ui_xs_bold: HFONT,
    pub mono_md: HFONT,
    pub mono_sm: HFONT,
    pub mono_sm_bold: HFONT,
    pub mono_xs: HFONT,
}

impl FontSet {
    pub fn new(dpi: u32) -> Self {
        let sc = |px: i32| -((px * dpi as i32 + 48) / 96);
        let ui_face = if is_zh() {
            pick_first_installed(
                &["Noto Sans SC", "Microsoft YaHei UI"],
                "Microsoft YaHei UI",
            )
        } else {
            pick_first_installed(&["Segoe UI Variable Text", "Inter", "Segoe UI"], "Segoe UI")
        };
        let display_face = if is_zh() {
            ui_face
        } else {
            pick_first_installed(
                &["Segoe UI Variable Display", "Inter", "Segoe UI"],
                "Segoe UI",
            )
        };
        let brand_face =
            pick_first_installed(&["Segoe UI Variable Display", "Segoe UI"], "Segoe UI");
        let mono_face =
            pick_first_installed(&["Cascadia Mono", "JetBrains Mono", "Consolas"], "Consolas");
        // Use refined Medium (500) / SemiBold (600) weights so CJK & Variable fonts stay crisp, never heavy.
        Self {
            brand: mk_font(brand_face, sc(16), FW_SEMIBOLD as i32),
            title: mk_font(display_face, sc(16), FW_SEMIBOLD as i32),
            metric_big: mk_font(display_face, sc(21), FW_SEMIBOLD as i32),
            ui_lg: mk_font(ui_face, sc(15), FW_NORMAL as i32),
            ui_med: mk_font(ui_face, sc(13), FW_MEDIUM as i32),
            ui_reg: mk_font(ui_face, sc(13), FW_NORMAL as i32),
            ui_sm: mk_font(ui_face, sc(12), FW_NORMAL as i32),
            ui_sm_bold: mk_font(ui_face, sc(12), FW_MEDIUM as i32),
            ui_xs: mk_font(ui_face, sc(11), FW_NORMAL as i32),
            ui_xs_bold: mk_font(ui_face, sc(11), FW_MEDIUM as i32),
            mono_md: mk_font(mono_face, sc(13), FW_SEMIBOLD as i32),
            mono_sm: mk_font(mono_face, sc(12), FW_NORMAL as i32),
            mono_sm_bold: mk_font(mono_face, sc(12), FW_SEMIBOLD as i32),
            mono_xs: mk_font(mono_face, sc(11), FW_NORMAL as i32),
        }
    }
}

unsafe extern "system" fn enum_font_cb(
    _lpelfe: *const LOGFONTW,
    _lpntme: *const TEXTMETRICW,
    _font_type: u32,
    lparam: isize,
) -> i32 {
    if lparam != 0 {
        unsafe {
            *(lparam as *mut bool) = true;
        }
    }
    0 // stop on first match
}

fn is_font_installed(face: &str) -> bool {
    let hdc = unsafe { GetDC(null_mut()) };
    if hdc.is_null() {
        return false;
    }
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    lf.lfCharSet = 1; // DEFAULT_CHARSET
    let wide: Vec<u16> = face.encode_utf16().collect();
    let max_n = wide.len().min(lf.lfFaceName.len() - 1);
    lf.lfFaceName[..max_n].copy_from_slice(&wide[..max_n]);

    let mut found = false;
    unsafe {
        EnumFontFamiliesExW(
            hdc,
            &lf,
            Some(enum_font_cb),
            (&mut found as *mut bool) as isize,
            0,
        );
        ReleaseDC(null_mut(), hdc);
    }
    found
}

fn pick_first_installed<'a>(candidates: &[&'a str], fallback: &'a str) -> &'a str {
    for &c in candidates {
        if is_font_installed(c) {
            return c;
        }
    }
    fallback
}

impl Drop for FontSet {
    fn drop(&mut self) {
        for f in [
            self.brand,
            self.title,
            self.metric_big,
            self.ui_lg,
            self.ui_med,
            self.ui_reg,
            self.ui_sm,
            self.ui_sm_bold,
            self.ui_xs,
            self.ui_xs_bold,
            self.mono_md,
            self.mono_sm,
            self.mono_sm_bold,
            self.mono_xs,
        ] {
            if !f.is_null() {
                unsafe {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
    }
}

fn mk_font(face: &str, height: i32, weight: i32) -> HFONT {
    let w = to_wide(face);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w.as_ptr(),
        )
    }
}

#[derive(Copy, Clone, Debug)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Copy, Clone, Debug)]
pub struct FRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl FRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// High-level anti-aliased GDI+ vector + ClearType text painter operating on an offscreen `HDC`.
pub struct Painter {
    hdc: HDC,
    g: *mut GpGraphics,
}

impl Painter {
    pub(crate) fn begin(hdc: HDC) -> Self {
        let mut g: *mut GpGraphics = null_mut();
        unsafe {
            GdipCreateFromHDC(hdc, &mut g);
            if !g.is_null() {
                GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            }
            SetBkMode(hdc, TRANSPARENT as i32);
        }
        Self { hdc, g }
    }

    pub fn flush(&self) {
        if !self.g.is_null() {
            unsafe {
                GdipFlush(self.g, FlushIntentionSync);
            }
        }
    }

    pub fn set_clip(&self, r: FRect) {
        if !self.g.is_null() {
            unsafe {
                GdipSetClipRectI(self.g, r.x, r.y, r.w, r.h, CombineModeReplace);
            }
        }
        unsafe {
            let rgn = CreateRectRgn(r.x, r.y, r.x + r.w, r.y + r.h);
            if !rgn.is_null() {
                SelectClipRgn(self.hdc, rgn);
                DeleteObject(rgn as HGDIOBJ);
            }
        }
    }

    pub fn reset_clip(&self) {
        if !self.g.is_null() {
            unsafe {
                GdipResetClip(self.g);
            }
        }
        unsafe {
            SelectClipRgn(self.hdc, null_mut());
        }
    }

    pub fn fill_rect(&self, r: FRect, color: Color) {
        if self.g.is_null() || r.w <= 0 || r.h <= 0 {
            return;
        }
        unsafe {
            let mut brush: *mut GpSolidFill = null_mut();
            GdipCreateSolidFill(color.argb(), &mut brush);
            if !brush.is_null() {
                GdipFillRectangle(
                    self.g,
                    brush as *mut GpBrush,
                    r.x as f32,
                    r.y as f32,
                    r.w as f32,
                    r.h as f32,
                );
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    pub fn fill_round_rect(&self, r: FRect, radius: f32, color: Color) {
        if self.g.is_null() || r.w <= 0 || r.h <= 0 {
            return;
        }
        let path = build_round_rect_path(r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius);
        if path.is_null() {
            return;
        }
        unsafe {
            let mut brush: *mut GpSolidFill = null_mut();
            GdipCreateSolidFill(color.argb(), &mut brush);
            if !brush.is_null() {
                GdipFillPath(self.g, brush as *mut GpBrush, path);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
            GdipDeletePath(path);
        }
    }

    pub fn fill_round_rect_gradient(&self, r: FRect, radius: f32, top: Color, bottom: Color) {
        if self.g.is_null() || r.w <= 0 || r.h <= 0 {
            return;
        }
        let path = build_round_rect_path(r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius);
        if path.is_null() {
            return;
        }
        let rect_f = RectF {
            X: r.x as f32,
            Y: r.y as f32,
            Width: r.w as f32,
            Height: r.h as f32,
        };
        unsafe {
            let mut brush: *mut GpLineGradient = null_mut();
            GdipCreateLineBrushFromRect(
                &rect_f,
                top.argb(),
                bottom.argb(),
                LinearGradientModeVertical,
                WrapModeTileFlipXY,
                &mut brush,
            );
            if !brush.is_null() {
                GdipFillPath(self.g, brush as *mut GpBrush, path);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
            GdipDeletePath(path);
        }
    }

    pub fn stroke_round_rect(&self, r: FRect, radius: f32, color: Color, width: f32) {
        if self.g.is_null() || r.w <= 1 || r.h <= 1 {
            return;
        }
        let inset = width * 0.5;
        let path = build_round_rect_path(
            r.x as f32 + inset,
            r.y as f32 + inset,
            (r.w as f32 - width).max(1.0),
            (r.h as f32 - width).max(1.0),
            (radius - inset).max(0.0),
        );
        if path.is_null() {
            return;
        }
        unsafe {
            let mut pen: *mut GpPen = null_mut();
            GdipCreatePen1(color.argb(), width, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipDrawPath(self.g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: Color) {
        if self.g.is_null() || radius <= 0.0 {
            return;
        }
        unsafe {
            let mut brush: *mut GpSolidFill = null_mut();
            GdipCreateSolidFill(color.argb(), &mut brush);
            if !brush.is_null() {
                GdipFillEllipse(
                    self.g,
                    brush as *mut GpBrush,
                    cx - radius,
                    cy - radius,
                    radius * 2.0,
                    radius * 2.0,
                );
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    pub fn draw_circle(&self, cx: f32, cy: f32, radius: f32, color: Color, width: f32) {
        if self.g.is_null() || radius <= 0.0 {
            return;
        }
        unsafe {
            let mut pen: *mut GpPen = null_mut();
            GdipCreatePen1(color.argb(), width, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipDrawEllipse(
                    self.g,
                    pen,
                    cx - radius,
                    cy - radius,
                    radius * 2.0,
                    radius * 2.0,
                );
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: Color, width: f32) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            let mut pen = make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawLine(self.g, pen, x1, y1, x2, y2);
                GdipDeletePen(pen);
                pen = null_mut();
            }
            let _ = pen;
        }
    }

    pub fn draw_polyline(&self, pts: &[PointF], color: Color, width: f32) {
        if self.g.is_null() || pts.len() < 2 {
            return;
        }
        unsafe {
            let pen = make_round_pen(color, width);
            if !pen.is_null() {
                GdipDrawLines(self.g, pen, pts.as_ptr(), pts.len() as i32);
                GdipDeletePen(pen);
            }
        }
    }

    /// Render a smooth anti-aliased CPU sparkline with subtle translucent area fill.
    pub fn draw_sparkline(&self, r: FRect, samples: &[f32], accent: Color) {
        if self.g.is_null() || r.w < 8 || r.h < 6 {
            return;
        }
        let data: Vec<f32> = if samples.len() >= 2 {
            samples.to_vec()
        } else if samples.len() == 1 {
            vec![samples[0], samples[0]]
        } else {
            vec![2.0, 2.0]
        };

        let n = data.len();
        let step_x = (r.w as f32 - 2.0) / ((n - 1).max(1) as f32);
        let mut pts = Vec::with_capacity(n);
        for (i, &val) in data.iter().enumerate() {
            let clamped = val.clamp(0.0, 100.0) / 100.0;
            let px = r.x as f32 + 1.0 + i as f32 * step_x;
            let py = r.y as f32 + (r.h as f32 - 2.0) * (1.0 - clamped) + 1.0;
            pts.push(PointF { X: px, Y: py });
        }

        // Translucent area fill underneath the sparkline curve.
        unsafe {
            let mut path: *mut GpPath = null_mut();
            GdipCreatePath(FillModeWinding, &mut path);
            if !path.is_null() {
                let bottom_y = (r.y + r.h) as f32;
                GdipAddPathLine(path, pts[0].X, bottom_y, pts[0].X, pts[0].Y);
                for win in pts.windows(2) {
                    GdipAddPathLine(path, win[0].X, win[0].Y, win[1].X, win[1].Y);
                }
                let last = pts[n - 1];
                GdipAddPathLine(path, last.X, last.Y, last.X, bottom_y);
                GdipClosePathFigure(path);

                let rect_f = RectF {
                    X: r.x as f32,
                    Y: r.y as f32,
                    Width: r.w as f32,
                    Height: r.h as f32,
                };
                let mut brush: *mut GpLineGradient = null_mut();
                GdipCreateLineBrushFromRect(
                    &rect_f,
                    accent.with_alpha(52).argb(),
                    accent.with_alpha(4).argb(),
                    LinearGradientModeVertical,
                    WrapModeTileFlipXY,
                    &mut brush,
                );
                if !brush.is_null() {
                    GdipFillPath(self.g, brush as *mut GpBrush, path);
                    GdipDeleteBrush(brush as *mut GpBrush);
                }
                GdipDeletePath(path);
            }
        }

        self.draw_polyline(&pts, accent, 1.8);
    }

    /// Crisp ClearType single-line text clipped cleanly with ellipsis.
    pub(crate) fn draw_text(
        &self,
        text: &str,
        r: FRect,
        font: HFONT,
        color: Color,
        align: TextAlign,
    ) {
        if text.is_empty() || r.w <= 0 || r.h <= 0 {
            return;
        }
        self.flush();
        let wide = to_wide(text);
        let mut rect = RECT {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        let align_flag = match align {
            TextAlign::Left => DT_LEFT,
            TextAlign::Center => DT_CENTER,
            TextAlign::Right => DT_RIGHT,
        };
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            SetTextColor(self.hdc, color.colorref());
            DrawTextW(
                self.hdc,
                wide.as_ptr(),
                (wide.len() - 1) as i32,
                &mut rect,
                align_flag | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
        }
    }

    pub(crate) fn draw_text_wrapped(&self, text: &str, r: FRect, font: HFONT, color: Color) {
        if text.is_empty() || r.w <= 0 || r.h <= 0 {
            return;
        }
        self.flush();
        let wide = to_wide(text);
        let mut rect = RECT {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            SetTextColor(self.hdc, color.colorref());
            DrawTextW(
                self.hdc,
                wide.as_ptr(),
                (wide.len() - 1) as i32,
                &mut rect,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
        }
    }

    pub(crate) fn measure_text(&self, text: &str, font: HFONT) -> (i32, i32) {
        if text.is_empty() {
            return (0, 0);
        }
        let wide = to_wide(text);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            DrawTextW(
                self.hdc,
                wide.as_ptr(),
                (wide.len() - 1) as i32,
                &mut rect,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
        }
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    /// Measure exact pixel height of wrapped multiline text for a fixed width.
    pub(crate) fn measure_text_wrapped(&self, text: &str, max_w: i32, font: HFONT) -> i32 {
        if text.is_empty() || max_w <= 4 {
            return 0;
        }
        let wide = to_wide(text);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: max_w,
            bottom: 0,
        };
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            DrawTextW(
                self.hdc,
                wide.as_ptr(),
                (wide.len() - 1) as i32,
                &mut rect,
                DT_CALCRECT | DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
        }
        (rect.bottom - rect.top).max(0)
    }

    // ── Crisp Anti-Aliased Vector Icons (matching our Figma SVG set) ──

    pub fn draw_brand_icon(&self, r: FRect) {
        self.fill_round_rect_gradient(
            r,
            (r.w as f32) * 0.24,
            Color::hex(0x2D4B73),
            Color::hex(0x1B2F4B),
        );
        self.stroke_round_rect(r, (r.w as f32) * 0.24, Color::rgba(255, 255, 255, 45), 1.0);
        let x = r.x as f32;
        let y = r.y as f32;
        let w = r.w as f32;
        let h = r.h as f32;
        let pts = [
            PointF {
                X: x + w * 0.16,
                Y: y + h * 0.52,
            },
            PointF {
                X: x + w * 0.32,
                Y: y + h * 0.52,
            },
            PointF {
                X: x + w * 0.42,
                Y: y + h * 0.26,
            },
            PointF {
                X: x + w * 0.54,
                Y: y + h * 0.74,
            },
            PointF {
                X: x + w * 0.64,
                Y: y + h * 0.42,
            },
            PointF {
                X: x + w * 0.71,
                Y: y + h * 0.52,
            },
            PointF {
                X: x + w * 0.83,
                Y: y + h * 0.52,
            },
        ];
        self.draw_polyline(&pts, Color::hex(0xFFFFFF), (w * 0.085).max(1.6));
        self.fill_circle(
            x + w * 0.83,
            y + h * 0.52,
            (w * 0.070).max(1.6),
            Color::hex(0x63C794),
        );
    }

    pub fn draw_icon_search(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let r = s * 0.30;
        self.draw_circle(cx - s * 0.08, cy - s * 0.08, r, color, 1.6);
        self.draw_line(
            cx + s * 0.14,
            cy + s * 0.14,
            cx + s * 0.40,
            cy + s * 0.40,
            color,
            1.7,
        );
    }

    pub fn draw_icon_lock(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let bw = (s * 0.62).round() as i32;
        let bh = (s * 0.46).round() as i32;
        let bx = (cx - bw as f32 * 0.5).round() as i32;
        let by = (cy - s * 0.02).round() as i32;
        self.stroke_round_rect(FRect::new(bx, by, bw, bh), 2.2, color, 1.5);
        // Shackle arc
        let sw = s * 0.36;
        let sh = s * 0.40;
        unsafe {
            let mut path: *mut GpPath = null_mut();
            GdipCreatePath(FillModeWinding, &mut path);
            if !path.is_null() {
                GdipAddPathArc(path, cx - sw * 0.5, cy - s * 0.44, sw, sh, 180.0, 180.0);
                let pen = make_round_pen(color, 1.5);
                if !pen.is_null() {
                    GdipDrawPath(self.g, pen, path);
                    GdipDeletePen(pen);
                }
                GdipDeletePath(path);
            }
        }
    }

    pub fn draw_icon_pause(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let bw = (s * 0.18).max(2.0).round() as i32;
        let bh = (s * 0.66).round() as i32;
        let gap = (s * 0.16).max(2.0);
        let y = (cy - bh as f32 * 0.5).round() as i32;
        self.fill_round_rect(
            FRect::new((cx - gap * 0.5 - bw as f32).round() as i32, y, bw, bh),
            1.0,
            color,
        );
        self.fill_round_rect(
            FRect::new((cx + gap * 0.5).round() as i32, y, bw, bh),
            1.0,
            color,
        );
    }

    pub fn draw_icon_tree(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let x0 = cx - s * 0.34;
        let x1 = cx + s * 0.10;
        let y0 = cy - s * 0.28;
        let y1 = cy + s * 0.24;
        self.stroke_round_rect(
            FRect::new(
                x0.round() as i32,
                (y0 - s * 0.12).round() as i32,
                (s * 0.28) as i32,
                (s * 0.24) as i32,
            ),
            1.2,
            color,
            1.4,
        );
        self.stroke_round_rect(
            FRect::new(
                x1.round() as i32,
                (y0 - s * 0.12).round() as i32,
                (s * 0.30) as i32,
                (s * 0.24) as i32,
            ),
            1.2,
            color,
            1.4,
        );
        self.stroke_round_rect(
            FRect::new(
                x1.round() as i32,
                (y1 - s * 0.12).round() as i32,
                (s * 0.30) as i32,
                (s * 0.24) as i32,
            ),
            1.2,
            color,
            1.4,
        );
        self.draw_line(x0 + s * 0.28, y0, x1, y0, color, 1.4);
        let pts = [
            PointF {
                X: x0 + s * 0.14,
                Y: y0 + s * 0.12,
            },
            PointF {
                X: x0 + s * 0.14,
                Y: y1,
            },
            PointF { X: x1, Y: y1 },
        ];
        self.draw_polyline(&pts, color, 1.4);
    }

    pub fn draw_icon_stop(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let r = s * 0.38;
        self.draw_circle(cx, cy, r, color, 1.5);
        let d = s * 0.15;
        self.draw_line(cx - d, cy - d, cx + d, cy + d, color, 1.5);
        self.draw_line(cx + d, cy - d, cx - d, cy + d, color, 1.5);
    }

    pub fn draw_icon_refresh(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let r = s * 0.34;
        unsafe {
            let mut path: *mut GpPath = null_mut();
            GdipCreatePath(FillModeWinding, &mut path);
            if !path.is_null() {
                GdipAddPathArc(path, cx - r, cy - r, r * 2.0, r * 2.0, 20.0, 290.0);
                let pen = make_round_pen(color, 1.5);
                if !pen.is_null() {
                    GdipDrawPath(self.g, pen, path);
                    GdipDeletePen(pen);
                }
                GdipDeletePath(path);
            }
        }
        // Small arrowhead top-right
        let ax = cx + r * 0.85;
        let ay = cy - r * 0.45;
        self.draw_line(ax, ay - s * 0.16, ax, ay + s * 0.04, color, 1.5);
        self.draw_line(ax - s * 0.18, ay + s * 0.04, ax, ay + s * 0.04, color, 1.5);
    }

    pub fn draw_icon_theme(&self, cx: f32, cy: f32, s: f32, is_dark: bool, color: Color) {
        if is_dark {
            // Sun icon (switch to Light)
            self.draw_circle(cx, cy, s * 0.21, color, 1.5);
            for deg in [0.0f32, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
                let rad = deg.to_radians();
                self.draw_line(
                    cx + rad.cos() * s * 0.32,
                    cy + rad.sin() * s * 0.32,
                    cx + rad.cos() * s * 0.43,
                    cy + rad.sin() * s * 0.43,
                    color,
                    1.4,
                );
            }
        } else {
            // Clean crescent moon icon (switch to Dark)
            let r = s * 0.34;
            unsafe {
                let mut path: *mut GpPath = null_mut();
                GdipCreatePath(FillModeWinding, &mut path);
                if !path.is_null() {
                    GdipAddPathArc(path, cx - r, cy - r, r * 2.0, r * 2.0, 55.0, 235.0);
                    let pen = make_round_pen(color, 1.6);
                    if !pen.is_null() {
                        GdipDrawPath(self.g, pen, path);
                        GdipDeletePen(pen);
                    }
                    GdipDeletePath(path);
                }
            }
            // Inner crescent arc connecting the two tips
            let pts = [
                PointF {
                    X: cx + s * 0.14,
                    Y: cy - s * 0.30,
                },
                PointF {
                    X: cx - s * 0.02,
                    Y: cy - s * 0.04,
                },
                PointF {
                    X: cx + s * 0.18,
                    Y: cy + s * 0.24,
                },
            ];
            self.draw_polyline(&pts, color, 1.5);
        }
    }

    pub fn draw_icon_hud_toggle(&self, cx: f32, cy: f32, s: f32, compact: bool, color: Color) {
        let w = (s * 0.82).round() as i32;
        let h = (s * 0.66).round() as i32;
        let x = (cx - w as f32 * 0.5).round() as i32;
        let y = (cy - h as f32 * 0.5).round() as i32;
        self.stroke_round_rect(FRect::new(x, y, w, h), 2.5, color, 1.5);
        let div_y = y as f32 + h as f32 * 0.40;
        self.draw_line(
            x as f32 + 2.0,
            div_y,
            (x + w) as f32 - 2.0,
            div_y,
            color,
            1.3,
        );
        if compact {
            // Downward expand chevron inside lower half
            let pts = [
                PointF {
                    X: cx - s * 0.14,
                    Y: div_y + s * 0.10,
                },
                PointF {
                    X: cx,
                    Y: div_y + s * 0.22,
                },
                PointF {
                    X: cx + s * 0.14,
                    Y: div_y + s * 0.10,
                },
            ];
            self.draw_polyline(&pts, color, 1.4);
        }
    }

    pub fn draw_icon_shield_alert(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let pts = [
            PointF {
                X: cx,
                Y: cy - s * 0.44,
            },
            PointF {
                X: cx - s * 0.36,
                Y: cy - s * 0.28,
            },
            PointF {
                X: cx - s * 0.34,
                Y: cy + s * 0.05,
            },
            PointF {
                X: cx,
                Y: cy + s * 0.44,
            },
            PointF {
                X: cx + s * 0.34,
                Y: cy + s * 0.05,
            },
            PointF {
                X: cx + s * 0.36,
                Y: cy - s * 0.28,
            },
            PointF {
                X: cx,
                Y: cy - s * 0.44,
            },
        ];
        self.draw_polyline(&pts, color, 2.0);
        self.draw_line(cx, cy - s * 0.16, cx, cy + s * 0.07, color, 2.1);
        self.fill_circle(cx, cy + s * 0.21, 1.5, color);
    }

    pub fn draw_icon_win_min(&self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 5.0, cy, cx + 5.0, cy, color, 1.3);
    }

    pub fn draw_icon_win_max(&self, cx: f32, cy: f32, color: Color) {
        self.stroke_round_rect(
            FRect::new((cx - 4.5) as i32, (cy - 4.5) as i32, 9, 9),
            1.6,
            color,
            1.2,
        );
    }

    pub fn draw_icon_win_close(&self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, color, 1.4);
        self.draw_line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, color, 1.4);
    }

    /// Minimal gear icon for Model & Privacy Settings.
    pub fn draw_icon_gear(&self, cx: f32, cy: f32, s: f32, color: Color) {
        self.draw_circle(cx, cy, s * 0.20, color, 1.4);
        for deg in [0.0f32, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
            let rad = deg.to_radians();
            self.draw_line(
                cx + rad.cos() * s * 0.29,
                cy + rad.sin() * s * 0.29,
                cx + rad.cos() * s * 0.41,
                cy + rad.sin() * s * 0.41,
                color,
                1.5,
            );
        }
    }

    /// Minimal folder icon for Workspace view.
    pub fn draw_icon_folder(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let w = (s * 0.80).round() as i32;
        let h = (s * 0.56).round() as i32;
        let x = (cx - w as f32 * 0.5).round() as i32;
        let y = (cy - h as f32 * 0.42).round() as i32;
        self.stroke_round_rect(FRect::new(x, y, w, h), 2.0, color, 1.4);
        self.draw_line(
            x as f32 + 1.0,
            y as f32 - 2.0,
            x as f32 + w as f32 * 0.44,
            y as f32 - 2.0,
            color,
            1.4,
        );
    }

    /// Up-arrow send icon inside circular composer send button.
    pub fn draw_icon_send_up(&self, cx: f32, cy: f32, s: f32, color: Color) {
        let d = s * 0.28;
        self.draw_line(cx, cy - d, cx, cy + d, color, 1.7);
        let head = [
            PointF {
                X: cx - d * 0.85,
                Y: cy - d * 0.10,
            },
            PointF { X: cx, Y: cy - d },
            PointF {
                X: cx + d * 0.85,
                Y: cy - d * 0.10,
            },
        ];
        self.draw_polyline(&head, color, 1.7);
    }

    /// Apple iOS/macOS pill toggle switch.
    pub fn draw_toggle_switch(
        &self,
        r: FRect,
        on: bool,
        locked: bool,
        on_color: Color,
        off_color: Color,
    ) {
        let track = if on {
            if locked {
                on_color.with_alpha(190)
            } else {
                on_color
            }
        } else {
            off_color
        };
        self.fill_round_rect(r, (r.h as f32) * 0.5, track);
        let knob_r = ((r.h as f32) * 0.5 - 2.2).max(4.0);
        let kx = if on {
            (r.x + r.w) as f32 - knob_r - 2.2
        } else {
            r.x as f32 + knob_r + 2.2
        };
        let ky = r.y as f32 + (r.h as f32) * 0.5;
        self.fill_circle(kx, ky, knob_r, Color::hex(0xFFFFFF));
    }

    pub fn draw_process_glyph(&self, cx: f32, cy: f32, s: f32, name_lower: &str, color: Color) {
        if matches_any(
            name_lower,
            &[
                "python",
                "cmd",
                "powershell",
                "pwsh",
                "wt",
                "bash",
                "node",
                "rg",
                "git",
                "conhost",
            ],
        ) {
            // Terminal prompt `>_`
            let pts = [
                PointF {
                    X: cx - s * 0.26,
                    Y: cy - s * 0.18,
                },
                PointF {
                    X: cx - s * 0.04,
                    Y: cy,
                },
                PointF {
                    X: cx - s * 0.26,
                    Y: cy + s * 0.18,
                },
            ];
            self.draw_polyline(&pts, color, 1.6);
            self.draw_line(
                cx + s * 0.04,
                cy + s * 0.18,
                cx + s * 0.28,
                cy + s * 0.18,
                color,
                1.6,
            );
        } else if matches_any(
            name_lower,
            &[
                "chrome", "msedge", "firefox", "brave", "opera", "arc", "browser",
            ],
        ) {
            // Globe
            self.draw_circle(cx, cy, s * 0.34, color, 1.5);
            self.draw_line(cx - s * 0.34, cy, cx + s * 0.34, cy, color, 1.2);
            self.draw_circle(cx, cy, s * 0.16, color, 1.1);
        } else if matches_any(
            name_lower,
            &[
                "code", "rustc", "cargo", "devenv", "idea", "clion", "pycharm", "zed", "cursor",
                "clang", "msbuild",
            ],
        ) {
            // Code `</>`
            let l = [
                PointF {
                    X: cx - s * 0.12,
                    Y: cy - s * 0.20,
                },
                PointF {
                    X: cx - s * 0.32,
                    Y: cy,
                },
                PointF {
                    X: cx - s * 0.12,
                    Y: cy + s * 0.20,
                },
            ];
            let r = [
                PointF {
                    X: cx + s * 0.12,
                    Y: cy - s * 0.20,
                },
                PointF {
                    X: cx + s * 0.32,
                    Y: cy,
                },
                PointF {
                    X: cx + s * 0.12,
                    Y: cy + s * 0.20,
                },
            ];
            self.draw_polyline(&l, color, 1.5);
            self.draw_polyline(&r, color, 1.5);
        } else {
            // Generic app squircle with center dot
            let sz = (s * 0.64).round() as i32;
            self.stroke_round_rect(
                FRect::new(
                    (cx - sz as f32 * 0.5) as i32,
                    (cy - sz as f32 * 0.5) as i32,
                    sz,
                    sz,
                ),
                2.5,
                color,
                1.4,
            );
            self.fill_circle(cx, cy, (s * 0.11).max(1.5), color);
        }
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        if !self.g.is_null() {
            unsafe {
                GdipDeleteGraphics(self.g);
            }
        }
    }
}

fn matches_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

unsafe fn make_round_pen(color: Color, width: f32) -> *mut GpPen {
    let mut pen: *mut GpPen = null_mut();
    unsafe {
        GdipCreatePen1(color.argb(), width, UnitPixel, &mut pen);
        if !pen.is_null() {
            GdipSetPenStartCap(pen, LineCapRound);
            GdipSetPenEndCap(pen, LineCapRound);
            GdipSetPenLineJoin(pen, LineJoinRound);
        }
    }
    pen
}

fn build_round_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> *mut GpPath {
    let mut path: *mut GpPath = null_mut();
    unsafe {
        GdipCreatePath(FillModeWinding, &mut path);
        if path.is_null() {
            return null_mut();
        }
        let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
        let d = r * 2.0;
        if d <= 0.5 {
            GdipAddPathLine(path, x, y, x + w, y);
            GdipAddPathLine(path, x + w, y, x + w, y + h);
            GdipAddPathLine(path, x + w, y + h, x, y + h);
            GdipClosePathFigure(path);
        } else {
            GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);
        }
    }
    path
}
