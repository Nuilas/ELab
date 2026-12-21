// SPDX-License-Identifier: GPL-3.0-or-later
//! Session 0 helper supervisor, PID-verified pipe servers and the secure-desktop worker.

use super::*;

pub fn has_active_console_session() -> bool {
    unsafe { WTSGetActiveConsoleSessionId() != u32::MAX }
}

pub fn start_pipe_and_supervisor_win(
    exe_path: PathBuf,
    pipe: Arc<UiPipeHandle>,
) -> std::thread::JoinHandle<()> {
    pipe.set_service_mode(true);
    // Thread A: Keep user-session UI helper alive inside the active console session (2s respawn).
    // Waits on `[proc_handle, stop_event]` via `WaitForMultipleObjects` so `SERVICE_CONTROL_STOP`
    // terminates the helper immediately and never orphans a topmost lock window or locks
    // `elab-client.old.exe` during upgrades.
    let sup_pipe = pipe.clone();
    let sup_exe = exe_path.clone();
    let _ = get_or_create_stop_event();
    let sup_handle = std::thread::spawn(move || {
        let stop_ev = get_or_create_stop_event();
        // Bind every spawned helper to a kill-on-close Job Object so if the service is ever
        // force-killed (Task Manager / crash), the Windows kernel immediately terminates the
        // helper too — preventing orphan helper accumulation across restarts.
        let helper_job: HANDLE = unsafe {
            match CreateJobObjectW(None, PCWSTR::null()) {
                Ok(job) => {
                    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    let _ = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    job
                }
                Err(_) => HANDLE::default(),
            }
        };
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            if let Ok((pid, proc_handle, spawned_session)) = spawn_helper_with_handle(&sup_exe, false) {
                if !helper_job.0.is_null() {
                    unsafe {
                        let _ = AssignProcessToJobObject(helper_job, proc_handle);
                    }
                }
                sup_pipe.set_expected_helper_pid(Some(pid));
                unsafe {
                    loop {
                        let w = if !stop_ev.0.is_null() {
                            let handles = [proc_handle, stop_ev];
                            WaitForMultipleObjects(&handles, false, 1000)
                        } else {
                            WaitForSingleObject(proc_handle, 1000)
                        };
                        if w == WAIT_OBJECT_0 {
                            break;
                        }
                        let cur_session = WTSGetActiveConsoleSessionId();
                        if SERVICE_STOP.load(Ordering::Relaxed) || cur_session != spawned_session {
                            let _ = TerminateProcess(proc_handle, 0);
                            let _ = WaitForSingleObject(proc_handle, 2000);
                            break;
                        }
                    }
                    let _ = CloseHandle(proc_handle);
                }
                sup_pipe.set_expected_helper_pid(None);
            }
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            if !stop_ev.0.is_null() {
                let _ = unsafe { WaitForSingleObject(stop_ev, 2000) };
            } else {
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        if !helper_job.0.is_null() {
            unsafe {
                let _ = CloseHandle(helper_job);
            }
        }
    });

    let active_helper_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let rep_active_pid = active_helper_pid.clone();
    let sup_pipe_wake = pipe.clone();

    /// Creates a single-instance named pipe with an explicit SDDL DACL:
    /// `SY` (LocalSystem) gets Full Control; `IU` (Interactive User) gets only Read/Write
    /// (`GRGW`, never `FILE_CREATE_PIPE_INSTANCE` or `WRITE_DAC`), paired with
    /// `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and
    /// `GetNamedPipeClientProcessId == expected_helper_pid` (OWASP A01).
    unsafe fn create_ui_pipe(
        pipe_name: &[u16],
        access: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    ) -> HANDLE {
        let sddl = wide("D:(A;;GA;;;SY)(A;;GRGW;;;IU)");
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut psd,
                None,
            )
            .is_ok()
        };
        if !ok || psd.0.is_null() {
            return INVALID_HANDLE_VALUE;
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: psd.0,
            bInheritHandle: false.into(),
        };
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_name.as_ptr()),
                access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE
                    | PIPE_READMODE_BYTE
                    | PIPE_WAIT
                    | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                Some(&sa),
            )
        };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(psd.0)));
        }
        handle
    }

    // Thread B1: Unidirectional outbound command pipe (Service -> Helper), PID-verified
    let cmd_pipe = pipe.clone();
    let cmd_active_pid = active_helper_pid.clone();
    std::thread::spawn(move || {
        let pipe_name = wide(UI_CMD_PIPE);
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            let h = unsafe { create_ui_pipe(&pipe_name, PIPE_ACCESS_OUTBOUND) };
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let connected = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                Err(_) => false,
            };
            if !connected {
                unsafe { let _ = CloseHandle(h); }
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let mut client_pid = 0u32;
            let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                && verify_pipe_client_pid(client_pid, cmd_pipe.expected_helper_pid());
            if !pid_ok {
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                    let _ = CloseHandle(h);
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            cmd_active_pid.store(client_pid, Ordering::Release);
            let raw_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
            let mut file = BufWriter::with_capacity(64 * 1024, raw_file);
            cmd_pipe.replay_sticky_state();
            while !SERVICE_STOP.load(Ordering::Relaxed)
                && cmd_active_pid.load(Ordering::Acquire) == client_pid
            {
                let cmds = cmd_pipe.wait_drain_queued(Duration::from_millis(250));
                if cmds.is_empty() {
                    continue;
                }
                let mut broken = false;
                let mut wrote_any = false;
                for cmd in cmds {
                    match write_pipe_command(&mut file, &cmd) {
                        Ok(()) => wrote_any = true,
                        // Pre-write validation failure (0 bytes sent): drop bad frame, keep pipe alive.
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                        Err(_) => {
                            broken = true;
                            break;
                        }
                    }
                }
                if broken || (wrote_any && file.flush().is_err()) {
                    break;
                }
            }
        }
    });

    // Thread B2: Unidirectional inbound reply pipe (Helper -> Service), PID-verified
    std::thread::spawn(move || {
        let pipe_name = wide(UI_REP_PIPE);
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            let h = unsafe { create_ui_pipe(&pipe_name, PIPE_ACCESS_INBOUND) };
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let connected = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                Err(_) => false,
            };
            if !connected {
                unsafe { let _ = CloseHandle(h); }
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let mut client_pid = 0u32;
            let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                && verify_pipe_client_pid(client_pid, sup_pipe_wake.expected_helper_pid());
            if !pid_ok {
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                    let _ = CloseHandle(h);
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            let read_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
            let mut rd = BufReader::new(read_file);
            let mut resp_line = String::new();
            while let Ok(Some(reply)) = read_pipe_reply_bounded(&mut rd, &mut resp_line) {
                match reply {
                    PipeReply::ThumbB64 { jpeg_b64 } => {
                        if let Ok(bytes) = B64.decode(jpeg_b64.as_bytes()) {
                            sup_pipe_wake.store_thumb_jpeg(bytes);
                        }
                    }
                    PipeReply::ForegroundApp { display_name } => {
                        sup_pipe_wake.store_fg_app(display_name);
                    }
                    PipeReply::EmergencyUnlockRequest { password, action } => {
                        sup_pipe_wake.push_emergency_request(password, action);
                    }
                    PipeReply::RemoteTiles {
                        seq,
                        screen_w,
                        screen_h,
                        cursor,
                        tiles,
                        payload,
                        frame_end,
                        h264,
                        keyframe,
                    } => {
                        sup_pipe_wake.push_remote_tiles(RemoteTilesReply {
                            seq,
                            screen_w,
                            screen_h,
                            cursor,
                            tiles,
                            payload,
                            frame_end,
                            h264,
                            keyframe,
                        });
                    }
                    PipeReply::RemoteStatus { ok, message } => {
                        sup_pipe_wake.push_remote_status(ok, message);
                    }
                    _ => {}
                }
            }
            // Helper disconnected/died: wake the outbound command pipe only if this PID is
            // still the active helper (never tear down a freshly spawned replacement helper).
            if rep_active_pid
                .compare_exchange(client_pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                sup_pipe_wake.notify_pending();
            }
        }
    });

    // Thread C1..C3: On-demand LocalSystem UAC / Winlogon secure-desktop worker + pipes.
    // Only spawns while a remote session is active; terminates immediately on RemoteStop.
    let sec_exe = exe_path;
    let sec_sup_pipe = pipe.clone();
    std::thread::spawn(move || {
        let stop_ev = get_or_create_stop_event();
        let sec_job: HANDLE = unsafe {
            match CreateJobObjectW(None, PCWSTR::null()) {
                Ok(job) => {
                    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    let _ = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    job
                }
                Err(_) => HANDLE::default(),
            }
        };
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            if !sec_sup_pipe.is_remote_active() {
                if !stop_ev.0.is_null() {
                    let _ = unsafe { WaitForSingleObject(stop_ev, 60) };
                } else {
                    std::thread::sleep(Duration::from_millis(60));
                }
                continue;
            }
            if let Ok((pid, proc_handle, thread_handle, spawned_session)) =
                spawn_secure_desktop_worker(&sec_exe)
            {
                if !sec_job.0.is_null() {
                    unsafe {
                        let _ = AssignProcessToJobObject(sec_job, proc_handle);
                    }
                }
                // Register expected PID BEFORE resuming the worker thread so its first
                // SECURE_CMD_PIPE / SECURE_REP_PIPE connect never races against `None`.
                sec_sup_pipe.set_expected_secure_pid(Some(pid));
                unsafe {
                    let _ = ResumeThread(thread_handle);
                    let _ = CloseHandle(thread_handle);
                    loop {
                        let w = if !stop_ev.0.is_null() {
                            let handles = [proc_handle, stop_ev];
                            WaitForMultipleObjects(&handles, false, 200)
                        } else {
                            WaitForSingleObject(proc_handle, 200)
                        };
                        if w == WAIT_OBJECT_0 {
                            break;
                        }
                        let cur_session = WTSGetActiveConsoleSessionId();
                        if SERVICE_STOP.load(Ordering::Relaxed)
                            || !sec_sup_pipe.is_remote_active()
                            || cur_session != spawned_session
                        {
                            let _ = TerminateProcess(proc_handle, 0);
                            let _ = WaitForSingleObject(proc_handle, 1500);
                            break;
                        }
                    }
                    let _ = CloseHandle(proc_handle);
                }
                sec_sup_pipe.set_expected_secure_pid(None);
            } else {
                std::thread::sleep(Duration::from_millis(400));
            }
        }
        if !sec_job.0.is_null() {
            unsafe {
                let _ = CloseHandle(sec_job);
            }
        }
    });

    /// LocalSystem-only (`D:(A;;GA;;;SY)`) pipe: neither standard nor admin students can connect.
    unsafe fn create_system_only_pipe(
        pipe_name: &[u16],
        access: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    ) -> HANDLE {
        let sddl = wide("D:(A;;GA;;;SY)");
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut psd,
                None,
            )
            .is_ok()
        };
        if !ok || psd.0.is_null() {
            return INVALID_HANDLE_VALUE;
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: psd.0,
            bInheritHandle: false.into(),
        };
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_name.as_ptr()),
                access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                Some(&sa),
            )
        };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(psd.0)));
        }
        handle
    }

    let sec_active_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let sec_cmd_pipe = pipe.clone();
    let sec_cmd_pid = sec_active_pid.clone();
    std::thread::spawn(move || {
        let pipe_name = wide(SECURE_CMD_PIPE);
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            let h = unsafe { create_system_only_pipe(&pipe_name, PIPE_ACCESS_OUTBOUND) };
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let connected = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                Err(_) => false,
            };
            if !connected {
                unsafe { let _ = CloseHandle(h); }
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let mut client_pid = 0u32;
            let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                && verify_pipe_client_pid(client_pid, sec_cmd_pipe.expected_secure_pid());
            if !pid_ok {
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                    let _ = CloseHandle(h);
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            sec_cmd_pid.store(client_pid, Ordering::Release);
            let raw_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
            let mut file = BufWriter::with_capacity(64 * 1024, raw_file);
            sec_cmd_pipe.replay_secure_remote();
            while !SERVICE_STOP.load(Ordering::Relaxed)
                && sec_cmd_pid.load(Ordering::Acquire) == client_pid
            {
                let cmds = sec_cmd_pipe.wait_drain_secure_queued(Duration::from_millis(250));
                if cmds.is_empty() {
                    continue;
                }
                let mut broken = false;
                let mut wrote_any = false;
                for cmd in cmds {
                    match write_pipe_command(&mut file, &cmd) {
                        Ok(()) => wrote_any = true,
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                        Err(_) => {
                            broken = true;
                            break;
                        }
                    }
                }
                if broken || (wrote_any && file.flush().is_err()) {
                    break;
                }
            }
        }
    });

    let sec_rep_pipe = pipe;
    let sec_rep_pid = sec_active_pid;
    std::thread::spawn(move || {
        let pipe_name = wide(SECURE_REP_PIPE);
        loop {
            if SERVICE_STOP.load(Ordering::Relaxed) {
                break;
            }
            let h = unsafe { create_system_only_pipe(&pipe_name, PIPE_ACCESS_INBOUND) };
            if h == INVALID_HANDLE_VALUE {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let connected = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                Err(_) => false,
            };
            if !connected {
                unsafe { let _ = CloseHandle(h); }
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let mut client_pid = 0u32;
            let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                && verify_pipe_client_pid(client_pid, sec_rep_pipe.expected_secure_pid());
            if !pid_ok {
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                    let _ = CloseHandle(h);
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let read_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
            let mut rd = BufReader::new(read_file);
            let mut resp_line = String::new();
            while let Ok(Some(reply)) = read_pipe_reply_bounded(&mut rd, &mut resp_line) {
                if let PipeReply::RemoteTiles {
                    seq,
                    screen_w,
                    screen_h,
                    cursor,
                    tiles,
                    payload,
                    frame_end,
                    h264,
                    keyframe,
                } = reply
                {
                    sec_rep_pipe.push_remote_tiles(RemoteTilesReply {
                        seq,
                        screen_w,
                        screen_h,
                        cursor,
                        tiles,
                        payload,
                        frame_end,
                        h264,
                        keyframe,
                    });
                }
            }
            if sec_rep_pid
                .compare_exchange(client_pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                sec_rep_pipe.notify_secure();
            }
        }
    });

    sup_handle
}

/// Spawns `elab-client.exe secure-desktop` suspended inside the active console session using a
/// duplicated `LocalSystem` primary token bound to `winsta0\winlogon` so UAC prompts and the
/// Windows Login / Lock (`LogonUI`) screen can be captured and controlled while a remote
/// session is active. Caller must register `expected_secure_pid` and call `ResumeThread`.
pub(super) fn spawn_secure_desktop_worker(exe_path: &Path) -> Result<(u32, HANDLE, HANDLE, u32), String> {
    unsafe {
        let session_id = WTSGetActiveConsoleSessionId();
        if session_id == u32::MAX {
            return Err("aktif konsol oturumu yok".into());
        }
        let mut cur_token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut cur_token)
            .map_err(|e| format!("OpenProcessToken başarısız: {e}"))?;
        let mut dup_token = HANDLE::default();
        let dup_res = DuplicateTokenEx(
            cur_token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_token,
        );
        let _ = CloseHandle(cur_token);
        dup_res.map_err(|e| format!("DuplicateTokenEx başarısız: {e}"))?;

        let set_res = SetTokenInformation(
            dup_token,
            TokenSessionId,
            (&session_id as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        if let Err(e) = set_res {
            let _ = CloseHandle(dup_token);
            return Err(format!("SetTokenInformation(TokenSessionId) başarısız: {e}"));
        }

        let mut cmdline = wide(&format!("\"{}\" secure-desktop", exe_path.display()));
        let mut desktop = wide(r"winsta0\winlogon");
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let res = CreateProcessAsUserW(
            Some(dup_token),
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | CREATE_SUSPENDED,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_token);
        res.map_err(|e| format!("CreateProcessAsUserW(secure-desktop) başarısız: {e}"))?;
        harden_process_dacl(pi.hProcess);
        let pid = pi.dwProcessId;
        Ok((pid, pi.hProcess, pi.hThread, session_id))
    }
}

/// Returns `true` iff the active input desktop is the normal interactive `Default` desktop.
/// Used by the user-session `ui` helper so it pauses capture immediately during UAC / Lock /
/// Winlogon instead of sending stale or black GDI frames over the `secure-desktop` worker.
pub(super) fn is_default_desktop_active() -> bool {
    unsafe {
        let Ok(hdesk) = OpenInputDesktop(
            Default::default(),
            false,
            DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
        ) else {
            return false;
        };
        let mut name_buf = [0u16; 128];
        let mut needed = 0u32;
        let got_name = GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(name_buf.as_mut_ptr().cast()),
            (name_buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .is_ok();
        let _ = CloseDesktop(hdesk);
        if !got_name {
            return false;
        }
        let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
        let name = String::from_utf16_lossy(&name_buf[..end]);
        name.eq_ignore_ascii_case("Default")
    }
}

/// Returns `true` iff the active console input desktop is a non-Default secure desktop
/// (e.g. `Winlogon` during UAC prompts or `Ctrl+Alt+Del`). Uses read-only `DESKTOP_READOBJECTS`
/// without calling `SetThreadDesktop` (the worker process is already spawned on `winsta0\winlogon`,
/// avoiding `ERROR_BUSY` when GDI DCs are active on the capture thread).
pub(super) fn is_input_desktop_secure() -> bool {
    unsafe {
        let Ok(hdesk) = OpenInputDesktop(
            Default::default(),
            false,
            DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
        ) else {
            return false;
        };
        let mut name_buf = [0u16; 128];
        let mut needed = 0u32;
        let got_name = GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(name_buf.as_mut_ptr().cast()),
            (name_buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .is_ok();
        let _ = CloseDesktop(hdesk);
        if !got_name {
            return false;
        }
        let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
        let name = String::from_utf16_lossy(&name_buf[..end]);
        !name.is_empty() && !name.eq_ignore_ascii_case("Default")
    }
}

/// Best-effort attach of the calling thread to the current input desktop (used on fresh threads
/// that own no GDI/USER objects, e.g. right before injecting input on Winlogon).
pub(super) fn try_attach_input_desktop() {
    unsafe {
        if let Ok(hdesk) = OpenInputDesktop(
            Default::default(),
            false,
            DESKTOP_ACCESS_FLAGS(0x01FF),
        ) {
            let _ = SetThreadDesktop(hdesk);
            let _ = CloseDesktop(hdesk);
        }
    }
}

/// `true` iff process `pid` runs as `NT AUTHORITY\SYSTEM` (S-1-5-18).
pub(super) fn process_is_local_system(pid: u32) -> bool {
    unsafe {
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut tok = HANDLE::default();
        let tok_ok = OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_ok();
        let _ = CloseHandle(proc_h);
        if !tok_ok {
            return false;
        }
        // u64 storage keeps the TOKEN_USER header pointer-aligned.
        let mut buf = [0u64; 64];
        let mut ret_len = 0u32;
        let got = GetTokenInformation(
            tok,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            std::mem::size_of_val(&buf) as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        if !got {
            return false;
        }
        let tu = &*(buf.as_ptr().cast::<TOKEN_USER>());
        IsWellKnownSid(tu.User.Sid, WinLocalSystemSid).as_bool()
    }
}

/// Opens a service-owned `SECURE_*_PIPE` from the LocalSystem worker. Pipe squatting defence
/// (OWASP A01): the server end must be a LocalSystem process (a student process that grabbed
/// the name between service pipe instances fails this), and `SECURITY_IDENTIFICATION` QoS stops
/// any pipe server from impersonating this SYSTEM token.
pub(super) fn open_trusted_system_pipe(name: &str, write: bool) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    let f = std::fs::OpenOptions::new()
        .read(!write)
        .write(write)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)
        .ok()?;
    let mut server_pid = 0u32;
    unsafe { GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut server_pid) }.ok()?;
    process_is_local_system(server_pid).then_some(f)
}

/// Opens a service-owned `UI_*_PIPE` from the per-user helper. The helper runs with the
/// student's token and cannot query a SYSTEM process token, so it checks the pipe server's
/// session instead: the service lives in session 0, where a student process cannot run. This
/// stops a student process that grabbed the name between service instances from feeding the
/// helper (no `Lock`) or reading its replies (OWASP A01, pipe squatting).
pub(super) fn open_service_ui_pipe(name: &str, write: bool) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    let f = std::fs::OpenOptions::new()
        .read(!write)
        .write(write)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)
        .ok()?;
    let mut session = u32::MAX;
    unsafe { GetNamedPipeServerSessionId(HANDLE(f.as_raw_handle()), &mut session) }.ok()?;
    (session == 0).then_some(f)
}

