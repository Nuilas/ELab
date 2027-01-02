// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing of what the student sees from ELab: lock screen, teacher message, name
//! screen and emergency password window. Pure GDI on the device context it gets, without any window state.
//! The colours are those of the dark theme of the teacher's program (`server-ui` `theme.rs`).

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FillRect, HDC, HFONT,
    OUT_DEFAULT_PRECIS, SRCCOPY, SelectObject, SetBkMode, SetPixelV, SetTextColor, TRANSPARENT,
};
use windows::core::PCWSTR;

const TEXT_FONT: &str = "Segoe UI";
/// On every Windows 10 and 11.
const ICON_FONT: &str = "Segoe MDL2 Assets";
const ICON_LOCK: &str = "\u{E72E}";
const ICON_MESSAGE: &str = "\u{E8BD}";
const ICON_PERSON: &str = "\u{E77B}";

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | (g << 8) | (b << 16))
}

/// Behind everything.
const CANVAS: COLORREF = rgb(0x08, 0x08, 0x08);
/// Windows and the surfaces on the canvas.
const PANEL: COLORREF = rgb(0x16, 0x16, 0x16);
const FIELD: COLORREF = rgb(0x0E, 0x0E, 0x0E);
const BUTTON: COLORREF = rgb(0x24, 0x24, 0x24);
const BUTTON_PRESSED: COLORREF = rgb(0x3A, 0x3A, 0x3A);
const PRIMARY: COLORREF = rgb(0xFF, 0xFF, 0xFF);
const PRIMARY_PRESSED: COLORREF = rgb(0xD0, 0xD0, 0xD0);
const LINE: COLORREF = rgb(0x3A, 0x3A, 0x3A);
const ACCENT: COLORREF = rgb(0x3B, 0x5C, 0xF6);
const TEXT: COLORREF = rgb(0xED, 0xED, 0xED);
const MUTED: COLORREF = rgb(0xA0, 0xA0, 0xA0);
const PROBLEM: COLORREF = rgb(0xFF, 0x8A, 0x80);

pub const NOTICE_WIDTH: i32 = 480;

pub fn px(dpi: i32, v: i32) -> i32 {
    v * dpi / 96
}

#[derive(Clone, Copy)]
struct Face {
    name: &'static str,
    px: i32,
    weight: i32,
}

/// Draws `s` and returns the height it needed. With `DT_CALCRECT` it only measures into `rc`.
unsafe fn text(dc: HDC, s: &str, face: Face, color: COLORREF, rc: &mut RECT, format: DRAW_TEXT_FORMAT) -> i32 {
    let mut chars: Vec<u16> = s.encode_utf16().collect();
    if chars.is_empty() {
        return 0;
    }
    unsafe {
        let font = create_font(face);
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, color);
        let height = DrawTextW(dc, &mut chars, rc, format | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        height
    }
}

unsafe fn create_font(face: Face) -> HFONT {
    let name: Vec<u16> = face.name.encode_utf16().chain([0]).collect();
    unsafe {
        CreateFontW(
            -face.px,
            0,
            0,
            0,
            face.weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            // Thin icon lines get coloured edges with ClearType.
            if face.name == ICON_FONT { ANTIALIASED_QUALITY } else { CLEARTYPE_QUALITY },
            u32::from(FF_DONTCARE.0),
            PCWSTR(name.as_ptr()),
        )
    }
}

