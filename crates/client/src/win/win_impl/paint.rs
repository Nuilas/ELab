// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing of what the student sees from ELab: lock screen, teacher message, countdown.
//! Pure GDI on the device context it gets, without any window state.

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FillRect, HDC,
    OUT_DEFAULT_PRECIS, PS_SOLID, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::core::PCWSTR;

const TEXT_FONT: &str = "Segoe UI";
/// On every Windows 10 and 11.
const ICON_FONT: &str = "Segoe MDL2 Assets";
const ICON_LOCK: &str = "\u{E72E}";
const ICON_MESSAGE: &str = "\u{E8BD}";
const ICON_TIMER: &str = "\u{E916}";

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | (g << 8) | (b << 16))
}

const NIGHT: COLORREF = rgb(0x12, 0x1A, 0x24);
const NIGHT_TEXT: COLORREF = rgb(0xF0, 0xF5, 0xFF);
const NIGHT_MUTED: COLORREF = rgb(0x9A, 0xAA, 0xBF);
const ACCENT: COLORREF = rgb(0x1F, 0x5F, 0xD0);
const ACCENT_ON_NIGHT: COLORREF = rgb(0x6F, 0xA8, 0xFF);
const WHITE: COLORREF = rgb(0xFF, 0xFF, 0xFF);
const INK: COLORREF = rgb(0x1B, 0x23, 0x30);
const LINE: COLORREF = rgb(0xC4, 0xCE, 0xDC);
const AMBER: COLORREF = rgb(0xFF, 0xC1, 0x4D);
const RED: COLORREF = rgb(0xC4, 0x24, 0x2B);

/// Seconds before the end in which the countdown changes its colour.
const LAST_SECONDS: u64 = 60;

pub const NOTICE_WIDTH: i32 = 480;
pub const TIMER_HEIGHT: i32 = 52;

pub fn px(dpi: i32, v: i32) -> i32 {
    v * dpi / 96
}

fn inset(rc: RECT, by: i32) -> RECT {
    RECT { left: rc.left + by, top: rc.top + by, right: rc.right - by, bottom: rc.bottom - by }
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
    let name: Vec<u16> = face.name.encode_utf16().chain([0]).collect();
    unsafe {
        let font = CreateFontW(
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
            CLEARTYPE_QUALITY,
            u32::from(FF_DONTCARE.0),
            PCWSTR(name.as_ptr()),
        );
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, color);
        let height = DrawTextW(dc, &mut chars, rc, format | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        height
    }
}

unsafe fn fill(dc: HDC, rc: &RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, rc, brush);
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn round_box(dc: HDC, rc: &RECT, fill: COLORREF, line: COLORREF, radius: i32) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, line);
        let (old_brush, old_pen) = (SelectObject(dc, brush.into()), SelectObject(dc, pen.into()));
        let _ = RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

/// Draws into memory first, so that a window that repaints every second does not flicker.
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
    let icon = Face { name: ICON_FONT, px: px(dpi, 56), weight: 400 };
    let wrap = DT_CENTER | DT_WORDBREAK;
    unsafe {
        fill(dc, &rc, NIGHT);
        let mut measured = column(0, 0);
        text(dc, headline, big, NIGHT_TEXT, &mut measured, wrap | DT_CALCRECT);
        let max = (rc.bottom - rc.top) * 6 / 10;
        let headline_h = (measured.bottom - measured.top).min(max);
        let (icon_h, gap, sub_h) = (px(dpi, 64), px(dpi, 24), px(dpi, 28));
        let mut y = rc.top + (rc.bottom - rc.top - icon_h - headline_h - sub_h - 2 * gap) / 2;
        text(dc, ICON_LOCK, icon, ACCENT_ON_NIGHT, &mut column(y, icon_h), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        y += icon_h + gap;
        text(dc, headline, big, NIGHT_TEXT, &mut column(y, headline_h), wrap);
        y += headline_h + gap;
        text(dc, sub, small, NIGHT_MUTED, &mut column(y, sub_h), DT_CENTER | DT_SINGLELINE | DT_VCENTER);
    }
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
        text(dc, message, body_face(dpi), INK, &mut measured, DT_LEFT | DT_WORDBREAK | DT_CALCRECT)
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
    let label = Face { name: TEXT_FONT, px: px(dpi, 15), weight: 600 };
    let centered = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
    let title = match waiting {
        0 => "Öğretmenin mesajı".to_owned(),
        n => format!("Öğretmenin mesajı · {n} mesaj daha var"),
    };
    unsafe {
        fill(dc, &card, ACCENT);
        fill(dc, &inset(card, px(dpi, 1).max(1)), WHITE);
        fill(dc, &RECT { bottom: px(dpi, 4), ..card }, ACCENT);
        let icon = Face { name: ICON_FONT, px: px(dpi, 18), weight: 400 };
        let line = DT_LEFT | DT_SINGLELINE | DT_VCENTER;
        text(dc, ICON_MESSAGE, icon, ACCENT, &mut l.head.clone(), line);
        text(dc, &title, label, ACCENT, &mut RECT { left: l.head.left + px(dpi, 28), ..l.head }, line);
        text(dc, message, body_face(dpi), INK, &mut l.body.clone(), DT_LEFT | DT_WORDBREAK);
        round_box(dc, &l.ok, ACCENT, ACCENT, px(dpi, 8));
        text(dc, "Tamam", label, WHITE, &mut l.ok.clone(), centered);
        if let Some(open) = l.open {
            round_box(dc, &open, WHITE, LINE, px(dpi, 8));
            text(dc, "Bağlantıyı aç", label, ACCENT, &mut open.clone(), centered);
        }
    }
}