/// On-demand `LocalSystem` worker for UAC / Winlogon secure-desktop capture and input injection.
/// Spawned directly on `winsta0\winlogon`; idles at 0% CPU whenever the interactive user is on
/// the normal `Default` desktop and takes over seamlessly the instant a UAC prompt appears.
pub fn run_secure_desktop_worker_win() -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // Command reader thread (`SECURE_CMD_PIPE`)
    std::thread::spawn(|| {
        try_attach_input_desktop();
        loop {
            let Some(pipe_f) = open_trusted_system_pipe(SECURE_CMD_PIPE, false) else {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            let mut reader = BufReader::new(pipe_f);
            let mut line = String::new();
            while let Ok(Some(cmd)) = read_pipe_command_bounded(&mut reader, &mut line) {
                match cmd {
                    PipeCommand::RemoteStart { control, max_fps } => {
                        REMOTE_CONTROL_ALLOWED.store(control, Ordering::SeqCst);
                        REMOTE_MAX_FPS.store(max_fps.clamp(1, 30), Ordering::SeqCst);
                        REMOTE_ACTIVE.store(true, Ordering::SeqCst);
                    }
                    PipeCommand::RemoteStop => {
                        REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                        REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                        std::process::exit(0);
                    }
                    PipeCommand::RemoteInput { event } if is_input_desktop_secure() => {
                        // Only inject input while the active input desktop is Winlogon/UAC;
                        // on Default desktop the normal user helper handles input.
                        try_attach_input_desktop();
                        inject_remote_input_win(&event);
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    // Capture + reply writer loop (`SECURE_REP_PIPE`).
    // Uses pure GDI + lossless zstd tiles on Winlogon (zero COM/Media Foundation dependency,
    // guaranteed first-frame delivery on UAC prompts).
    let mut surface: Option<RemoteGdiSurface> = None;
    let mut encoder = RemoteTileEncoder::new();
    let mut rep_writer: Option<BufWriter<std::fs::File>> = None;
    let mut was_secure = false;

    loop {
        if rep_writer.is_none()
            && let Some(f) = open_trusted_system_pipe(SECURE_REP_PIPE, true)
        {
            rep_writer = Some(BufWriter::with_capacity(64 * 1024, f));
        }
        if !REMOTE_ACTIVE.load(Ordering::Relaxed) {
            surface = None;
            encoder.reset();
            was_secure = false;
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }
        if !is_input_desktop_secure() {
            if was_secure {
                surface = None;
                encoder.reset();
                was_secure = false;
            }
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }
        if !was_secure {
            // Entering Winlogon / LogonUI: release any stale GDI DC, attach to the active
            // Winlogon desktop handle, and force a full keyframe so the screen appears at once.
            surface = None;
            try_attach_input_desktop();
            encoder.reset();
            was_secure = true;
        }

        let mut pipe_broken = false;
        if let Some(wr) = rep_writer.as_mut() {
            match capture_virtual_screen_into(&mut surface) {
                Ok(frame) => {
                    if let Ok(chunks) =
                        encoder.encode_frame(frame.width, frame.height, frame.bgra, frame.cursor)
                    {
                        for ch in chunks {
                            let reply = PipeReply::RemoteTiles {
                                seq: ch.seq,
                                screen_w: ch.screen_w,
                                screen_h: ch.screen_h,
                                cursor: ch.cursor,
                                tiles: ch.tiles,
                                payload: ch.payload,
                                frame_end: ch.frame_end,
                                h264: false,
                                keyframe: false,
                            };
                            if write_pipe_reply(wr, &reply).is_err() {
                                pipe_broken = true;
                                break;
                            }
                        }
                        if !pipe_broken && wr.flush().is_err() {
                            pipe_broken = true;
                        }
                    }
                }
                Err(_) => {
                    surface = None;
                    try_attach_input_desktop();
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }
        if pipe_broken {
            rep_writer = None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn spawn_helper_with_handle(exe_path: &Path, updating: bool) -> Result<(u32, HANDLE, u32), String> {
    unsafe {
        let session_id = WTSGetActiveConsoleSessionId();
        if session_id == u32::MAX {
            return Err("aktif konsol oturumu yok".into());
        }
        let mut user_token = HANDLE::default();
        WTSQueryUserToken(session_id, &mut user_token)
            .map_err(|e| format!("WTSQueryUserToken başarısız: {e}"))?;

        let mut env_block: *mut std::ffi::c_void = std::ptr::null_mut();
        let env_ok = CreateEnvironmentBlock(&mut env_block, Some(user_token), false).is_ok()
            && !env_block.is_null();

        let mut cmdline = wide(&if updating {
            format!("\"{}\" ui --updating", exe_path.display())
        } else {
            format!("\"{}\" ui", exe_path.display())
        });
        let mut desktop = wide(r"winsta0\default");
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let res = CreateProcessAsUserW(
            Some(user_token),
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            if env_ok { Some(env_block) } else { None },
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        if env_ok {
            let _ = DestroyEnvironmentBlock(env_block);
        }
        let _ = CloseHandle(user_token);
        res.map_err(|e| format!("CreateProcessAsUserW başarısız: {e}"))?;
        // Lock helper process DACL immediately so Task Manager / taskkill cannot terminate it.
        harden_process_dacl(pi.hProcess);
        let pid = pi.dwProcessId;
        let _ = CloseHandle(pi.hThread);
        Ok((pid, pi.hProcess, session_id))
    }
}
