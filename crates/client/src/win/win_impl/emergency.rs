// SPDX-License-Identifier: GPL-3.0-or-later
//! Look and layout of the emergency password window (Ctrl+Shift+F7). What its buttons do is in
//! `wnd_procs::emergency_wnd_proc`; the password is checked by the service.

use super::*;
use std::sync::atomic::AtomicI32;
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::Graphics::Gdi::{DC_BRUSH, GetStockObject, SetBkColor, SetDCBrushColor};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETPASSWORDCHAR, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, GetDlgCtrlID, GetDlgItem, SWP_NOZORDER, WINDOW_STYLE, WM_SETFONT, WS_CLIPCHILDREN,
};

const ID_LBL_PROMPT: isize = 206;
const WIDTH: i32 = 460;
const HEIGHT: i32 = 206;

static DPI: AtomicI32 = AtomicI32::new(0);
static FONT: AtomicIsize = AtomicIsize::new(0);

const fn at(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT { left, top, right: left + width, bottom: top + height }
}

/// The box around the password; the edit control itself has no border.
const FIELD: RECT = at(20, 46, 420, 36);

/// Controls with their place at 96 dpi, in the order of the Tab key.
const CONTROLS: [(isize, &str, &str, RECT); 6] = [
    (ID_LBL_PROMPT, "STATIC", "Öğretmen acil durum parolası:", at(20, 18, 420, 22)),
    (ID_EDIT_PASS, "EDIT", "", at(32, 54, 396, 20)),
    (ID_BTN_UNLOCK, "BUTTON", "Kilidi Aç", at(20, 98, 110, 34)),
    (ID_BTN_UNBLOCK, "BUTTON", "Kilit + USB/İnternet Aç", at(138, 98, 200, 34)),
    (ID_BTN_CANCEL, "BUTTON", "İptal", at(346, 98, 94, 34)),
    (ID_LBL_STATUS, "STATIC", "", at(20, 148, 420, 42)),
];

fn scaled(rc: RECT, dpi: i32) -> RECT {
    let px = |v| paint::px(dpi, v);
    RECT { left: px(rc.left), top: px(rc.top), right: px(rc.right), bottom: px(rc.bottom) }
}

fn current_dpi() -> i32 {
    DPI.load(Ordering::Relaxed).max(96)
}

/// Creates the window hidden. Must run on the thread with the message loop.
pub(super) unsafe fn create(hinst: HINSTANCE, icon: HICON) -> Result<HWND, String> {
    let (class, title) = (wide("ELabEmergencyWindow"), wide("ELab — Acil Durum Paneli"));
    unsafe {
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(emergency_wnd_proc),
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            0,
            0,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("Acil durum penceresi oluşturulamadı: {e}"))?;
        paint::dark_frame(hwnd);
        for (id, class, label, _) in CONTROLS {
            let style = match class {
                "EDIT" => WS_TABSTOP | WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
                "BUTTON" => WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                _ => WINDOW_STYLE(0),
            };
            let (class, label) = (wide(class), wide(label));
            let child = CreateWindowExW(
                Default::default(),
                PCWSTR(class.as_ptr()),
                PCWSTR(label.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(hinst),
                None,
            )
            .map_err(|e| format!("Acil durum penceresinin alanı oluşturulamadı: {e}"))?;
            match id {
                ID_EDIT_PASS => {
                    SendMessageW(child, EM_SETPASSWORDCHAR, Some(WPARAM(0x25CF)), None);
                    EMERGENCY_EDIT_HWND.store(child.0 as isize, Ordering::SeqCst);
                }
                ID_LBL_STATUS => EMERGENCY_STATUS_HWND.store(child.0 as isize, Ordering::SeqCst),
                _ => {}
            }
        }
        EMERGENCY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        fit_to_scale(hwnd);
        Ok(hwnd)
    }
}

/// Lays the window out again when the scale of the screen is not the one it was made for.
pub(super) unsafe fn fit_to_scale(hwnd: HWND) {
    let dpi = (unsafe { GetDpiForWindow(hwnd) } as i32).max(96);
    if DPI.load(Ordering::Relaxed) != dpi {
        unsafe { lay_out(hwnd, dpi) };
    }
}