unsafe fn fill(dc: HDC, rc: &RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, rc, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn mix(a: COLORREF, b: COLORREF, part: f32) -> COLORREF {
    let channel = |shift: u32| {
        let (a, b) = ((a.0 >> shift & 0xFF) as f32, (b.0 >> shift & 0xFF) as f32);
        ((a + (b - a) * part).round() as u32) << shift
    };
    COLORREF(channel(0) | channel(8) | channel(16))
}

/// A box with a border and round corners on `back`. GDI draws corners without smoothing, so their
/// pixels are worked out here.
unsafe fn round_box(dc: HDC, rc: &RECT, back: COLORREF, inner: COLORREF, line: COLORREF, border: i32, radius: i32) {
    let inside = RECT { left: rc.left + border, top: rc.top + border, right: rc.right - border, bottom: rc.bottom - border };
    unsafe {
        fill(dc, rc, line);
        fill(dc, &inside, inner);
        for y in 0..radius {
            for x in 0..radius {
                let (dx, dy) = (radius as f32 - x as f32 - 0.5, radius as f32 - y as f32 - 0.5);
                let out = dx.hypot(dy) - radius as f32;
                let in_box = (0.5 - out).clamp(0.0, 1.0);
                let in_border = (0.5 - out - border as f32).clamp(0.0, 1.0);
                let color = mix(mix(back, line, in_box), inner, in_border);
                let (right, bottom) = (rc.right - 1 - x, rc.bottom - 1 - y);
                for (x, y) in [(rc.left + x, rc.top + y), (right, rc.top + y), (rc.left + x, bottom), (right, bottom)] {
                    let _ = SetPixelV(dc, x, y, color);
                }
            }
        }
    }
}

fn label_face(dpi: i32) -> Face {
    Face { name: TEXT_FONT, px: px(dpi, 14), weight: 600 }
}

#[derive(Clone, Copy, Default)]
pub struct ButtonLook {
    pub primary: bool,
    pub pressed: bool,
    pub focused: bool,
}

/// # Safety
/// `dc` must be a valid device context.
pub unsafe fn button(dc: HDC, rc: &RECT, dpi: i32, label: &str, look: ButtonLook) {
    let (inner, line, ink) = match (look.primary, look.pressed) {
        (true, false) => (PRIMARY, PRIMARY, PANEL),
        (true, true) => (PRIMARY_PRESSED, PRIMARY_PRESSED, PANEL),
        (false, false) => (BUTTON, LINE, TEXT),
        (false, true) => (BUTTON_PRESSED, LINE, TEXT),
    };
    let (line, border) = if look.focused { (ACCENT, px(dpi, 2)) } else { (line, px(dpi, 1)) };
    unsafe {
        round_box(dc, rc, PANEL, inner, line, border, px(dpi, 6));
        text(dc, label, label_face(dpi), ink, &mut rc.clone(), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
    }
}

/// Everything of the emergency password window except its controls.
///
/// # Safety
/// `dc` must be a valid device context that covers `rc`.
pub unsafe fn password_panel(dc: HDC, rc: RECT, dpi: i32, field: RECT, focused: bool) {
    unsafe {
        fill(dc, &rc, PANEL);
        round_box(dc, &field, PANEL, FIELD, if focused { ACCENT } else { LINE }, px(dpi, 1), px(dpi, 6));
    }
}

/// Text and background of the password field, or of the texts around it.
pub fn control_colors(field: bool) -> (COLORREF, COLORREF) {
    if field { (TEXT, FIELD) } else { (MUTED, PANEL) }
}

/// Font of the controls in the emergency password window. The caller deletes it.
///
/// # Safety
/// Needs nothing but GDI.
pub unsafe fn control_font(dpi: i32) -> HFONT {
    unsafe { create_font(Face { name: TEXT_FONT, px: px(dpi, 14), weight: 400 }) }
}

/// Dark title bar, border and round corners. Windows 10 knows only some of it and ignores the rest.
///
/// # Safety
/// `hwnd` must be a window of this process.
pub unsafe fn dark_frame(hwnd: HWND) {
    let settings = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 1),
        (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32),
        (DWMWA_CAPTION_COLOR, PANEL.0),
        (DWMWA_BORDER_COLOR, LINE.0),
    ];
    for (attribute, value) in settings {
        let _ = unsafe { DwmSetWindowAttribute(hwnd, attribute, (&raw const value).cast(), 4) };
    }
}

