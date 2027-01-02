// SPDX-License-Identifier: GPL-3.0-or-later
//! Window procedures of the lock, broadcast, KVKK and emergency windows; input hooks.

use super::*;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_LBUTTONDOWN,
};

/// Toggles `HKCU\...\Policies\{System,Explorer}` values (`DisableTaskMgr`,
/// `DisableLockWorkstation`, `DisableChangePassword`, `NoLogoff`) so pressing `Ctrl+Alt+Del`
/// during active lock or fullscreen teacher broadcast shows no Task Manager / Lock / Logoff
/// escape actions. Always cleared on stop/unlock/helper startup/helper exit to prevent lockout.
pub(super) fn sync_sas_policies() {
    let restricted = LOCK_ACTIVE.load(Ordering::Acquire)
        || (SHOW_ACTIVE.load(Ordering::Acquire) && !SHOW_WINDOWED.load(Ordering::Acquire));
    set_sas_policies(restricted);
}

pub(super) fn set_sas_policies(restricted: bool) {
    let keys: [(&str, &[&str]); 2] = [
        (
            r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
            &["DisableTaskMgr", "DisableLockWorkstation", "DisableChangePassword"],
        ),
        (
            r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            &["NoLogoff"],
        ),
    ];
    let one: [u8; 4] = 1u32.to_le_bytes();
    unsafe {
        for (subkey, names) in keys {
            let wsub = wide(subkey);
            let mut hkey = HKEY::default();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wsub.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            );
            if rc.is_err() || hkey.is_invalid() {
                continue;
            }
            for &name in names {
                let wname = wide(name);
                if restricted {
                    let _ = RegSetValueExW(
                        hkey,
                        PCWSTR(wname.as_ptr()),
                        None,
                        REG_DWORD,
                        Some(&one),
                    );
                } else {
                    let _ = RegDeleteValueW(hkey, PCWSTR(wname.as_ptr()));
                }
            }
            let _ = RegCloseKey(hkey);
        }
    }
}

pub(super) unsafe extern "system" fn lock_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_LOCK_SHOW => unsafe {
            sync_sas_policies();
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), vx, vy, vw, vh, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        },
        WM_APP_LOCK_HIDE => unsafe {
            sync_sas_policies();
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        },
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let note = LOCK_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
            let dpi = (windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as i32).max(96);
            paint::buffered(hdc, rc, |dc| paint::lock_screen(dc, rc, dpi, &note));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) struct ShowGdiCache {
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_old: HGDIOBJ,
    back_w: i32,
    back_h: i32,
    bg_brush: HBRUSH,
}

// SAFETY: Accessed exclusively on the helper's single UI thread inside `show_wnd_proc`.
unsafe impl Send for ShowGdiCache {}

impl ShowGdiCache {
    const fn empty() -> Self {
        Self {
            back_dc: HDC(std::ptr::null_mut()),
            back_bmp: HBITMAP(std::ptr::null_mut()),
            back_old: HGDIOBJ(std::ptr::null_mut()),
            back_w: 0,
            back_h: 0,
            bg_brush: HBRUSH(std::ptr::null_mut()),
        }
    }

    unsafe fn release_all(&mut self) {
        unsafe {
            if !self.back_dc.0.is_null() && !self.back_old.0.is_null() {
                let _ = SelectObject(self.back_dc, self.back_old);
                self.back_old = HGDIOBJ::default();
            }
            if !self.back_bmp.0.is_null() {
                let _ = DeleteObject(self.back_bmp.into());
                self.back_bmp = HBITMAP::default();
            }
            if !self.back_dc.0.is_null() {
                let _ = DeleteDC(self.back_dc);
                self.back_dc = HDC::default();
            }
            if !self.bg_brush.0.is_null() {
                let _ = DeleteObject(self.bg_brush.into());
                self.bg_brush = HBRUSH::default();
            }
            self.back_w = 0;
            self.back_h = 0;
        }
    }
}

pub(super) static SHOW_GDI: Mutex<ShowGdiCache> = Mutex::new(ShowGdiCache::empty());