unsafe fn lay_out(hwnd: HWND, dpi: i32) {
    DPI.store(dpi, Ordering::Relaxed);
    unsafe {
        let mut frame = scaled(at(0, 0, WIDTH, HEIGHT), dpi);
        let _ = AdjustWindowRectExForDpi(&mut frame, WS_CAPTION | WS_SYSMENU, false, WS_EX_TOPMOST, dpi as u32);
        let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) + (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024) - w) / 2;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN) + (GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768) - h) / 2;
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        let font = paint::control_font(dpi);
        for (id, _, _, place) in CONTROLS {
            if let Ok(child) = GetDlgItem(Some(hwnd), id as i32) {
                let rc = scaled(place, dpi);
                let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                let _ = SetWindowPos(child, None, rc.left, rc.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
        let old = HGDIOBJ(FONT.swap(font.0 as isize, Ordering::Relaxed) as *mut _);
        if !old.is_invalid() {
            let _ = DeleteObject(old);
        }
    }
}

/// Which button Enter presses: the focused one, otherwise "Kilidi Aç". Windows does not work that
/// out for buttons an application draws itself.
pub(super) fn enter_presses(focused: isize) -> isize {
    match focused {
        ID_BTN_UNBLOCK | ID_BTN_CANCEL => focused,
        _ => ID_BTN_UNLOCK,
    }
}

pub(super) unsafe fn focused_control() -> isize {
    unsafe { GetDlgCtrlID(GetFocus()) as isize }
}

/// The edit control is smaller than the box around it: a click on the rest of the box counts too.
pub(super) fn in_field(x: i32, y: i32) -> bool {
    let rc = scaled(FIELD, current_dpi());
    (rc.left..rc.right).contains(&x) && (rc.top..rc.bottom).contains(&y)
}

pub(super) unsafe fn redraw_field(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), Some(&scaled(FIELD, current_dpi())), false);
    }
}

pub(super) unsafe fn draw_background(dc: HDC, rc: RECT) {
    let dpi = current_dpi();
    unsafe { paint::password_panel(dc, rc, dpi, scaled(FIELD, dpi), focused_control() == ID_EDIT_PASS) };
}

/// # Safety
/// `item` must come from `WM_DRAWITEM`.
pub(super) unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    let id = item.CtlID as isize;
    let Some((.., label, _)) = CONTROLS.iter().find(|c| c.0 == id) else { return };
    let has = |flag| item.itemState.0 & flag != 0;
    let look = paint::ButtonLook {
        primary: id == ID_BTN_UNLOCK,
        pressed: has(ODS_SELECTED.0),
        focused: has(ODS_FOCUS.0) && !has(ODS_NOFOCUSRECT.0),
    };
    unsafe {
        paint::buffered(item.hDC, item.rcItem, |dc| paint::button(dc, &item.rcItem, current_dpi(), label, look));
    }
}