/// Draws into memory first, so that a repaint does not flicker.
///
/// # Safety
/// `dc` must be a valid device context that covers `rc`.
pub unsafe fn buffered(dc: HDC, rc: RECT, draw: impl FnOnce(HDC)) {
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    unsafe {
        let mem = CreateCompatibleDC(Some(dc));
        let bitmap = CreateCompatibleBitmap(dc, w, h);
        if mem.is_invalid() || bitmap.is_invalid() {
            draw(dc);
        } else {
            let old = SelectObject(mem, bitmap.into());
            draw(mem);
            let _ = BitBlt(dc, rc.left, rc.top, w, h, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
        }
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
    }
}

/// # Safety
/// `dc` must be a valid device context.
pub unsafe fn lock_screen(dc: HDC, rc: RECT, dpi: i32, note: &str) {
    let (headline, sub) = match note.trim() {
        "" => ("Bilgisayar kilitlendi", "Öğretmeniniz kilidi açınca kaldığınız yerden devam edersiniz."),
        note => (note, "Bilgisayar öğretmen tarafından kilitlendi."),
    };
    let width = (rc.right - rc.left) * 7 / 10;
    let left = rc.left + (rc.right - rc.left - width) / 2;
    let column = |top: i32, height: i32| RECT { left, top, right: left + width, bottom: top + height };
    // A long note gets smaller letters instead of running out of the screen.
    let size = match headline.chars().count() {
        0..=60 => 40,
        61..=160 => 30,
        _ => 22,
    };
    let big = Face { name: TEXT_FONT, px: px(dpi, size), weight: 600 };
    let small = Face { name: TEXT_FONT, px: px(dpi, 18), weight: 400 };
    let icon = Face { name: ICON_FONT, px: px(dpi, 32), weight: 400 };
    let wrap = DT_CENTER | DT_WORDBREAK;
    unsafe {
        fill(dc, &rc, CANVAS);
        let mut measured = column(0, 0);
        text(dc, headline, big, TEXT, &mut measured, wrap | DT_CALCRECT);
        let max = (rc.bottom - rc.top) * 6 / 10;
        let headline_h = (measured.bottom - measured.top).min(max);
        let (icon_h, gap, sub_h) = (px(dpi, 76), px(dpi, 24), px(dpi, 28));
        let mut y = rc.top + (rc.bottom - rc.top - icon_h - headline_h - sub_h - 2 * gap) / 2;
        let middle = (rc.left + rc.right) / 2;
        let tile = RECT { left: middle - icon_h / 2, top: y, right: middle + icon_h / 2, bottom: y + icon_h };
        round_box(dc, &tile, CANVAS, PANEL, LINE, px(dpi, 1), px(dpi, 14));
        text(dc, ICON_LOCK, icon, TEXT, &mut tile.clone(), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        y += icon_h + gap;
        text(dc, headline, big, TEXT, &mut column(y, headline_h), wrap);
        y += headline_h + gap;
        text(dc, sub, small, MUTED, &mut column(y, sub_h), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
    }
}

/// Where everything of the name screen is.
#[derive(Clone, Copy, Debug, Default)]
pub struct NameLayout {
    /// The box around the edit control.
    pub field: RECT,
    pub edit: RECT,
    pub button: RECT,
    card: RECT,
    tile: RECT,
    headline: RECT,
    sub: RECT,
    problem: RECT,
}

pub fn name_layout(screen: RECT, dpi: i32) -> NameLayout {
    let d = |v| px(dpi, v);
    let (width, height, pad) = (d(460), d(364), d(28));
    let left = screen.left + (screen.right - screen.left - width) / 2;
    let top = screen.top + (screen.bottom - screen.top - height) / 2;
    let card = RECT { left, top, right: left + width, bottom: top + height };
    let line = |y: i32, h: i32| RECT { left: left + pad, top: top + d(y), right: card.right - pad, bottom: top + d(y + h) };
    let tile = RECT { left: left + (width - d(56)) / 2, right: left + (width + d(56)) / 2, ..line(28, 56) };
    let field = line(198, 46);
    NameLayout {
        card,
        tile,
        headline: line(100, 34),
        sub: line(138, 46),
        field,
        edit: RECT { left: field.left + d(14), top: field.top + d(11), right: field.right - d(14), bottom: field.top + d(36) },
        problem: line(250, 24),
        button: line(284, 46),
    }
}

/// Everything of the name screen except its controls.
///
/// # Safety
/// `dc` must be a valid device context that covers `rc`.
pub unsafe fn name_screen(dc: HDC, rc: RECT, dpi: i32, focused: bool, problem: &str) {
    let l = name_layout(rc, dpi);
    let face = |px96: i32, weight: i32| Face { name: TEXT_FONT, px: px(dpi, px96), weight };
    let line = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
    unsafe {
        fill(dc, &rc, CANVAS);
        round_box(dc, &l.card, CANVAS, PANEL, LINE, px(dpi, 1), px(dpi, 14));
        round_box(dc, &l.tile, PANEL, BUTTON, LINE, px(dpi, 1), px(dpi, 12));
        text(dc, ICON_PERSON, Face { name: ICON_FONT, px: px(dpi, 24), weight: 400 }, TEXT, &mut l.tile.clone(), line);
        text(dc, "Adınızı ve soyadınızı yazın", face(24, 600), TEXT, &mut l.headline.clone(), line);
        let why = "Öğretmeniniz sizi ekranında bu adla görür.\nYazdıktan sonra bilgisayarı kullanabilirsiniz.";
        text(dc, why, face(14, 400), MUTED, &mut l.sub.clone(), DT_CENTER | DT_WORDBREAK);
        round_box(dc, &l.field, PANEL, FIELD, if focused { ACCENT } else { LINE }, px(dpi, 1), px(dpi, 8));
        text(dc, problem, face(14, 400), PROBLEM, &mut l.problem.clone(), line);
    }
}

/// Font of what the student types as their name. The caller deletes it.
///
/// # Safety
/// Needs nothing but GDI.
pub unsafe fn name_font(dpi: i32) -> HFONT {
    unsafe { create_font(Face { name: TEXT_FONT, px: px(dpi, 18), weight: 400 }) }
}

/// Where everything of a message card is, from its top-left corner.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoticeLayout {
    pub width: i32,
    pub height: i32,
    pub ok: RECT,
    pub open: Option<RECT>,
    head: RECT,
    body: RECT,
}

fn body_face(dpi: i32) -> Face {
    Face { name: TEXT_FONT, px: px(dpi, 18), weight: 400 }
}

/// # Safety
/// `dc` must be a valid device context.
pub unsafe fn notice_layout(dc: HDC, dpi: i32, max_height: i32, message: &str, with_link: bool) -> NoticeLayout {
    let (pad, width) = (px(dpi, 20), px(dpi, NOTICE_WIDTH));
    let head = RECT { left: pad, top: pad, right: width - pad, bottom: pad + px(dpi, 24) };
    let mut body = RECT { left: pad, top: head.bottom + px(dpi, 12), right: width - pad, bottom: 0 };
    let mut measured = body;
    let needed = unsafe {
        text(dc, message, body_face(dpi), TEXT, &mut measured, DT_LEFT | DT_WORDBREAK | DT_CALCRECT)
    };
    let (button_h, gap) = (px(dpi, 36), px(dpi, 18));
    let room = (max_height - body.top - gap - button_h - pad).max(px(dpi, 40));
    body.bottom = body.top + needed.clamp(px(dpi, 26), room);
    let (top, bottom) = (body.bottom + gap, body.bottom + gap + button_h);
    let ok = RECT { left: width - pad - px(dpi, 104), top, right: width - pad, bottom };
    let open = with_link.then(|| {
        let right = ok.left - px(dpi, 10);
        RECT { left: right - px(dpi, 150), top, right, bottom }
    });
    NoticeLayout { width, height: bottom + pad, ok, open, head, body }
}

/// # Safety
/// `dc` must be a valid device context that covers the card.
pub unsafe fn notice_card(dc: HDC, dpi: i32, l: &NoticeLayout, message: &str, waiting: usize) {
    let card = RECT { left: 0, top: 0, right: l.width, bottom: l.height };
    let title = match waiting {
        0 => "Öğretmenin mesajı".to_owned(),
        n => format!("Öğretmenin mesajı · {n} mesaj daha var"),
    };
    unsafe {
        fill(dc, &card, LINE);
        let border = px(dpi, 1);
        fill(dc, &RECT { left: border, top: border, right: card.right - border, bottom: card.bottom - border }, PANEL);
        let icon = Face { name: ICON_FONT, px: px(dpi, 16), weight: 400 };
        let line = DT_LEFT | DT_SINGLELINE | DT_VCENTER;
        text(dc, ICON_MESSAGE, icon, MUTED, &mut l.head.clone(), line);
        text(dc, &title, label_face(dpi), MUTED, &mut RECT { left: l.head.left + px(dpi, 26), ..l.head }, line);
        text(dc, message, body_face(dpi), TEXT, &mut l.body.clone(), DT_LEFT | DT_WORDBREAK);
        button(dc, &l.ok, dpi, "Tamam", ButtonLook { primary: true, ..Default::default() });
        if let Some(open) = l.open {
            button(dc, &open, dpi, "Bağlantıyı aç", ButtonLook::default());
        }
    }
}

/// Width of a label on a button.
///
/// # Safety
/// Needs nothing but GDI.
#[cfg(test)]
pub unsafe fn label_width(dpi: i32, label: &str) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut rc = RECT::default();
        text(dc, label, label_face(dpi), TEXT, &mut rc, DT_LEFT | DT_SINGLELINE | DT_CALCRECT);
        let _ = DeleteDC(dc);
        rc.right
    }
}

/// What `draw` draws, as BGRA from the top row down.
///
/// # Safety
/// `draw` must use the device context only while it runs.
#[cfg(test)]
pub unsafe fn picture(w: i32, h: i32, draw: &dyn Fn(HDC)) -> Vec<u8> {
    use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, GdiFlush};
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bitmap.into());
        draw(dc);
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec();
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        pixels
    }
}
