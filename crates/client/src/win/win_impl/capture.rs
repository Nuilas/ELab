// SPDX-License-Identifier: GPL-3.0-or-later
//! GDI screen capture, remote-control tile loop and `SendInput`.

use super::*;

/// Small text must stay readable on the teacher's cards; at 55 it blurred into blocks.
const PICTURE_QUALITY: u8 = 80;

pub fn capture_screen_jpeg_win(max_width: u16) -> Result<Vec<u8>, String> {
    unsafe {
        let src_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let src_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let src_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let src_y = GetSystemMetrics(SM_YVIRTUALSCREEN);

        let dst_w = (max_width as i32).min(src_w).max(64);
        let dst_h = ((src_h as i64 * dst_w as i64) / src_w as i64).max(36) as i32;

        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC(NULL) başarısız".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC başarısız".into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w,
                biHeight: -dst_h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(format!("CreateDIBSection başarısız: {e}"));
            }
        };
        let old = SelectObject(mem_dc, bmp.into());
        let _ = SetStretchBltMode(mem_dc, HALFTONE);
        let ok = StretchBlt(
            mem_dc, 0, 0, dst_w, dst_h, Some(screen_dc), src_x, src_y, src_w, src_h, SRCCOPY,
        )
        .as_bool();

        let jpeg = if ok && !bits.is_null() {
            // SAFETY: the DIB section holds `dst_w * dst_h` 32-bit pixels until `DeleteObject`.
            let bgra = std::slice::from_raw_parts(bits as *const u8, (dst_w * dst_h * 4) as usize);
            let mut out = Vec::new();
            jpeg_encoder::Encoder::new(&mut out, PICTURE_QUALITY)
                .encode(bgra, dst_w as u16, dst_h as u16, jpeg_encoder::ColorType::Bgra)
                .map(|()| out)
                .map_err(|e| format!("JPEG kodlama hatası: {e}"))
        } else {
            Err("StretchBlt başarısız".into())
        };

        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        jpeg
    }
}

/// Persistent GDI memory DC + `CreateDIBSection` reused across remote capture frames.
/// Avoids per-frame GDI object churn and 8-33 MB `.to_vec()` copies at up to 30 FPS.
pub(super) struct RemoteGdiSurface {
    dst_w: u16,
    dst_h: u16,
    mem_dc: windows::Win32::Graphics::Gdi::HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *const u8,
    byte_len: usize,
}

impl Drop for RemoteGdiSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

pub(super) struct CapturedRemoteFrame<'a> {
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) bgra: &'a [u8],
    pub(super) cursor: Option<RemoteCursor>,
}

