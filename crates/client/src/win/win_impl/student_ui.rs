// SPDX-License-Identifier: GPL-3.0-or-later
//! Teacher message and countdown windows of the helper. Neither takes the focus from the program
//! the student works in.

use super::*;
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{HWND_DESKTOP, WM_LBUTTONUP};

/// Unread messages; the newest is on the screen.
static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());
static NOTICE_HWND: AtomicIsize = AtomicIsize::new(0);
static COUNTDOWN: Mutex<Option<Countdown>> = Mutex::new(None);
static TIMER_HWND: AtomicIsize = AtomicIsize::new(0);

const MAX_NOTICES: usize = 20;
/// "Süre doldu" stays this long.
const TIME_UP_FOR: Duration = Duration::from_secs(20);
const TICK: usize = 1;

struct Notice {
    text: String,
    link: Option<String>,
    until: Option<Instant>,
}

struct Countdown {
    end: Instant,
    label: String,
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
    post(&NOTICE_HWND, WM_APP_NOTICE);
}

pub(super) fn show_countdown(seconds: u32, label: String) {
    if let Ok(mut countdown) = COUNTDOWN.lock() {
        *countdown = (seconds > 0)
            .then(|| Countdown { end: Instant::now() + Duration::from_secs(u64::from(seconds)), label });
    }
    post(&TIMER_HWND, WM_APP_TIMER);
}

fn post(window: &AtomicIsize, message: u32) {
    let hwnd = HWND(window.load(Ordering::SeqCst) as *mut _);
    if !hwnd.0.is_null() {
        let _ = unsafe { PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0)) };
    }
}

/// Creates both windows hidden. Must run on the thread with the message loop.
pub(super) unsafe fn create_student_windows(
    hinst: windows::Win32::Foundation::HINSTANCE,
) -> Result<(), String> {
    let (notice_cls, timer_cls) = (wide("ELabNoticeWindow"), wide("ELabTimerWindow"));
    unsafe {
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(notice_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(notice_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&class);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(timer_wnd_proc),
            lpszClassName: PCWSTR(timer_cls.as_ptr()),
            ..class
        });
        let quiet = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let create = |ex, class: &[u16], title: &str| {
            let title = wide(title);
            CreateWindowExW(
                ex,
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
        };
        let notice = create(quiet, &notice_cls, "ELab — Öğretmenin mesajı")
            .map_err(|e| format!("Mesaj penceresi oluşturulamadı: {e}"))?;
        NOTICE_HWND.store(notice.0 as isize, Ordering::SeqCst);
        // Clicks go through the countdown to whatever lies under it.
        let timer = create(quiet | WS_EX_LAYERED | WS_EX_TRANSPARENT, &timer_cls, "ELab — Kalan süre")
            .map_err(|e| format!("Sayaç penceresi oluşturulamadı: {e}"))?;
        let _ = SetLayeredWindowAttributes(timer, COLORREF(0), 240, LWA_ALPHA);
        TIMER_HWND.store(timer.0 as isize, Ordering::SeqCst);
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

/// Label and seconds that are left; `None` once the countdown is over and was seen.
fn countdown_now() -> Option<(String, u64)> {
    let mut countdown = COUNTDOWN.lock().ok()?;
    let now = Instant::now();
    let running = countdown.as_ref()?;
    if now >= running.end + TIME_UP_FOR {
        *countdown = None;
        return None;
    }
    // Rounded up: a countdown of 5 minutes starts at 05:00 and is over exactly at zero.
    let left = running.end.saturating_duration_since(now).as_millis().div_ceil(1000) as u64;
    Some((running.label.clone(), left))
}

unsafe fn refresh_countdown(hwnd: HWND) {
    unsafe {
        let Some((label, left)) = countdown_now() else {
            let _ = KillTimer(Some(hwnd), TICK);
            let _ = ShowWindow(hwnd, SW_HIDE);
            return;
        };
        let dpi = dpi_of(hwnd);
        let dc = GetDC(Some(hwnd));
        let (w, h) = (paint::timer_width(dc, dpi, &label, left), paint::px(dpi, paint::TIMER_HEIGHT));
        ReleaseDC(Some(hwnd), dc);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        if (rc.right, rc.bottom) != (w, h) {
            // The window owns the region from here on.
            SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, h / 2, h / 2)), false);
        }
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let x = (screen_size().0 - w) / 2;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, paint::px(dpi, 10), w, h, flags);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe extern "system" fn timer_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_TIMER => unsafe {
            SetTimer(Some(hwnd), TICK, 500, None);
            refresh_countdown(hwnd);
            LRESULT(0)
        },
        WM_TIMER => unsafe {
            refresh_countdown(hwnd);
            LRESULT(0)
        },
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some((label, left)) = countdown_now() {
                paint::buffered(hdc, rc, |dc| paint::timer_pill(dc, rc, dpi_of(hwnd), &label, left));
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