pub fn clock_text(left: u64) -> String {
    match left / 3600 {
        0 => format!("{:02}:{:02}", left / 60, left % 60),
        hours => format!("{hours}:{:02}:{:02}", left / 60 % 60, left % 60),
    }
}

fn timer_faces(dpi: i32) -> (Face, Face) {
    (
        Face { name: TEXT_FONT, px: px(dpi, 26), weight: 700 },
        Face { name: TEXT_FONT, px: px(dpi, 16), weight: 400 },
    )
}

fn timer_clock(left: u64) -> String {
    if left == 0 { "Süre doldu".to_owned() } else { clock_text(left) }
}

/// Width of the countdown for this text. Digits keep their width, so it does not tremble.
///
/// # Safety
/// `dc` must be a valid device context.
pub unsafe fn timer_width(dc: HDC, dpi: i32, label: &str, left: u64) -> i32 {
    let (clock_face, label_face) = timer_faces(dpi);
    let measure = |s: &str, face: Face| {
        let mut rc = RECT::default();
        unsafe { text(dc, s, face, WHITE, &mut rc, DT_SINGLELINE | DT_CALCRECT) };
        rc.right - rc.left
    };
    let digits: String = timer_clock(left).chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect();
    let label_w = if label.is_empty() { 0 } else { measure(label, label_face).min(px(dpi, 420)) + px(dpi, 14) };
    px(dpi, 18 + 24 + 12 + 20) + measure(&digits, clock_face) + label_w
}

/// # Safety
/// `dc` must be a valid device context that covers `rc`.
pub unsafe fn timer_pill(dc: HDC, rc: RECT, dpi: i32, label: &str, left: u64) {
    let (clock_face, label_face) = timer_faces(dpi);
    let (back, clock_color, soft) = match left {
        0 => (RED, WHITE, WHITE),
        1..=LAST_SECONDS => (NIGHT, AMBER, NIGHT_TEXT),
        _ => (NIGHT, WHITE, NIGHT_MUTED),
    };
    let line = DT_LEFT | DT_SINGLELINE | DT_VCENTER;
    let icon = Face { name: ICON_FONT, px: px(dpi, 22), weight: 400 };
    unsafe {
        fill(dc, &rc, back);
        let mut at = RECT { left: rc.left + px(dpi, 18), ..rc };
        text(dc, ICON_TIMER, icon, clock_color, &mut at.clone(), line);
        at.left += px(dpi, 24 + 12);
        let clock = timer_clock(left);
        text(dc, &clock, clock_face, clock_color, &mut at.clone(), line);
        if !label.is_empty() {
            let mut measured = RECT::default();
            text(dc, &clock, clock_face, clock_color, &mut measured, DT_SINGLELINE | DT_CALCRECT);
            at.left += measured.right - measured.left + px(dpi, 14);
            at.right -= px(dpi, 18);
            text(dc, label, label_face, soft, &mut at, line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_shows_hours_only_when_needed() {
        assert_eq!(clock_text(5), "00:05");
        assert_eq!(clock_text(10 * 60), "10:00");
        assert_eq!(clock_text(3600 + 2 * 60 + 3), "1:02:03");
        assert_eq!(timer_clock(0), "Süre doldu");
    }
}