pub(super) fn capture_virtual_screen_into(
    surface_slot: &mut Option<RemoteGdiSurface>,
) -> Result<CapturedRemoteFrame<'_>, String> {
    unsafe {
        let src_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let src_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let src_w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let src_h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if src_w <= 0 || src_h <= 0 {
            return Err("sanal ekran boyutu okunamadı".into());
        }
        let (dst_w, dst_h) = clamp_remote_dimensions(src_w as u32, src_h as u32);
        let dst_wi = i32::from(dst_w);
        let dst_hi = i32::from(dst_h);
        let byte_len = usize::from(dst_w) * usize::from(dst_h) * 4;

        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC(NULL) başarısız".into());
        }

        let needs_rebuild = surface_slot
            .as_ref()
            .is_none_or(|s| s.dst_w != dst_w || s.dst_h != dst_h);
        if needs_rebuild {
            *surface_slot = None;
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC başarısız".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_wi,
                    biHeight: -dst_hi, // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                Ok(b) => {
                    if !b.is_invalid() {
                        let _ = DeleteObject(b.into());
                    }
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err("CreateDIBSection boş işaretçi döndü".into());
                }
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(format!("CreateDIBSection başarısız: {e}"));
                }
            };
            let old = SelectObject(mem_dc, bmp.into());
            if old.is_invalid() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err("SelectObject başarısız".into());
            }
            *surface_slot = Some(RemoteGdiSurface {
                dst_w,
                dst_h,
                mem_dc,
                bmp,
                old,
                bits: bits.cast::<u8>(),
                byte_len,
            });
        }

        let surface = surface_slot
            .as_ref()
            .ok_or_else(|| "yakalama yüzeyi hazır değil".to_owned())?;
        let ok = if dst_wi == src_w && dst_hi == src_h {
            windows::Win32::Graphics::Gdi::BitBlt(
                surface.mem_dc,
                0,
                0,
                dst_wi,
                dst_hi,
                Some(screen_dc),
                src_x,
                src_y,
                SRCCOPY,
            )
            .is_ok()
        } else {
            let _ = SetStretchBltMode(surface.mem_dc, HALFTONE);
            StretchBlt(
                surface.mem_dc,
                0,
                0,
                dst_wi,
                dst_hi,
                Some(screen_dc),
                src_x,
                src_y,
                src_w,
                src_h,
                SRCCOPY,
            )
            .as_bool()
        };
        let _ = ReleaseDC(None, screen_dc);

        if !ok {
            // Invalidate cached surface so display/secure-desktop transitions recover cleanly.
            *surface_slot = None;
            return Err("güvenli masaüstü veya GDI yakalama başarısız".into());
        }
        let _ = windows::Win32::Graphics::Gdi::GdiFlush();

        let mut pt = POINT::default();
        let cursor = if GetCursorPos(&mut pt).is_ok() {
            scale_cursor_to_remote((pt.x, pt.y), (src_x, src_y, src_w, src_h), (dst_w, dst_h))
        } else {
            None
        };
        let bgra = std::slice::from_raw_parts(surface.bits, surface.byte_len);
        Ok(CapturedRemoteFrame {
            width: dst_w,
            height: dst_h,
            bgra,
            cursor,
        })
    }
}