/// Starts tile drawing from the picture on screen, so a partly received pass never shows holes.
pub(super) fn refresh_stale_staging() {
    if !SHOW_STAGING_STALE.swap(false, Ordering::AcqRel) {
        return;
    }
    // `WM_PAINT` borrows the picture for the upload (~1 ms). Without it the tiles would be drawn
    // onto an older picture.
    for _ in 0..40 {
        let borrowed = SHOW_USE_NV12.load(Ordering::Acquire)
            && SHOW_NV12.lock().is_ok_and(|nv| nv.data.is_empty());
        if !borrowed {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let Ok(mut staging) = SHOW_STAGING.lock() else { return };
    if SHOW_USE_NV12.load(Ordering::Acquire)
        && let Ok(nv) = SHOW_NV12.lock()
        && nv.width > 0
        && nv.height > 0
        && !nv.data.is_empty()
    {
        staging.width = nv.width;
        staging.height = nv.height;
        let _ = crate::h264_dec::nv12_to_bgra(
            &nv.data,
            nv.stride,
            nv.coded_h,
            usize::from(nv.width),
            usize::from(nv.height),
            &mut staging.bgra,
        );
        return;
    }
    let Ok(front) = SHOW_FB.lock() else { return };
    if (staging.width, staging.height) == (front.width, front.height)
        && staging.bgra.len() == front.bgra.len()
    {
        staging.bgra.copy_from_slice(&front.bgra);
    }
}

/// Atomically copies the staging framebuffer into the visible front framebuffer.
/// Lock order is strictly `SHOW_STAGING` -> `SHOW_FB` everywhere to avoid deadlocks.
pub(super) fn commit_staging_to_front() -> bool {
    // A newer H.264 frame is already visible; never replace it with the older tiles.
    if SHOW_STAGING_STALE.load(Ordering::Acquire) {
        return false;
    }
    let Ok(staging) = SHOW_STAGING.lock() else { return false };
    if staging.width == 0 || staging.height == 0 || staging.bgra.is_empty() {
        return false;
    }
    let Ok(mut front) = SHOW_FB.lock() else { return false };
    if front.width != staging.width
        || front.height != staging.height
        || front.bgra.len() != staging.bgra.len()
    {
        front.width = staging.width;
        front.height = staging.height;
        front.bgra.clear();
        front.bgra.extend_from_slice(&staging.bgra);
    } else {
        front.bgra.copy_from_slice(&staging.bgra);
    }
    true
}

pub(super) unsafe extern "system" fn show_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_SHOW_START => unsafe {
            SHOW_ACTIVE.store(true, Ordering::Release);
            sync_sas_policies();
            SHOW_REPAINT_PENDING.store(false, Ordering::Release);
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);
            if SHOW_WINDOWED.load(Ordering::Relaxed) {
                let w = (vw * 3) / 4;
                let h = (vh * 3) / 4;
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    vx + (vw - w) / 2,
                    vy + (vh - h) / 2,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            } else {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    vx,
                    vy,
                    vw,
                    vh,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetCursor(None);
            let _ = InvalidateRect(Some(hwnd), None, true);
            // Lock window MUST always remain above broadcast window (plan.md §1b)
            if LOCK_ACTIVE.load(Ordering::Relaxed) {
                let lock_h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                if !lock_h.0.is_null() {
                    let _ = SetWindowPos(lock_h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                }
            }
            LRESULT(0)
        },
        WM_APP_SHOW_REPAINT => unsafe {
            // Fallback safety timer (50 ms): only fires if an `EndOfFrame` UDP marker was lost.
            let _ = SetTimer(Some(hwnd), 1, 50, None);
            LRESULT(0)
        },
        WM_APP_SHOW_COMMIT => unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            SHOW_REPAINT_PENDING.store(false, Ordering::Release);
            if SHOW_ACTIVE.load(Ordering::Acquire) && !IsWindowVisible(hwnd).as_bool() {
                let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_START, WPARAM(0), LPARAM(0));
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        },
        WM_TIMER if wparam.0 == 1 => unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            SHOW_REPAINT_PENDING.store(false, Ordering::Release);
            if commit_staging_to_front() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        },
        WM_APP_SHOW_STOP => unsafe {
            SHOW_ACTIVE.store(false, Ordering::Release);
            sync_sas_policies();
            let _ = KillTimer(Some(hwnd), 1);
            SHOW_REPAINT_PENDING.store(false, Ordering::Release);
            let _ = ShowWindow(hwnd, SW_HIDE);
            if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                let _ = SetCursor(Some(cur));
            }
            if let Ok(mut st) = SHOW_STAGING.lock() {
                st.clear();
            }
            if let Ok(mut fb) = SHOW_FB.lock() {
                fb.clear();
            }
            if let Ok(mut dec) = SHOW_H264_DEC.lock() {
                *dec = None;
            }
            if let Ok(mut d3d) = SHOW_D3D11.lock() {
                *d3d = None;
            }
            SHOW_D3D11_DISABLED.store(false, Ordering::Relaxed);
            if let Ok(mut gdi) = SHOW_GDI.lock() {
                gdi.release_all();
            }
            LRESULT(0)
        },
        WM_SETCURSOR => unsafe {
            // Hide cursor completely while broadcast is active (never show loading/arrow cursor).
            if SHOW_ACTIVE.load(Ordering::Acquire) {
                let _ = SetCursor(None);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let screen_dc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let dst_w = (client.right - client.left).max(1);
            let dst_h = (client.bottom - client.top).max(1);

            // Hardware VSync path: upload under brief lock, then release BEFORE
            // VideoProcessorBlt + Present(1, 0) so the H.264 decode thread never stalls on VSync.
            if !SHOW_D3D11_DISABLED.load(Ordering::Relaxed) {
                let mut uploaded_lb: Option<(i32, i32, i32, i32)> = None;
                let try_nv12 =
                    SHOW_USE_NV12.load(Ordering::Acquire) && !SHOW_NV12_DISABLED.load(Ordering::Relaxed);
                if try_nv12 {
                    // Swap out the latest NV12 frame under a nanosecond lock so `UpdateSubresource`
                    // never blocks the H.264 decode / pipe-reader thread.
                    let taken_nv12 = SHOW_NV12.lock().ok().and_then(|mut nv| {
                        if nv.width > 0 && nv.height > 0 && !nv.data.is_empty() {
                            Some((nv.width, nv.height, nv.stride, nv.coded_h, std::mem::take(&mut nv.data)))
                        } else {
                            None
                        }
                    });
                    if let Some((nw, nh, stride, coded_h, data)) = taken_nv12 {
                        if let Ok(mut d3d_slot) = SHOW_D3D11.lock() {
                            if d3d_slot.is_none() {
                                match D3D11Presenter::new(hwnd, dst_w as u32, dst_h as u32) {
                                    Some(p) => *d3d_slot = Some(p),
                                    None => SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed),
                                }
                            }
                            if let Some(p) = d3d_slot.as_mut() {
                                if p.upload_nv12(nw, nh, stride, coded_h, &data, (dst_w, dst_h)) {
                                    uploaded_lb = Some(letterbox_rect(
                                        i32::from(nw),
                                        i32::from(nh),
                                        dst_w,
                                        dst_h,
                                    ));
                                } else {
                                    // Driver rejected DXGI_FORMAT_NV12 VideoProcessor input; fall back to CPU nv12_to_bgra.
                                    SHOW_NV12_DISABLED.store(true, Ordering::Relaxed);
                                    SHOW_USE_NV12.store(false, Ordering::Release);
                                }
                            }
                        }
                        // Return the buffer allocation to `SHOW_NV12` only if no newer frame arrived yet.
                        if let Ok(mut nv) = SHOW_NV12.lock()
                            && nv.data.is_empty()
                        {
                            nv.data = data;
                            nv.width = nw;
                            nv.height = nh;
                            nv.stride = stride;
                            nv.coded_h = coded_h;
                        }
                    }
                }
                if uploaded_lb.is_none()
                    && !SHOW_D3D11_DISABLED.load(Ordering::Relaxed)
                    && let Ok(fb) = SHOW_FB.lock()
                    && fb.width > 0
                    && fb.height > 0
                    && fb.bgra.len() == (fb.width as usize) * (fb.height as usize) * 4
                    && let Ok(mut d3d_slot) = SHOW_D3D11.lock()
                {
                    if d3d_slot.is_none() {
                        match D3D11Presenter::new(hwnd, dst_w as u32, dst_h as u32) {
                            Some(p) => *d3d_slot = Some(p),
                            None => SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed),
                        }
                    }
                    if let Some(p) = d3d_slot.as_mut() {
                        if p.upload_bgra(fb.width, fb.height, &fb.bgra, dst_w, dst_h) {
                            uploaded_lb = Some(letterbox_rect(
                                i32::from(fb.width),
                                i32::from(fb.height),
                                dst_w,
                                dst_h,
                            ));
                        } else {
                            *d3d_slot = None;
                            SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed);
                        }
                    }
                }
                if let Some(lb) = uploaded_lb {
                    let presented = SHOW_D3D11
                        .lock()
                        .ok()
                        .map(|mut d3d_slot| {
                            let ok = d3d_slot.as_mut().is_some_and(|p| p.present_uploaded(lb));
                            if !ok {
                                *d3d_slot = None;
                                SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed);
                            }
                            ok
                        })
                        .unwrap_or(false);
                    if presented {
                        let _ = EndPaint(hwnd, &ps);
                        return LRESULT(0);
                    }
                }
            }

            let mut gdi_guard = SHOW_GDI.lock().ok();
            let (hdc, use_backbuf, bg_brush) = if let Some(ref mut gdi) = gdi_guard {
                if gdi.bg_brush.0.is_null() {
                    gdi.bg_brush = CreateSolidBrush(COLORREF(0x0010_0E0C));
                }
                if gdi.back_dc.0.is_null()
                    || gdi.back_bmp.0.is_null()
                    || gdi.back_w != dst_w
                    || gdi.back_h != dst_h
                {
                    if !gdi.back_dc.0.is_null() && !gdi.back_old.0.is_null() {
                        let _ = SelectObject(gdi.back_dc, gdi.back_old);
                        gdi.back_old = HGDIOBJ::default();
                    }
                    if !gdi.back_bmp.0.is_null() {
                        let _ = DeleteObject(gdi.back_bmp.into());
                        gdi.back_bmp = HBITMAP::default();
                    }
                    if gdi.back_dc.0.is_null() {
                        gdi.back_dc = CreateCompatibleDC(Some(screen_dc));
                    }
                    if !gdi.back_dc.0.is_null() {
                        let bmp = CreateCompatibleBitmap(screen_dc, dst_w, dst_h);
                        if !bmp.0.is_null() {
                            gdi.back_old = SelectObject(gdi.back_dc, bmp.into());
                            gdi.back_bmp = bmp;
                            gdi.back_w = dst_w;
                            gdi.back_h = dst_h;
                        }
                    }
                }
                let ok = !gdi.back_dc.0.is_null() && !gdi.back_bmp.0.is_null();
                (if ok { gdi.back_dc } else { screen_dc }, ok, gdi.bg_brush)
            } else {
                (screen_dc, false, HBRUSH::default())
            };

            if !bg_brush.0.is_null() {
                FillRect(hdc, &client, bg_brush);
            }

            if let Ok(fb) = SHOW_FB.lock()
                && fb.width > 0
                && fb.height > 0
                && !fb.bgra.is_empty()
            {
                let (dx, dy, dw, dh) = letterbox_rect(i32::from(fb.width), i32::from(fb.height), dst_w, dst_h);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: i32::from(fb.width),
                        biHeight: -i32::from(fb.height), // top-down BGRA
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let _ = SetStretchBltMode(hdc, HALFTONE);
                let _ = SetBrushOrgEx(hdc, 0, 0, None);
                let _ = StretchDIBits(
                    hdc,
                    dx,
                    dy,
                    dw,
                    dh,
                    0,
                    0,
                    i32::from(fb.width),
                    i32::from(fb.height),
                    Some(fb.bgra.as_ptr() as *const std::ffi::c_void),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            } else {
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00E0_E8F0));
                let mut wtext = wide("Öğretmen ekran yayını bekleniyor...");
                let n = wtext.len().saturating_sub(1);
                let _ = DrawTextW(hdc, &mut wtext[..n], &mut client, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            if use_backbuf {
                let _ = BitBlt(screen_dc, 0, 0, dst_w, dst_h, Some(hdc), 0, 0, SRCCOPY);
            }
            drop(gdi_guard);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CLOSE => unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) fn active_kvkk_banner() -> (String, bool) {
    let remote = REMOTE_BANNER_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
    if !remote.is_empty() {
        return (remote, true);
    }
    let normal = KVKK_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
    (normal, false)
}

