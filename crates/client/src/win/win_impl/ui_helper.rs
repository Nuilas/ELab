// SPDX-License-Identifier: GPL-3.0-or-later
//! User-session helper entry point and message loop.

use super::*;

/// Places the `Öğrenci Klasörü (O)` desktop shortcut at the bottom-right corner of the
/// primary monitor work area via the official Windows Shell COM API (`IFolderView`).
/// Best-effort: silently no-ops if `O:\` is absent, Explorer is not ready, or Auto Arrange is on.
pub(super) fn position_student_folder_shortcut_bottom_right() {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::Common::STRRET;
    use windows::Win32::UI::Shell::{
        CSIDL_DESKTOP, IFolderView, IShellBrowser, IShellFolder, IShellWindows,
        SHGDN_INFOLDER, SID_STopLevelBrowser, SVGIO_ALLVIEW, SVSI_POSITIONITEM, SWC_DESKTOP,
        SWFO_NEEDDISPATCH, ShellWindows, StrRetToBufW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    use windows::core::Interface;

    if !std::path::Path::new(r"C:\Users\Public\Desktop\Öğrenci Klasörü (O).lnk").exists() {
        return;
    }
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result: windows::core::Result<()> = (|| {
            let mut work = RECT::default();
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut RECT as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            let target_pt = POINT {
                x: (work.right - 96).max(work.left),
                y: (work.bottom - 110).max(work.top),
            };

            let shell_windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let loc = VARIANT::from(CSIDL_DESKTOP as i32);
            let empty = VARIANT::default();
            let mut hwnd = 0i32;
            let disp = shell_windows.FindWindowSW(
                &loc,
                &empty,
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            let sp: IServiceProvider = disp.cast()?;
            let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
            let shell_view = browser.QueryActiveShellView()?;
            let folder_view: IFolderView = shell_view.cast()?;
            let folder: IShellFolder = folder_view.GetFolder()?;
            let count = folder_view.ItemCount(SVGIO_ALLVIEW)?;
            for i in 0..count {
                let pidl = match folder_view.Item(i) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                let mut strret = STRRET::default();
                let matched = if folder.GetDisplayNameOf(pidl, SHGDN_INFOLDER, &mut strret).is_ok() {
                    let mut buf = [0u16; 260];
                    if StrRetToBufW(&mut strret, Some(pidl), &mut buf).is_ok() {
                        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                        let name = String::from_utf16_lossy(&buf[..len]);
                        name.contains("Öğrenci Klasörü (O)")
                    } else {
                        false
                    }
                } else {
                    false
                };
                if matched {
                    let pidls = [pidl as *const _];
                    let _ = folder_view.SelectAndPositionItems(
                        1,
                        pidls.as_ptr(),
                        Some(&target_pt),
                        SVSI_POSITIONITEM.0 as u32,
                    );
                    CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
                    break;
                }
                CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
            }
            Ok(())
        })();
        let _ = result;
        if com_ok {
            CoUninitialize();
        }
    }
}

pub fn run_ui_helper_win(updating: bool) -> Result<(), String> {
    unsafe {
        // Position the `O:\` desktop shortcut at the bottom-right once Explorer is ready.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            position_student_folder_shortcut_bottom_right();
        });
        // Clear any leftover SAS policy from an abruptly killed previous helper session.
        set_sas_policies(false);
        // Opt into Per-Monitor V2 DPI awareness before any GetSystemMetrics / GetDC /
        // CreateWindowExW call so 125–200% scaled Windows 10/11 displays never crop screen
        // captures or misalign SendInput remote clicks.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let lock_cls = wide("ELabLockWindow");
        let kvkk_cls = wide("ELabKvkkOverlay");
        let emg_cls = wide("ELabEmergencyWindow");
        let show_cls = wide("ELabShowWindow");

        let wc_show = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(show_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(show_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_show);

        let wc_lock = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(lock_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(lock_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_lock);

        let wc_kvkk = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(kvkk_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(kvkk_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_kvkk);

        let icon_res_id = PCWSTR(std::ptr::without_provenance(1));
        let big_icon = LoadImageW(
            Some(hinst.into()),
            icon_res_id,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or_default();
        let small_icon = LoadImageW(
            Some(hinst.into()),
            icon_res_id,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let wc_emg = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(emergency_wnd_proc),
            hInstance: hinst.into(),
            hIcon: big_icon,
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as *mut _),
            lpszClassName: PCWSTR(emg_cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_emg);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);

        let lock_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(lock_cls.as_ptr()),
            PCWSTR(wide("ELab Kilit").as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Kilit penceresi oluşturulamadı: {e}"))?;
        LOCK_HWND.store(lock_hwnd.0 as isize, Ordering::SeqCst);

        let show_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(show_cls.as_ptr()),
            PCWSTR(wide("ELab — Öğretmen Ekranı").as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Yayın penceresi oluşturulamadı: {e}"))?;
        SHOW_HWND.store(show_hwnd.0 as isize, Ordering::SeqCst);

        let kvkk_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            PCWSTR(kvkk_cls.as_ptr()),
            PCWSTR(wide("ELab Bildirim").as_ptr()),
            WS_POPUP,
            (vx + vw - 340).max(0),
            vy + 12,
            324,
            36,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("KVKK şeridi oluşturulamadı: {e}"))?;
        let _ = SetLayeredWindowAttributes(kvkk_hwnd, COLORREF(0), 235, LWA_ALPHA);
        KVKK_HWND.store(kvkk_hwnd.0 as isize, Ordering::SeqCst);

        // Hidden topmost Emergency Panel dialog (shown on Ctrl+Shift+F7)
        let emg_w = 460;
        let emg_h = 220;
        let emg_hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(emg_cls.as_ptr()),
            PCWSTR(wide("ELab — Acil Durum Paneli").as_ptr()),
            WS_CAPTION | WS_SYSMENU,
            vx + (vw - emg_w) / 2,
            vy + (vh - emg_h) / 2,
            emg_w,
            emg_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Acil durum penceresi oluşturulamadı: {e}"))?;
        if !big_icon.is_invalid() {
            SendMessageW(emg_hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big_icon.0 as isize)));
        }
        if !small_icon.is_invalid() {
            SendMessageW(emg_hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small_icon.0 as isize)));
        }
        EMERGENCY_HWND.store(emg_hwnd.0 as isize, Ordering::SeqCst);

        student_ui::create_notice_window(hinst.into())?;

        let _ = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("STATIC").as_ptr()),
            PCWSTR(wide("Öğretmen acil durum parolası:").as_ptr()),
            WS_CHILD | WS_VISIBLE,
            16,
            14,
            410,
            22,
            Some(emg_hwnd),
            None,
            Some(hinst.into()),
            None,
        );
        let edit_hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("EDIT").as_ptr()),
            PCWSTR(wide("").as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
            16,
            40,
            412,
            26,
            Some(emg_hwnd),
            Some(HMENU(ID_EDIT_PASS as *mut _)),
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Parola alanı oluşturulamadı: {e}"))?;
        EMERGENCY_EDIT_HWND.store(edit_hwnd.0 as isize, Ordering::SeqCst);

        let _ = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("BUTTON").as_ptr()),
            PCWSTR(wide("Kilidi Aç").as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            16,
            80,
            110,
            30,
            Some(emg_hwnd),
            Some(HMENU(ID_BTN_UNLOCK as *mut _)),
            Some(hinst.into()),
            None,
        );
        let _ = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("BUTTON").as_ptr()),
            PCWSTR(wide("Kilit + USB/İnternet Aç").as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            136,
            80,
            190,
            30,
            Some(emg_hwnd),
            Some(HMENU(ID_BTN_UNBLOCK as *mut _)),
            Some(hinst.into()),
            None,
        );
        let _ = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("BUTTON").as_ptr()),
            PCWSTR(wide("İptal").as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            336,
            80,
            92,
            30,
            Some(emg_hwnd),
            Some(HMENU(ID_BTN_CANCEL as *mut _)),
            Some(hinst.into()),
            None,
        );
        let status_hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(wide("STATIC").as_ptr()),
            PCWSTR(wide("").as_ptr()),
            WS_CHILD | WS_VISIBLE,
            16,
            124,
            412,
            44,
            Some(emg_hwnd),
            Some(HMENU(ID_LBL_STATUS as *mut _)),
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("Durum etiketi oluşturulamadı: {e}"))?;
        EMERGENCY_STATUS_HWND.store(status_hwnd.0 as isize, Ordering::SeqCst);

        if updating {
            if let Ok(mut t) = LOCK_TEXT.lock() {
                *t = "ELab güncelleniyor — lütfen bilgisayarı kapatmayın.".into();
            }
            LOCK_ACTIVE.store(true, Ordering::SeqCst);
            let _ = ShowWindow(lock_hwnd, SW_SHOW);
        }

        // Unidirectional reply writer thread (Helper -> Service)
        std::thread::spawn(|| {
            loop {
                let Some(raw_write_f) = open_service_ui_pipe(&pipe_path(UI_REP_PIPE), true) else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let mut write_f = BufWriter::with_capacity(64 * 1024, raw_write_f);
                loop {
                    let replies: Vec<PipeReply> = match HELPER_OUTBOX.lock() {
                        Ok(guard) => match HELPER_OUTBOX_CV.wait_timeout_while(
                            guard,
                            Duration::from_millis(250),
                            |q| q.is_empty(),
                        ) {
                            Ok((mut g, _)) => std::mem::take(&mut *g),
                            Err(_) => Vec::new(),
                        },
                        Err(_) => Vec::new(),
                    };
                    if replies.is_empty() {
                        continue;
                    }
                    let mut broken = false;
                    let mut wrote_any = false;
                    for r in replies {
                        match write_pipe_reply(&mut write_f, &r) {
                            Ok(()) => wrote_any = true,
                            // Pre-write validation failure (0 bytes sent): drop bad chunk & force keyframe
                            // instead of killing the writer thread on a live pipe.
                            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                                if matches!(r, PipeReply::RemoteTiles { .. }) {
                                    REMOTE_FORCE_KEYFRAME.store(true, Ordering::Release);
                                }
                            }
                            Err(_) => {
                                broken = true;
                                break;
                            }
                        }
                    }
                    if broken || (wrote_any && write_f.flush().is_err()) {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });

        // Unidirectional command reader thread (Service -> Helper)
        std::thread::spawn(|| {
            loop {
                let Some(pipe_f) = open_service_ui_pipe(&pipe_path(UI_CMD_PIPE), false) else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };

                let mut reader = BufReader::new(pipe_f);
                let mut line = String::new();
                let mut h264_decode_buf: Vec<u8> = Vec::new();
                let mut broadcast_keep_awake = false;
                while let Ok(Some(cmd)) = read_pipe_command_bounded(&mut reader, &mut line) {
                    match cmd {
                            PipeCommand::Lock { text } => {
                                if let Ok(mut g) = LOCK_TEXT.lock() {
                                    *g = text.unwrap_or_default();
                                }
                                LOCK_ACTIVE.store(true, Ordering::SeqCst);
                                let h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_LOCK_SHOW, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::Unlock => {
                                LOCK_ACTIVE.store(false, Ordering::SeqCst);
                                let h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_LOCK_HIDE, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::ShowMessage { text, timeout_s } => student_ui::show_notice(text, timeout_s),
                            PipeCommand::Tool { id, tool } => {
                                // On its own thread: a slow program must not hold up the lock.
                                std::thread::spawn(move || {
                                    let (ok, message) = match lesson::run_lesson_tool(&tool) {
                                        Ok(message) => (true, message),
                                        Err(message) => (false, message),
                                    };
                                    queue_helper_reply(PipeReply::ToolResult { id, ok, message });
                                });
                            }
                            PipeCommand::ShowSaveCountdown { seconds } => {
                                let text = format!(
                                    "Öğretmen {seconds} saniye içinde dosyaları toplayacak. Lütfen açık belgelerinizi kaydedin!"
                                );
                                student_ui::show_notice(text, Some(seconds));
                            }
                            PipeCommand::SetKvkkOverlay { text } => {
                                if let Ok(mut g) = KVKK_TEXT.lock() {
                                    *g = text.unwrap_or_default();
                                }
                                let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::CaptureThumb { max_width } => {
                                let reply = match capture_screen_jpeg_win(max_width) {
                                    Ok(jpg) => PipeReply::ThumbB64 { jpeg_b64: B64.encode(jpg) },
                                    Err(message) => PipeReply::Error { message },
                                };
                                queue_helper_reply(reply);
                            }
                            PipeCommand::GetForegroundApp => {
                                let name = foreground_app_name_win().unwrap_or_else(|| "Masaüstü".into());
                                queue_helper_reply(PipeReply::ForegroundApp { display_name: name });
                            }
                            PipeCommand::EmergencyResult { ok, message } => {
                                if let Ok(mut g) = EMERGENCY_RESULT_STATE.lock() {
                                    *g = (ok, message);
                                }
                                let h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_EMERGENCY_RESULT, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::ShowStart { width, height, windowed } => {
                                SHOW_WINDOWED.store(windowed, Ordering::Relaxed);
                                SHOW_D3D11_DISABLED.store(false, Ordering::Relaxed);
                                SHOW_NV12_DISABLED.store(false, Ordering::Relaxed);
                                SHOW_USE_NV12.store(false, Ordering::Release);
                                SHOW_STAGING_STALE.store(false, Ordering::Release);
                                if let Ok(mut nv) = SHOW_NV12.lock() {
                                    nv.data.clear();
                                    nv.width = 0;
                                    nv.height = 0;
                                }
                                if let Ok(mut dec) = SHOW_H264_DEC.lock() {
                                    *dec = MfH264Decoder::new(width, height);
                                }
                                let ok_s = SHOW_STAGING.lock().map(|mut fb| fb.reset(width, height)).unwrap_or(false);
                                let ok_f = SHOW_FB.lock().map(|mut fb| fb.reset(width, height)).unwrap_or(false);
                                if ok_s && ok_f {
                                    if !broadcast_keep_awake {
                                        set_broadcast_keep_awake(true);
                                        broadcast_keep_awake = true;
                                    }
                                    let h = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_SHOW_START, WPARAM(0), LPARAM(0));
                                }
                            }
                            PipeCommand::ShowH264 { is_keyframe, data } => {
                                // Prefer zero-CPU-conversion NV12 -> D3D11 VideoProcessor path.
                                // Falls back to CPU `nv12_to_bgra` automatically if D3D11/NV12 fails.
                                let use_nv12 = !SHOW_D3D11_DISABLED.load(Ordering::Relaxed)
                                    && !SHOW_NV12_DISABLED.load(Ordering::Relaxed);
                                if use_nv12 {
                                    let mut decoded: Option<(u16, u16, usize, usize)> = None;
                                    if let Ok(mut dec_slot) = SHOW_H264_DEC.lock() {
                                        if dec_slot.is_none() {
                                            let dims = SHOW_FB.lock().ok().map(|fb| (fb.width, fb.height));
                                            if let Some((w, h)) = dims
                                                && w > 0
                                                && h > 0
                                            {
                                                *dec_slot = MfH264Decoder::new(w, h);
                                            }
                                        }
                                        if let Some(dec) = dec_slot.as_mut() {
                                            decoded = dec.decode_nv12(&data, is_keyframe, &mut h264_decode_buf);
                                        }
                                    }
                                    if let Some((w, h, stride, coded_h)) = decoded {
                                        if let Ok(mut nv) = SHOW_NV12.lock() {
                                            nv.width = w;
                                            nv.height = h;
                                            nv.stride = stride;
                                            nv.coded_h = coded_h;
                                            std::mem::swap(&mut nv.data, &mut h264_decode_buf);
                                            SHOW_USE_NV12.store(true, Ordering::Release);
                                            SHOW_STAGING_STALE.store(true, Ordering::Release);
                                        }
                                        let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        if !hwnd.0.is_null() {
                                            let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_COMMIT, WPARAM(0), LPARAM(0));
                                        }
                                    }
                                } else {
                                    let mut decoded: Option<(u16, u16)> = None;
                                    if let Ok(mut dec_slot) = SHOW_H264_DEC.lock() {
                                        if dec_slot.is_none() {
                                            let dims = SHOW_FB.lock().ok().map(|fb| (fb.width, fb.height));
                                            if let Some((w, h)) = dims
                                                && w > 0
                                                && h > 0
                                            {
                                                *dec_slot = MfH264Decoder::new(w, h);
                                            }
                                        }
                                        if let Some(dec) = dec_slot.as_mut() {
                                            decoded = dec.decode(&data, is_keyframe, &mut h264_decode_buf);
                                        }
                                    }
                                    if let Some((w, h)) = decoded {
                                        if let Ok(mut fb) = SHOW_FB.lock() {
                                            fb.width = w;
                                            fb.height = h;
                                            std::mem::swap(&mut fb.bgra, &mut h264_decode_buf);
                                            SHOW_USE_NV12.store(false, Ordering::Release);
                                            SHOW_STAGING_STALE.store(true, Ordering::Release);
                                        }
                                        let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        if !hwnd.0.is_null() {
                                            let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_COMMIT, WPARAM(0), LPARAM(0));
                                        }
                                    }
                                }
                            }
                            PipeCommand::ShowTile { x, y, w, h, bgra } => {
                                refresh_stale_staging();
                                if SHOW_STAGING.lock().map(|mut fb| fb.blit_tile(x, y, w, h, &bgra)).unwrap_or(false) {
                                    let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                    if !hwnd.0.is_null() && !SHOW_REPAINT_PENDING.swap(true, Ordering::AcqRel)
                                        && PostMessageW(Some(hwnd), WM_APP_SHOW_REPAINT, WPARAM(0), LPARAM(0)).is_err()
                                    {
                                        SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                                    }
                                }
                            }
                            PipeCommand::ShowCommit => {
                                if commit_staging_to_front() {
                                    SHOW_USE_NV12.store(false, Ordering::Release);
                                    let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                    if !hwnd.0.is_null() {
                                        let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_COMMIT, WPARAM(0), LPARAM(0));
                                    }
                                }
                            }
                            PipeCommand::ShowStop => {
                                h264_decode_buf = Vec::new();
                                SHOW_USE_NV12.store(false, Ordering::Release);
                                if let Ok(mut nv) = SHOW_NV12.lock() {
                                    nv.data = Vec::new();
                                    nv.width = 0;
                                    nv.height = 0;
                                }
                                if broadcast_keep_awake {
                                    set_broadcast_keep_awake(false);
                                    broadcast_keep_awake = false;
                                }
                                let h = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_SHOW_STOP, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::RemoteStart { control, max_fps } => {
                                if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                                    b.clear();
                                }
                                REMOTE_CONTROL_ALLOWED.store(control, Ordering::SeqCst);
                                REMOTE_MAX_FPS.store(max_fps.clamp(1, 30), Ordering::SeqCst);
                                REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
                                REMOTE_ACTIVE.store(true, Ordering::SeqCst);
                                let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                                ensure_remote_capture_thread();
                            }
                            PipeCommand::RemoteStop => {
                                REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                                REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                                if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                                    b.clear();
                                }
                                let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                            }
                            PipeCommand::RemoteInput { event } => {
                                inject_remote_input_win(&event);
                            }
                            PipeCommand::Ping => {}
                        }
                }
                if broadcast_keep_awake {
                    set_broadcast_keep_awake(false);
                }
                REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                    b.clear();
                }
                let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                std::thread::sleep(Duration::from_secs(1));
            }
        });

        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_kb_proc), None, 0)
            .map_err(|e| format!("WH_KEYBOARD_LL kurulamadı: {e}"))?;
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), None, 0).ok();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            // Enable Tab/Enter keyboard navigation inside the Emergency Panel dialog.
            if !IsDialogMessageW(emg_hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(mh) = mouse_hook {
            let _ = UnhookWindowsHookEx(mh);
        }
        let _ = UnhookWindowsHookEx(hook);
        set_sas_policies(false);
        Ok(())
    }
}

/// Prevents the student monitor and PC from sleeping while the teacher broadcast is active.
fn set_broadcast_keep_awake(active: bool) {
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(es_flags: u32) -> u32;
    }
    let flags = if active {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: `SetThreadExecutionState` takes a plain bitmask and affects only this thread's
    // power request; no pointers or shared memory are passed.
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}
