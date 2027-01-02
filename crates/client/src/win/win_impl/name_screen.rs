// SPDX-License-Identifier: GPL-3.0-or-later
//! Asks the student for their name after every logon. The screen covers everything and stays until
//! a name is given; only the lock screen, a broadcast, a teacher's message and the emergency password
//! window come above it. The name is what the student claims: it is shown to the teacher, nothing
//! else goes by it.

use super::*;
use elab_proto::validate::{STUDENT_NAME_MAX_CHARS, clean_student_name};
use std::sync::atomic::AtomicI32;
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Security::{TOKEN_STATISTICS, TokenStatistics};
use windows::Win32::System::Registry::{REG_OPTION_VOLATILE, REG_SZ, RRF_RT_REG_SZ};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, GW_HWNDPREV, GetDlgItem, GetWindow, GetWindowRect, HWND_DESKTOP, IsIconic, SC_CLOSE, SC_MINIMIZE, SC_MOVE,
    SC_SIZE, SWP_NOZORDER, WINDOW_STYLE, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_DRAWITEM, WM_LBUTTONDOWN, WM_SETFONT, WM_SYSCOMMAND, WS_CLIPCHILDREN,
};

/// `IsDialogMessageW` sends this id when Enter is pressed.
const ID_DONE: isize = 1;
const ID_NAME: isize = 301;
const TICK: usize = 1;
/// Lives in memory only and goes with the logon: nothing about the student is left on the disk.
const KEY: &str = r"Software\ELabOturum";

/// The name screen is up: keys that lead away from it are blocked.
pub(super) static ASKING: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static FONT: AtomicIsize = AtomicIsize::new(0);
static LAID_OUT_FOR: AtomicI32 = AtomicI32::new(0);
static GIVEN: Mutex<String> = Mutex::new(String::new());
static PROBLEM: Mutex<&str> = Mutex::new("");

/// The name given on this logon, `None` while there is none.
pub(super) fn given() -> Option<String> {
    GIVEN.lock().ok().map(|g| g.clone()).filter(|n| !n.is_empty())
}

fn window() -> HWND {
    HWND(WINDOW.load(Ordering::Relaxed) as *mut _)
}

/// The student may not type into a program behind the name screen.
pub(super) fn keys_go_elsewhere() -> bool {
    let hwnd = window();
    if !ASKING.load(Ordering::Relaxed) || unsafe { GetForegroundWindow() } == hwnd {
        return false;
    }
    let _ = unsafe { PostMessageW(Some(hwnd), WM_TIMER, WPARAM(TICK), LPARAM(0)) };
    true
}

/// Id of this logon. Another one means another student, even when the PC was not restarted in
/// between.
fn logon_id() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let (mut info, mut len) = (TOKEN_STATISTICS::default(), 0);
        let size = size_of::<TOKEN_STATISTICS>() as u32;
        let got = GetTokenInformation(token, TokenStatistics, Some((&raw mut info).cast()), size, &mut len);
        let _ = CloseHandle(token);
        got.ok()?;
        Some(format!("{:x}-{:x}", info.AuthenticationId.HighPart, info.AuthenticationId.LowPart))
    }
}

/// The name from before the helper was restarted, e.g. by an update.
fn remembered() -> Option<String> {
    let (key, logon) = (wide(KEY), wide(&logon_id()?));
    let mut buf = [0u16; 2 * STUDENT_NAME_MAX_CHARS + 2];
    let mut bytes = size_of_val(&buf) as u32;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(logon.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    found.ok().ok()?;
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    clean_student_name(&String::from_utf16_lossy(&buf[..end]))
}

/// Should this fail, the name is only asked again after a restart of the helper.
fn remember(name: &str) {
    let Some(logon) = logon_id() else { return };
    let (key, logon) = (wide(KEY), wide(&logon));
    let value: Vec<u8> = wide(name).into_iter().flat_map(u16::to_le_bytes).collect();
    unsafe {
        let mut hkey = HKEY::default();
        let made = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if made.is_ok() {
            let _ = RegSetValueExW(hkey, PCWSTR(logon.as_ptr()), None, REG_SZ, Some(&value));
            let _ = RegCloseKey(hkey);
        }
    }
}

/// Shows the screen unless the name is known from this logon. Must run on the thread with the message
/// loop; `None` = nothing to ask.
pub(super) unsafe fn start(hinst: HINSTANCE) -> Result<Option<HWND>, String> {
    if let Some(name) = remembered() {
        if let Ok(mut g) = GIVEN.lock() {
            *g = name;
        }
        return Ok(None);
    }
    unsafe {
        let hwnd = create(hinst)?;
        // The Ctrl+Alt+Del menu stays as it is, unlike under the lock: whatever it opens ends up behind
        // this screen, and a policy left behind by an ended helper would outlive ELab on the PC.
        ASKING.store(true, Ordering::SeqCst);
        cover_screen(hwnd);
        raise(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        take_keyboard(hwnd);
        SetTimer(Some(hwnd), TICK, 500, None);
        Ok(Some(hwnd))
    }
}

/// Creates the window hidden.
unsafe fn create(hinst: HINSTANCE) -> Result<HWND, String> {
    let (class, title) = (wide("ELabNameWindow"), wide("ELab — Ad Soyad"));
    unsafe {
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(name_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            10,
            10,
            Some(HWND_DESKTOP),
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("Ad ekranı oluşturulamadı: {e}"))?;
        WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
        for (id, class, label, style) in
            [(ID_NAME, "EDIT", "", ES_AUTOHSCROLL as u32), (ID_DONE, "BUTTON", "Devam", BS_OWNERDRAW as u32)]
        {
            let (class, label) = (wide(class), wide(label));
            CreateWindowExW(
                Default::default(),
                PCWSTR(class.as_ptr()),
                PCWSTR(label.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style),
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(id as *mut _)),
                Some(hinst),
                None,
            )
            .map_err(|e| format!("Ad ekranının alanı oluşturulamadı: {e}"))?;
        }
        SendMessageW(field(hwnd), EM_SETLIMITTEXT, Some(WPARAM(STUDENT_NAME_MAX_CHARS)), None);
        Ok(hwnd)
    }
}

fn field(hwnd: HWND) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), ID_NAME as i32) }.unwrap_or_default()
}