pub(super) unsafe extern "system" fn kvkk_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_KVKK_UPDATE => unsafe {
            let (txt, urgent) = active_kvkk_banner();
            if txt.is_empty() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                if urgent {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        },
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (txt, urgent) = active_kvkk_banner();
            // Red indicator during remote view/control (plan.md §6 KVKK & §13); blue for broadcast.
            let color = if urgent { COLORREF(0x0024_1EC4) } else { COLORREF(0x0099_441A) };
            let brush = CreateSolidBrush(color);
            FillRect(hdc, &rc, brush);
            let _ = DeleteObject(brush.into());
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00FF_FFFF));
            let mut wtext = wide(&txt);
            let n = wtext.len().saturating_sub(1);
            let _ = DrawTextW(hdc, &mut wtext[..n], &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) fn queue_helper_reply(reply: PipeReply) {
    if let Ok(mut q) = HELPER_OUTBOX.lock() {
        if matches!(reply, PipeReply::RemoteTiles { .. }) {
            let tile_count = q.iter().filter(|r| matches!(r, PipeReply::RemoteTiles { .. })).count();
            if tile_count >= 24
                && let Some(pos) = q.iter().position(|r| matches!(r, PipeReply::RemoteTiles { .. }))
            {
                q.remove(pos);
                // Dropped a diff tile: bump generation so capture thread forces a full keyframe.
                REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
            }
        }
        if q.len() >= 48 {
            if let Some(pos) = q.iter().position(|r| matches!(r, PipeReply::RemoteTiles { .. })) {
                q.remove(pos);
                REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
            } else {
                q.remove(0);
            }
        }
        q.push(reply);
        HELPER_OUTBOX_CV.notify_one();
    }
}

