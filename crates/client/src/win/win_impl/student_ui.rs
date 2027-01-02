// SPDX-License-Identifier: GPL-3.0-or-later
//! Teacher message window of the helper. It never takes the focus from the program the student
//! works in.

use super::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{HWND_DESKTOP, WM_LBUTTONUP};

/// Unread messages; the newest is on the screen.
static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());
static NOTICE_HWND: AtomicIsize = AtomicIsize::new(0);

const MAX_NOTICES: usize = 20;
const TICK: usize = 1;

struct Notice {
    text: String,
    link: Option<String>,
    until: Option<Instant>,
}

pub(super) fn show_notice(text: String, timeout_s: Option<u32>) {
    let link = text.split_whitespace().find(|tok| is_safe_message_url(tok)).map(str::to_owned);
    let until = timeout_s.filter(|s| *s > 0).map(|s| Instant::now() + Duration::from_secs(u64::from(s)));
    if let Ok(mut notices) = NOTICES.lock() {
        if notices.len() >= MAX_NOTICES {
            notices.remove(0);
        }
        notices.push(Notice { text, link, until });
    }
    let hwnd = notice_window();
    if !hwnd.0.is_null() {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_NOTICE, WPARAM(0), LPARAM(0)) };
    }
}

pub(super) fn notice_window() -> HWND {
    HWND(NOTICE_HWND.load(Ordering::SeqCst) as *mut _)
}

/// Creates the window hidden. Must run on the thread with the message loop.
pub(super) unsafe fn create_notice_window(hinst: windows::Win32::Foundation::HINSTANCE) -> Result<(), String> {
    let (class, title) = (wide("ELabNoticeWindow"), wide("ELab — Öğretmenin mesajı"));
    unsafe {
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(notice_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            10,
            10,
            Some(HWND_DESKTOP),
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("Mesaj penceresi oluşturulamadı: {e}"))?;
        paint::dark_frame(hwnd);
        NOTICE_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    }
    Ok(())
}

fn dpi_of(hwnd: HWND) -> i32 {
    (unsafe { GetDpiForWindow(hwnd) } as i32).max(96)
}

fn screen_size() -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{SM_CXSCREEN, SM_CYSCREEN};
    unsafe { (GetSystemMetrics(SM_CXSCREEN).max(640), GetSystemMetrics(SM_CYSCREEN).max(480)) }
}

/// Layout of the message on top, its text and how many more wait.
unsafe fn current_notice(hwnd: HWND) -> Option<(paint::NoticeLayout, String, Option<String>, usize)> {
    let (text, link, waiting) = {
        let notices = NOTICES.lock().ok()?;
        let top = notices.last()?;
        // A browser that opens behind the lock screen would be no help.
        let link = top.link.clone().filter(|_| !LOCK_ACTIVE.load(Ordering::Relaxed));
        (top.text.clone(), link, notices.len() - 1)
    };
    unsafe {
        let dc = GetDC(Some(hwnd));
        let layout = paint::notice_layout(dc, dpi_of(hwnd), screen_size().1 * 7 / 10, &text, link.is_some());
        ReleaseDC(Some(hwnd), dc);
        Some((layout, text, link, waiting))
    }
}

unsafe fn refresh_notice(hwnd: HWND) {
    unsafe {
        let Some((layout, ..)) = current_notice(hwnd) else {
            let _ = KillTimer(Some(hwnd), TICK);
            let _ = ShowWindow(hwnd, SW_HIDE);
            return;
        };
        let (sw, sh) = screen_size();
        let (x, y) = ((sw - layout.width) / 2, ((sh - layout.height) / 3).max(0));
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, layout.width, layout.height, flags);
        let _ = InvalidateRect(Some(hwnd), None, false);
        SetTimer(Some(hwnd), TICK, 500, None);
    }
}

fn close_top_notice() {
    if let Ok(mut notices) = NOTICES.lock() {
        notices.pop();
    }
}

fn inside(rc: &RECT, x: i32, y: i32) -> bool {
    (rc.left..rc.right).contains(&x) && (rc.top..rc.bottom).contains(&y)
}

unsafe extern "system" fn notice_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_NOTICE => {
            unsafe { refresh_notice(hwnd) };
            LRESULT(0)
        }
        WM_TIMER => {
            let now = Instant::now();
            let expired = NOTICES.lock().is_ok_and(|mut notices| {
                let before = notices.len();
                notices.retain(|n| n.until.is_none_or(|until| until > now));
                notices.len() != before
            });
            if expired {
                unsafe { refresh_notice(hwnd) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
            if let Some((layout, _, link, _)) = unsafe { current_notice(hwnd) } {
                let open = layout.open.is_some_and(|rc| inside(&rc, x, y));
                if let Some(url) = link.filter(|_| open) {
                    std::thread::spawn(move || lesson::shell_open(&url));
                }
                if open || inside(&layout.ok, x, y) {
                    close_top_notice();
                    unsafe { refresh_notice(hwnd) };
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some((layout, text, _, waiting)) = current_notice(hwnd) {
                paint::buffered(hdc, rc, |dc| paint::notice_card(dc, dpi_of(hwnd), &layout, &text, waiting));
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