fn dpi_of(hwnd: HWND) -> i32 {
    (unsafe { GetDpiForWindow(hwnd) } as i32).max(96)
}

unsafe fn cover_screen(hwnd: HWND) {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        lay_out(hwnd, dpi_of(hwnd));
    }
}

unsafe fn lay_out(hwnd: HWND, dpi: i32) {
    LAID_OUT_FOR.store(dpi, Ordering::Relaxed);
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let l = paint::name_layout(rc, dpi);
        let font = paint::name_font(dpi);
        for (id, rc) in [(ID_NAME, l.edit), (ID_DONE, l.button)] {
            if let Ok(child) = GetDlgItem(Some(hwnd), id as i32) {
                let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
                let _ = SetWindowPos(child, None, rc.left, rc.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            }
        }
        let old = HGDIOBJ(FONT.swap(font.0 as isize, Ordering::Relaxed) as *mut _);
        if !old.is_invalid() {
            let _ = DeleteObject(old);
        }
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

/// Above the windows of other programs, below the other windows of ELab.
unsafe fn raise(hwnd: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let mut lowest = None;
    unsafe {
        for own in [student_ui::notice_window(), stored(&SHOW_HWND), stored(&LOCK_HWND), stored(&KVKK_HWND), stored(&EMERGENCY_HWND)] {
            if !own.is_invalid() && IsWindowVisible(own).as_bool() {
                let _ = SetWindowPos(own, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                lowest.get_or_insert(own);
            }
        }
        // Slipped in below them, so that a message on the screen does not flicker.
        let _ = SetWindowPos(hwnd, lowest.or(Some(HWND_TOPMOST)), 0, 0, 0, 0, flags | SWP_SHOWWINDOW);
    }
}

fn stored(slot: &AtomicIsize) -> HWND {
    HWND(slot.load(Ordering::SeqCst) as *mut _)
}

/// Whether another program has put a window over the screen.
unsafe fn is_covered(hwnd: HWND) -> bool {
    let mut above = hwnd;
    // Windows come and go while the list is walked: never run around in it.
    for _ in 0..500 {
        let Ok(next) = (unsafe { GetWindow(above, GW_HWNDPREV) }) else { return false };
        above = next;
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(above, Some(&mut pid)) };
        if pid != std::process::id() && unsafe { can_be_seen(above) } {
            return true;
        }
    }
    false
}

/// Windows keeps invisible windows of its own (input panel, app frames) on top of everything.
unsafe fn can_be_seen(hwnd: HWND) -> bool {
    let (mut cloaked, mut rc) = (0u32, RECT::default());
    unsafe {
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        let _ = GetWindowRect(hwnd, &mut rc);
        IsWindowVisible(hwnd).as_bool() && cloaked == 0 && rc.right > rc.left && rc.bottom > rc.top
    }
}

/// Something of ELab above this screen needs the keyboard, or has closed it.
fn steps_back() -> bool {
    let emergency = stored(&EMERGENCY_HWND);
    LOCK_ACTIVE.load(Ordering::Relaxed)
        || (SHOW_ACTIVE.load(Ordering::Relaxed) && !SHOW_WINDOWED.load(Ordering::Relaxed))
        || (!emergency.is_invalid() && unsafe { IsWindowVisible(emergency) }.as_bool())
}

unsafe fn take_keyboard(hwnd: HWND) {
    unsafe {
        if !steps_back() && GetForegroundWindow() != hwnd {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(field(hwnd)));
        }
    }
}

unsafe fn submit(hwnd: HWND) {
    unsafe {
        let mut buf = [0u16; 2 * STUDENT_NAME_MAX_CHARS + 2];
        let len = GetWindowTextW(field(hwnd), &mut buf) as usize;
        let Some(name) = clean_student_name(&String::from_utf16_lossy(&buf[..len])) else {
            set_problem(hwnd, "Adınızı ve soyadınızı, arada boşlukla ve yalnız harfle yazın.");
            let _ = SetFocus(Some(field(hwnd)));
            return;
        };
        remember(&name);
        if let Ok(mut g) = GIVEN.lock() {
            g.clone_from(&name);
        }
        queue_helper_reply(PipeReply::StudentName { name });
        ASKING.store(false, Ordering::SeqCst);
        let _ = KillTimer(Some(hwnd), TICK);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn set_problem(hwnd: HWND, words: &'static str) {
    let changed = PROBLEM.lock().is_ok_and(|mut p| std::mem::replace(&mut *p, words) != words);
    if changed {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

unsafe fn draw(hwnd: HWND, dc: HDC) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let problem = PROBLEM.lock().map(|p| *p).unwrap_or_default();
        let focused = GetFocus() == field(hwnd);
        paint::buffered(dc, rc, |dc| paint::name_screen(dc, rc, LAID_OUT_FOR.load(Ordering::Relaxed).max(96), focused, problem));
    }
}

unsafe extern "system" fn name_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => unsafe {
            if ASKING.load(Ordering::Relaxed) {
                if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                    cover_screen(hwnd);
                }
                if is_covered(hwnd) {
                    raise(hwnd);
                }
                take_keyboard(hwnd);
            }
            LRESULT(0)
        },
        WM_COMMAND => unsafe {
            match ((wparam.0 & 0xFFFF) as isize, (wparam.0 >> 16) as u32) {
                (ID_DONE, _) => submit(hwnd),
                (ID_NAME, what) => {
                    use windows::Win32::UI::WindowsAndMessaging::{EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS};
                    match what {
                        EN_CHANGE => set_problem(hwnd, ""),
                        EN_SETFOCUS | EN_KILLFOCUS => {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        _ => {}
                    }
                }
                // Escape and everything else leave the screen where it is.
                _ => {}
            }
            LRESULT(0)
        },
        WM_CLOSE => LRESULT(0),
        WM_SYSCOMMAND if matches!((wparam.0 & 0xFFF0) as u32, SC_CLOSE | SC_MINIMIZE | SC_MOVE | SC_SIZE) => LRESULT(0),
        WM_DISPLAYCHANGE | WM_DPICHANGED => unsafe {
            cover_screen(hwnd);
            LRESULT(0)
        },
        WM_LBUTTONDOWN => unsafe {
            let _ = SetFocus(Some(field(hwnd)));
            LRESULT(0)
        },
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            draw(hwnd, hdc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_DRAWITEM => unsafe {
            let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
            let has = |flag| item.itemState.0 & flag != 0;
            let look = paint::ButtonLook {
                primary: true,
                pressed: has(ODS_SELECTED.0),
                focused: has(ODS_FOCUS.0) && !has(ODS_NOFOCUSRECT.0),
            };
            let dpi = LAID_OUT_FOR.load(Ordering::Relaxed).max(96);
            paint::buffered(item.hDC, item.rcItem, |dc| paint::button(dc, &item.rcItem, dpi, "Devam", look));
            LRESULT(1)
        },
        WM_CTLCOLOREDIT | WM_CTLCOLORBTN => unsafe {
            emergency::control_colors(HDC(wparam.0 as *mut _), msg == WM_CTLCOLOREDIT)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_on_small_screens_and_at_every_scale() {
        for (w, h, dpi) in [(1024, 768, 96), (1366, 768, 120), (1366, 768, 144), (1920, 1080, 192)] {
            let l = paint::name_layout(RECT { left: 0, top: 0, right: w, bottom: h }, dpi);
            assert!(l.field.left > 0 && l.button.right < w && l.button.bottom < h, "{w}x{h} at {dpi}");
            assert!(l.edit.top > l.field.top && l.edit.bottom < l.field.bottom && l.field.bottom < l.button.top);
        }
    }

    #[test]
    fn the_logon_has_an_id_that_stays() {
        assert!(logon_id().is_some());
        assert_eq!(logon_id(), logon_id());
    }

    /// A hidden window: nothing is shown, hooked or stored on the PC that runs the test.
    #[test]
    fn the_screen_stays_until_a_name_is_given() {
        unsafe {
            let hwnd = create(GetModuleHandleW(None).unwrap().into()).unwrap();
            for (msg, wparam) in [(WM_CLOSE, 0), (WM_SYSCOMMAND, SC_MINIMIZE as usize), (WM_SYSCOMMAND, SC_CLOSE as usize), (WM_COMMAND, 2)] {
                SendMessageW(hwnd, msg, Some(WPARAM(wparam)), None);
            }
            assert!(windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool());
            assert!(!IsIconic(hwnd).as_bool());
            let typed = wide("Zeynep");
            SetWindowTextW(field(hwnd), PCWSTR(typed.as_ptr())).unwrap();
            SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(ID_DONE as usize)), None);
            assert_eq!(given(), None, "a first name alone is not enough");
            assert_ne!(*PROBLEM.lock().unwrap(), "");
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        }
    }
}