pub(super) fn read_and_clear_emergency_password() -> String {
    let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
    if edit.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(edit, &mut buf) } as usize;
    let pass = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    // Clear edit field and stack buffer immediately (plan.md §5.10a)
    buf.fill(0);
    let empty = wide("");
    unsafe { let _ = SetWindowTextW(edit, PCWSTR(empty.as_ptr())); }
    pass
}

pub(super) unsafe extern "system" fn emergency_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_EMERGENCY_OPEN => unsafe {
            let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
            let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
            let empty = wide("");
            emergency::fit_to_scale(hwnd);
            let prompt = wide("Parola doğrulaması Session 0 servisinde yapılır (5 yanlışta kilitlenir).");
            let _ = SetWindowTextW(edit, PCWSTR(empty.as_ptr()));
            let _ = SetWindowTextW(status, PCWSTR(prompt.as_ptr()));
            // Raise explicitly above the fullscreen topmost lock window so Ctrl+Shift+F7 is
            // always visible when the student PC is locked (plan.md §5.10a).
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(edit));
            LRESULT(0)
        },
        WM_APP_EMERGENCY_RESULT => unsafe {
            let (ok, message) = EMERGENCY_RESULT_STATE
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or((false, String::new()));
            let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
            let wmsg = wide(&message);
            let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr()));
            if ok {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
                let _ = SetFocus(Some(edit));
            }
            LRESULT(0)
        },
        WM_COMMAND => {
            let ctrl_id = match (wparam.0 & 0xFFFF) as isize {
                1 => emergency::enter_presses(unsafe { emergency::focused_control() }),
                id => id,
            };
            match ctrl_id {
                // Got or lost the focus, or its text changed.
                ID_EDIT_PASS => unsafe {
                    emergency::redraw_field(hwnd);
                    LRESULT(0)
                },
                ID_BTN_UNLOCK | ID_BTN_UNBLOCK => {
                    let password = read_and_clear_emergency_password();
                    if password.is_empty() {
                        let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                        let wmsg = wide("Lütfen acil durum parolasını girin.");
                        unsafe { let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr())); }
                    } else {
                        let action = if ctrl_id == ID_BTN_UNBLOCK {
                            "unlock_and_unblock"
                        } else {
                            "unlock"
                        };
                        let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                        let wmsg = wide("Doğrulanıyor...");
                        unsafe { let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr())); }
                        queue_helper_reply(PipeReply::EmergencyUnlockRequest {
                            password,
                            action: action.to_owned(),
                        });
                    }
                    LRESULT(0)
                }
                2 | ID_BTN_CANCEL => unsafe {
                    let _ = read_and_clear_emergency_password();
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    LRESULT(0)
                },
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            paint::buffered(hdc, rc, |dc| emergency::draw_background(dc, rc));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_DRAWITEM => unsafe {
            emergency::draw_button(&*(lparam.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        },
        WM_CTLCOLOREDIT => unsafe { emergency::control_colors(HDC(wparam.0 as *mut _), true) },
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => unsafe { emergency::control_colors(HDC(wparam.0 as *mut _), false) },
        WM_LBUTTONDOWN => unsafe {
            let (x, y) = ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
            if emergency::in_field(x, y) {
                let _ = SetFocus(Some(HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _)));
            }
            LRESULT(0)
        },
        WM_CLOSE => unsafe {
            let _ = read_and_clear_emergency_password();
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) unsafe extern "system" fn low_level_kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN || msg == WM_KEYUP || msg == WM_SYSKEYUP {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let vk = kb.vkCode as u16;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let held = track_modifiers(HELD_MODIFIERS.load(Ordering::Relaxed), vk, is_down);
            HELD_MODIFIERS.store(held, Ordering::Relaxed);
            let ctrl = held & HELD_CTRL != 0 || unsafe { GetAsyncKeyState(0x11) } < 0;
            let shift = held & HELD_SHIFT != 0 || unsafe { GetAsyncKeyState(0x10) } < 0;
            let alt = (kb.flags.0 & 0x20) != 0;

            // Emergency panel hotkey (Ctrl+Shift+F7) works both while locked and unlocked
            if is_down && ctrl && shift && vk == VK_F7.0 {
                let h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
                if !h.0.is_null() {
                    let _ = unsafe { PostMessageW(Some(h), WM_APP_EMERGENCY_OPEN, WPARAM(0), LPARAM(0)) };
                }
                return LRESULT(1);
            }

            // Only allow teacher-injected SendInput keys when remote CONTROL is active AND
            // tagged with `ELAB_INPUT_TAG`; block all third-party SendInput lock bypasses.
            let allow_injected = injected_key_allowed(
                kb.flags.0,
                kb.dwExtraInfo,
                REMOTE_ACTIVE.load(Ordering::Relaxed),
                REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed),
            );
            let emg_h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
            let emg_open = !emg_h.0.is_null() && unsafe { IsWindowVisible(emg_h).as_bool() };
            if !allow_injected {
                // The lock screen and a fullscreen broadcast close the keyboard: the program behind
                // them may still have the focus. The emergency panel needs typing.
                let win_key = vk == VK_LWIN.0 || vk == VK_RWIN.0;
                let covered = LOCK_ACTIVE.load(Ordering::Relaxed)
                    || (SHOW_ACTIVE.load(Ordering::Relaxed) && !SHOW_WINDOWED.load(Ordering::Relaxed));
                // Releases pass: a key held when the screen was covered would stay pressed.
                if covered && !emg_open && (is_down || win_key) {
                    return LRESULT(1);
                }
                if is_down && !emg_open && name_screen::keys_go_elsewhere() {
                    return LRESULT(1);
                }
                // Lock escape shortcuts stay blocked even while the emergency panel is open:
                // it opens without a password, so it must not become a way to switch
                // desktops/windows away from the lock screen. The name screen can't be left either.
                if LOCK_ACTIVE.load(Ordering::Relaxed) || name_screen::ASKING.load(Ordering::Relaxed) {
                    let blocked = win_key
                        || (alt && (vk == VK_TAB.0 || vk == VK_F4.0 || vk == VK_ESCAPE.0))
                        || (ctrl && vk == VK_ESCAPE.0);
                    if blocked {
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub(super) unsafe extern "system" fn low_level_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && SHOW_ACTIVE.load(Ordering::Relaxed)
        && !SHOW_WINDOWED.load(Ordering::Relaxed)
    {
        let emg_h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
        let emg_open = !emg_h.0.is_null() && unsafe { IsWindowVisible(emg_h).as_bool() };
        if !emg_open {
            let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            let teacher_injected = REMOTE_ACTIVE.load(Ordering::Relaxed)
                && REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed)
                && (ms.flags & LLMHF_INJECTED) != 0
                && ms.dwExtraInfo == ELAB_INPUT_TAG;
            if !teacher_injected {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