pub(super) fn inject_remote_input_win(ev: &RemoteInputMsg) {
    if !REMOTE_ACTIVE.load(Ordering::Relaxed) || !REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed) {
        return;
    }
    if validate_input(ev).is_err() {
        return;
    }
    let abs = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let input = match *ev {
        RemoteInputMsg::MouseMove { x, y } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: i32::from(x),
                    dy: i32::from(y),
                    mouseData: 0,
                    dwFlags: abs,
                    time: 0,
                    dwExtraInfo: ELAB_INPUT_TAG,
                },
            },
        },
        RemoteInputMsg::MouseButton { button, down, x, y } => {
            let (btn_flag, data): (MOUSE_EVENT_FLAGS, u32) = match (button, down) {
                (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (3, true) => (MOUSEEVENTF_XDOWN, 1),
                (3, false) => (MOUSEEVENTF_XUP, 1),
                (4, true) => (MOUSEEVENTF_XDOWN, 2),
                (4, false) => (MOUSEEVENTF_XUP, 2),
                _ => return,
            };
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: i32::from(x),
                        dy: i32::from(y),
                        mouseData: data,
                        dwFlags: abs | btn_flag,
                        time: 0,
                        dwExtraInfo: ELAB_INPUT_TAG,
                    },
                },
            }
        }
        RemoteInputMsg::Wheel { delta, x, y } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: i32::from(x),
                    dy: i32::from(y),
                    mouseData: i32::from(delta) as u32,
                    dwFlags: abs | MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: ELAB_INPUT_TAG,
                },
            },
        },
        RemoteInputMsg::Key { vk, scan, down } => {
            let is_extended = (scan & 0x0100) != 0
                || matches!(
                    vk,
                    0x21..=0x28
                        | 0x2D
                        | 0x2E
                        | 0x5B
                        | 0x5C
                        | 0x5D
                        | 0x6F
                        | 0x90
                        | 0xA3
                        | 0xA5
                );
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            if is_extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: scan & 0xFF,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: ELAB_INPUT_TAG,
                    },
                },
            }
        }
        RemoteInputMsg::Paste { ref text } => {
            let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len().saturating_mul(2) + 4);
            let key_ev = |vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: ELAB_INPUT_TAG,
                    },
                },
            };
            // Ensure teacher's held Ctrl does not turn pasted characters into shortcuts.
            inputs.push(key_ev(0xA2, 0, KEYEVENTF_KEYUP)); // VK_LCONTROL
            inputs.push(key_ev(0xA3, 0, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)); // VK_RCONTROL
            inputs.push(key_ev(0x11, 0, KEYEVENTF_KEYUP)); // VK_CONTROL

            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '\r' => {
                        if chars.peek() == Some(&'\n') {
                            let _ = chars.next();
                        }
                        inputs.push(key_ev(0x0D, 0, KEYBD_EVENT_FLAGS(0)));
                        inputs.push(key_ev(0x0D, 0, KEYEVENTF_KEYUP));
                    }
                    '\n' => {
                        inputs.push(key_ev(0x0D, 0, KEYBD_EVENT_FLAGS(0)));
                        inputs.push(key_ev(0x0D, 0, KEYEVENTF_KEYUP));
                    }
                    '\t' => {
                        inputs.push(key_ev(0x09, 0, KEYBD_EVENT_FLAGS(0)));
                        inputs.push(key_ev(0x09, 0, KEYEVENTF_KEYUP));
                    }
                    c => {
                        let mut buf = [0u16; 2];
                        let unicode_flag = KEYBD_EVENT_FLAGS(0x0004); // KEYEVENTF_UNICODE
                        for unit in c.encode_utf16(&mut buf) {
                            inputs.push(key_ev(0, *unit, unicode_flag));
                            inputs.push(key_ev(0, *unit, unicode_flag | KEYEVENTF_KEYUP));
                        }
                    }
                }
            }
            unsafe {
                for chunk in inputs.chunks(64) {
                    let _ = SendInput(chunk, std::mem::size_of::<INPUT>() as i32);
                }
            }
            return;
        }
    };
    unsafe {
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn queue_tile_chunks(chunks: Vec<EncodedRemoteChunk>) {
    for ch in chunks {
        queue_helper_reply(PipeReply::RemoteTiles {
            seq: ch.seq,
            screen_w: ch.screen_w,
            screen_h: ch.screen_h,
            cursor: ch.cursor,
            tiles: ch.tiles,
            payload: ch.payload,
            frame_end: ch.frame_end,
            h264: false,
            keyframe: false,
        });
    }
}

/// Call after setting `REMOTE_ACTIVE`: starts the capture thread or wakes the waiting one.
pub(super) fn ensure_remote_capture_thread() {
    if REMOTE_THREAD_STARTED.swap(true, Ordering::SeqCst) {
        // Taking the lock once rules out a wake-up between the thread's check and its wait.
        drop(REMOTE_WAKE_LOCK.lock());
        REMOTE_WAKE.notify_all();
        return;
    }
    std::thread::spawn(|| {
        let mut encoder = RemoteTileEncoder::new();
        let mut h264_enc: Option<(u16, u16, MfH264Encoder)> = None;
        let mut h264_disabled = false;
        let mut h264_prev = PreviousPicture::default();
        let mut still = StillTracker::default();
        let mut h264_ticks_since_kf: u32 = 30;
        let mut h264_seq: u64 = 0;
        let mut h264_out: Vec<u8> = Vec::new();
        let mut surface: Option<RemoteGdiSurface> = None;
        let mut dxgi: Option<DxgiRemoteCapturer> = None;
        let mut dxgi_retry_at: Option<Instant> = None;
        let mut seen_gen = 0u64;

        let emit_frame = |w: u16,
                              h: u16,
                              bgra: &[u8],
                              stamp: u64,
                              cursor: Option<RemoteCursor>,
                              force_kf: bool,
                              encoder: &mut RemoteTileEncoder,
                              h264_enc: &mut Option<(u16, u16, MfH264Encoder)>,
                              h264_disabled: &mut bool,
                              h264_prev: &mut PreviousPicture,
                              still: &mut StillTracker,
                              h264_ticks_since_kf: &mut u32,
                              h264_seq: &mut u64,
                              h264_out: &mut Vec<u8>| {
            let ew = w & !1;
            let eh = h & !1;
            if !*h264_disabled && ew >= 64 && eh >= 64 {
                if h264_enc.as_ref().is_none_or(|(cw, ch, _)| *cw != ew || *ch != eh) {
                    let enc_fps = u32::from(REMOTE_MAX_FPS.load(Ordering::Relaxed).clamp(1, 30));
                    match MfH264Encoder::new(ew, eh, enc_fps) {
                        Some(enc) => {
                            *h264_enc = Some((ew, eh, enc));
                            h264_prev.clear();
                            *h264_ticks_since_kf = 150;
                        }
                        None => {
                            *h264_disabled = true;
                            *h264_enc = None;
                        }
                    }
                }
                if let Some((_, _, enc)) = h264_enc.as_mut() {
                    // Header advertises the even-cropped size; the server rejects a cursor
                    // outside it (odd 1365/767 screens), so clamp into `ew x eh`.
                    let cursor = cursor.map(|c| RemoteCursor { x: c.x.min(ew - 1), y: c.y.min(eh - 1) });
                    let changed = if force_kf {
                        usize::MAX
                    } else {
                        h264_prev.changed_tiles(bgra, stamp, w, h, REMOTE_CALM_TILES + 1)
                    };
                    match still.next(changed, w == ew && h == eh) {
                        RemoteStep::Tiles { full } => {
                            if changed > 0 {
                                h264_prev.remember(bgra, stamp);
                            }
                            if full {
                                encoder.force_keyframe();
                            }
                            let Ok(chunks) = encoder.encode_frame(w, h, bgra, stamp, cursor) else {
                                still.reset();
                                return;
                            };
                            if still.heartbeat_due(!chunks.is_empty()) {
                                queue_helper_reply(PipeReply::RemoteTiles {
                                    seq: *h264_seq,
                                    screen_w: w,
                                    screen_h: h,
                                    cursor,
                                    tiles: Vec::new(),
                                    payload: Vec::new(),
                                    frame_end: true,
                                    h264: false,
                                    keyframe: false,
                                });
                            }
                            queue_tile_chunks(chunks);
                            return;
                        }
                        RemoteStep::Idle if *h264_ticks_since_kf < 150 => {
                            *h264_ticks_since_kf += 1;
                            return;
                        }
                        RemoteStep::Idle | RemoteStep::Video => {}
                    }
                    let need_kf = force_kf
                        || !h264_prev.same_size(bgra)
                        || *h264_ticks_since_kf >= 150;
                    if let Some(is_kf) = enc.encode(bgra, usize::from(w), need_kf, h264_out)
                        && h264_out.len() <= elab_proto::remote::REMOTE_H264_MAX_BYTES
                    {
                        *h264_seq = h264_seq.saturating_add(1);
                        queue_helper_reply(PipeReply::RemoteTiles {
                            seq: *h264_seq,
                            screen_w: ew,
                            screen_h: eh,
                            cursor,
                            tiles: Vec::new(),
                            payload: h264_out.clone(),
                            frame_end: true,
                            h264: true,
                            keyframe: is_kf,
                        });
                        h264_prev.remember(bgra, stamp);
                        *h264_ticks_since_kf = if is_kf { 0 } else { h264_ticks_since_kf.saturating_add(1) };
                        return;
                    }
                    // Fall back to tile encoder if H.264 encode failed or exceeded frame limit.
                }
            }
            if let Ok(chunks) = encoder.encode_frame(w, h, bgra, stamp, cursor) {
                queue_tile_chunks(chunks);
            }
        };

        loop {
            if !REMOTE_ACTIVE.load(Ordering::Relaxed) {
                // New values, not `clear()`: the picture buffers hold 16 MB at 1080p and the idle
                // helper must stay small (plan.md §7).
                encoder = RemoteTileEncoder::new();
                h264_enc = None;
                h264_disabled = false;
                h264_prev = PreviousPicture::default();
                h264_out = Vec::new();
                still.reset();
                h264_ticks_since_kf = 150;
                surface = None;
                dxgi = None;
                dxgi_retry_at = None;
                match REMOTE_WAKE_LOCK.lock() {
                    Ok(guard) => {
                        let _ = REMOTE_WAKE.wait_timeout_while(guard, Duration::from_secs(1), |()| {
                            !REMOTE_ACTIVE.load(Ordering::SeqCst)
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
                continue;
            }
            let mut force_kf = false;
            let g = REMOTE_GEN.load(Ordering::SeqCst);
            if g != seen_gen {
                seen_gen = g;
                REMOTE_FORCE_KEYFRAME.store(false, Ordering::SeqCst);
                encoder.reset();
                h264_prev.clear();
                h264_ticks_since_kf = 150;
                force_kf = true;
            } else if REMOTE_FORCE_KEYFRAME.swap(false, Ordering::AcqRel) {
                encoder.force_keyframe();
                force_kf = true;
            }
            let fps = u64::from(REMOTE_MAX_FPS.load(Ordering::Relaxed).clamp(1, 30));
            let frame_budget = Duration::from_millis((1000 / fps).max(33));
            let started = Instant::now();

            // If UAC / Lock / Winlogon secure desktop is active, pause user-desktop capture
            // immediately so stale/black Default-desktop frames never overwrite the
            // LocalSystem `secure-desktop` worker's live Winlogon frames.
            if !is_default_desktop_active() {
                surface = None;
                dxgi = None;
                dxgi_retry_at = None;
                h264_prev.clear();
                h264_ticks_since_kf = 30;
                encoder.reset();
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }

            // Prefer DXGI Desktop Duplication (tear-free, low CPU) with automatic GDI fallback
            // (e.g. UAC secure desktop, multi-monitor virtual desktop, or VM without DXGI dupl).
            let mut captured_via_dxgi = false;
            if dxgi.is_none()
                && dxgi_retry_at.is_none_or(|t| Instant::now() >= t)
            {
                match DxgiRemoteCapturer::init() {
                    Some(cap) => {
                        dxgi = Some(cap);
                        dxgi_retry_at = None;
                    }
                    None => {
                        dxgi_retry_at = Some(Instant::now() + Duration::from_secs(5));
                    }
                }
            }
            if let Some(cap) = dxgi.as_mut() {
                match cap.capture(1920, 1080) {
                    DxgiCaptureOutcome::Frame(w, h, bgra, stamp) => {
                        captured_via_dxgi = true;
                        let cursor = unsafe {
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                let sx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                                let sy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                                let sw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                                let sh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
                                scale_cursor_to_remote((pt.x, pt.y), (sx, sy, sw, sh), (w, h))
                            } else {
                                None
                            }
                        };
                        emit_frame(
                            w,
                            h,
                            bgra,
                            stamp,
                            cursor,
                            force_kf,
                            &mut encoder,
                            &mut h264_enc,
                            &mut h264_disabled,
                            &mut h264_prev,
                            &mut still,
                            &mut h264_ticks_since_kf,
                            &mut h264_seq,
                            &mut h264_out,
                        );
                    }
                    DxgiCaptureOutcome::Pending => {
                        // First DXGI frame not ready yet; fall through to GDI for this tick.
                    }
                    DxgiCaptureOutcome::Lost => {
                        dxgi = None;
                        dxgi_retry_at = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
            }

            if !captured_via_dxgi {
                match capture_virtual_screen_into(&mut surface) {
                    Ok(frame) => {
                        emit_frame(
                            frame.width,
                            frame.height,
                            frame.bgra,
                            0,
                            frame.cursor,
                            force_kf,
                            &mut encoder,
                            &mut h264_enc,
                            &mut h264_disabled,
                            &mut h264_prev,
                            &mut still,
                            &mut h264_ticks_since_kf,
                            &mut h264_seq,
                            &mut h264_out,
                        );
                    }
                    Err(_) => {
                        // Likely UAC / Winlogon secure desktop: pause user-desktop capture
                        // silently while the LocalSystem `--secure-desktop` worker takes over,
                        // and resume automatically once the user returns to the default desktop.
                        surface = None;
                        h264_prev.clear();
                        h264_ticks_since_kf = 30;
                        std::thread::sleep(Duration::from_millis(60));
                    }
                }
            }

            if let Some(rest) = frame_budget.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    });
}