/// Colours of the password field and the two texts; the result is the brush behind them.
pub(super) unsafe fn control_colors(dc: HDC, field: bool) -> LRESULT {
    let (text, back) = paint::control_colors(field);
    unsafe {
        SetTextColor(dc, text);
        SetBkColor(dc, back);
        SetDCBrushColor(dc, back);
        LRESULT(GetStockObject(DC_BRUSH).0 as isize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_presses_the_focused_button_and_otherwise_unlocks() {
        assert_eq!(enter_presses(ID_EDIT_PASS), ID_BTN_UNLOCK);
        assert_eq!(enter_presses(0), ID_BTN_UNLOCK);
        assert_eq!(enter_presses(ID_BTN_UNBLOCK), ID_BTN_UNBLOCK);
        assert_eq!(enter_presses(ID_BTN_CANCEL), ID_BTN_CANCEL);
    }

    #[test]
    fn controls_stay_apart_and_their_labels_fit_at_every_scale() {
        for dpi in [96, 120, 144, 192] {
            let window = scaled(at(0, 0, WIDTH, HEIGHT), dpi);
            let places: Vec<RECT> = CONTROLS.iter().map(|c| scaled(c.3, dpi)).collect();
            for (i, a) in places.iter().enumerate() {
                assert!(a.left > 0 && a.top > 0 && a.right < window.right && a.bottom < window.bottom);
                for b in &places[i + 1..] {
                    assert!(a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top);
                }
            }
            for (id, class, label, place) in CONTROLS {
                let rc = scaled(place, dpi);
                let needed = unsafe { paint::label_width(dpi, label) };
                assert!(class == "EDIT" || needed < rc.right - rc.left, "{id} at {dpi}: {needed}");
            }
        }
    }

    /// Pictures of the student's windows for a look at the design. The password window
    /// is far outside the screen and nothing is hooked: `ELAB_SNAP_DIR=… cargo test -p elab-client student_windows -- --ignored`.
    #[test]
    #[ignore = "writes pictures"]
    fn student_windows_as_pictures() {
        use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow};
        use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, PM_REMOVE, PeekMessageW, SW_SHOWNOACTIVATE};
        let dir = PathBuf::from(std::env::var("ELAB_SNAP_DIR").unwrap());
        let save = |name: &str, w: i32, h: i32, draw: &dyn Fn(HDC)| {
            let bgra = unsafe { paint::picture(w, h, draw) };
            let mut file = b"BM".to_vec();
            file.extend((54 + bgra.len() as u32).to_le_bytes());
            file.extend([0; 4]);
            file.extend(54u32.to_le_bytes());
            file.extend(40u32.to_le_bytes());
            file.extend(w.to_le_bytes());
            file.extend((-h).to_le_bytes());
            file.extend([1, 0, 32, 0]);
            file.extend([0; 24]);
            file.extend(bgra);
            std::fs::write(dir.join(format!("{name}.bmp")), file).unwrap();
        };
        let long = "Sınav başladı. Telefonlarınızı çantanıza koyun, sıranızın üstünde yalnız kalem kalsın; \
                    sorularınız için elinizi kaldırın.";
        for (name, w, h, dpi, note) in [
            ("kilit", 1920, 1080, 96, ""),
            ("kilit-yazi", 1366, 768, 96, long),
            ("kilit-150", 1920, 1080, 144, "Lütfen tahtaya bakın"),
        ] {
            save(name, w, h, &|dc| unsafe {
                paint::lock_screen(dc, RECT { left: 0, top: 0, right: w, bottom: h }, dpi, note);
            });
        }
        for (name, w, h, dpi, problem) in [
            ("ad", 1920, 1080, 96, ""),
            ("ad-hata", 1366, 768, 96, "Adınızı ve soyadınızı, arada boşlukla ve yalnız harfle yazın."),
            ("ad-150", 1920, 1080, 144, ""),
        ] {
            save(name, w, h, &|dc| unsafe {
                let rc = RECT { left: 0, top: 0, right: w, bottom: h };
                paint::name_screen(dc, rc, dpi, true, problem);
                let look = paint::ButtonLook { primary: true, ..Default::default() };
                paint::button(dc, &paint::name_layout(rc, dpi).button, dpi, "Devam", look);
            });
        }
        for (name, dpi, message, link, waiting) in [
            ("mesaj", 96, "Dosyanızı kaydedip masaüstüne dönün.", false, 0),
            ("mesaj-baglanti", 96, "Bugünkü etkinlik: https://example.org/etkinlik\nBitirince elinizi kaldırın.", true, 2),
            ("mesaj-150", 144, long, false, 0),
        ] {
            let l = unsafe {
                let dc = GetDC(None);
                let l = paint::notice_layout(dc, dpi, 700, message, link);
                ReleaseDC(None, dc);
                l
            };
            save(name, l.width, l.height, &|dc| unsafe { paint::notice_card(dc, dpi, &l, message, waiting) });
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let hwnd = create(hinst.into(), HICON::default()).unwrap();
            let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
            let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
            for (name, dpi, typed, text) in [
                ("acil", 96, "", "Parola doğrulaması Session 0 servisinde yapılır (5 yanlışta kilitlenir)."),
                ("acil-dolu", 96, "ornek", "Doğrulanıyor..."),
                ("acil-150", 144, "ornek", "5 hatalı deneme: Acil panel 5 dk kilitlendi."),
            ] {
                lay_out(hwnd, dpi);
                let _ = SetWindowPos(hwnd, None, -9000, -9000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let (typed, text) = (wide(typed), wide(text));
                SetWindowTextW(edit, PCWSTR(typed.as_ptr())).unwrap();
                SetWindowTextW(status, PCWSTR(text.as_ptr())).unwrap();
                // Until everything is drawn and the compositor has taken it over.
                let end = Instant::now() + Duration::from_millis(300);
                while Instant::now() < end {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let rc = scaled(at(0, 0, WIDTH, HEIGHT), dpi);
                save(name, rc.right, rc.bottom, &|dc| {
                    // With what the compositor shows, as on the student's screen.
                    PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | 2)).unwrap();
                });
            }
            let _ = DestroyWindow(hwnd);
        }
    }
}
