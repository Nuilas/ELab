// SPDX-License-Identifier: GPL-3.0-or-later
//! Service Control Manager lifecycle, stop event and process hardening.

use super::*;

pub(super) fn get_or_create_stop_event() -> HANDLE {
    let cur = SERVICE_STOP_EVENT.load(Ordering::Acquire);
    if cur != 0 {
        return HANDLE(cur as *mut _);
    }
    let Ok(ev) = (unsafe { CreateEventW(None, true, SERVICE_STOP.load(Ordering::Acquire), None) }) else {
        return HANDLE::default();
    };
    let raw = ev.0 as isize;
    match SERVICE_STOP_EVENT.compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => ev,
        Err(existing) => {
            unsafe { let _ = CloseHandle(ev); }
            HANDLE(existing as *mut _)
        }
    }
}

pub fn signal_service_stop_win() {
    SERVICE_STOP.store(true, Ordering::SeqCst);
    let ev = get_or_create_stop_event();
    if !ev.0.is_null() {
        unsafe { let _ = SetEvent(ev); }
    }
}

pub fn is_service_stopping_win() -> bool {
    SERVICE_STOP.load(Ordering::Acquire)
}

pub fn active_user_profile_dir_win() -> Result<PathBuf, String> {
    const MAX_PROFILE_DIR_CHARS: u32 = 32_768;
    unsafe {
        let session_id = WTSGetActiveConsoleSessionId();
        if session_id == u32::MAX {
            return Err("oturum açmış kullanıcı yok".into());
        }
        let mut raw_token = HANDLE::default();
        if let Err(e) = WTSQueryUserToken(session_id, &mut raw_token) {
            if e.code() == ERROR_NO_TOKEN.to_hresult()
                || e.code() == ERROR_NOT_FOUND.to_hresult()
            {
                return Err("oturum açmış kullanıcı yok".into());
            }
            return Err(format!("WTSQueryUserToken başarısız: {e}"));
        }
        if raw_token.is_invalid() {
            return Err("oturum açmış kullanıcı yok".into());
        }
        let mut len: u32 = 0;
        let _ = GetUserProfileDirectoryW(raw_token, Some(PWSTR::null()), &mut len);
        if len == 0 || len > MAX_PROFILE_DIR_CHARS {
            let _ = CloseHandle(raw_token);
            return Err("kullanıcı profili dizini boyutu alınamadı".into());
        }
        let mut buf = vec![0u16; len as usize];
        let res = GetUserProfileDirectoryW(raw_token, Some(PWSTR(buf.as_mut_ptr())), &mut len);
        let _ = CloseHandle(raw_token);
        res.map_err(|e| format!("GetUserProfileDirectoryW başarısız: {e}"))?;
        let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if nul_pos == 0 {
            return Err("kullanıcı profili dizini boş".into());
        }
        use std::os::windows::ffi::OsStringExt;
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..nul_pos])))
    }
}

pub(super) unsafe extern "system" fn service_ctrl_handler(
    ctrl: u32,
    _event_type: u32,
    _event_data: *mut std::ffi::c_void,
    _context: *mut std::ffi::c_void,
) -> u32 {
    let handle = SERVICE_STATUS_HANDLE(SERVICE_STATUS_HANDLE_RAW.load(Ordering::SeqCst) as *mut _);
    match ctrl {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            signal_service_stop_win();
            let st = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: SERVICE_STOP_PENDING,
                dwControlsAccepted: 0,
                dwWin32ExitCode: 0,
                dwServiceSpecificExitCode: 0,
                dwCheckPoint: 1,
                dwWaitHint: 3000,
            };
            let _ = unsafe { SetServiceStatus(handle, &st) };
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => 0,
    }
}

/// Restricts a process handle's DACL so only `LocalSystem` (`SY`) holds `PROCESS_TERMINATE`,
/// `PROCESS_SUSPEND_RESUME`, `PROCESS_VM_WRITE`, and `WRITE_DAC`; `Administrators` (`BA`) and
/// `Interactive Users` (`IU`) receive read-only query/sync rights (`0x00101000`), blocking
/// Task Manager "End Task" and `taskkill /F` while keeping service-controlled updates/shutdown working.
/// The `OWNER RIGHTS` (`OW`) ACE removes the owner's implicit `WRITE_DAC`: the helper runs with
/// the student's token, so without it the student could rewrite this DACL and kill the helper.
pub(super) unsafe fn harden_process_dacl(proc_handle: HANDLE) {
    let sddl = wide("D:P(A;;GA;;;SY)(A;;0x00101000;;;BA)(A;;0x00101000;;;IU)(A;;0x00101000;;;OW)");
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
        return;
    }
    let mut dacl_present = windows::Win32::Foundation::BOOL(0);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut dacl_defaulted = windows::Win32::Foundation::BOOL(0);
    if unsafe {
        GetSecurityDescriptorDacl(psd, &mut dacl_present, &mut p_dacl, &mut dacl_defaulted)
    }
    .is_ok()
        && dacl_present.as_bool()
        && !p_dacl.is_null()
    {
        let _ = unsafe {
            SetSecurityInfo(
                proc_handle,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(p_dacl),
                None,
            )
        };
    }
    unsafe {
        let _ = LocalFree(Some(HLOCAL(psd.0)));
    }
}

pub(super) unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    unsafe {
        harden_process_dacl(GetCurrentProcess());
    }
    // Configure 1s automatic SCM recovery so the service restarts immediately if killed.
    let _ = std::process::Command::new("sc.exe")
        .args([
            "failure",
            "ELabIstemci",
            "reset=",
            "0",
            "actions=",
            "restart/1000/restart/1000/restart/1000",
        ])
        .output();
    let svc_name = wide("ELabIstemci");
    let Ok(handle) = (unsafe {
        RegisterServiceCtrlHandlerExW(
            PCWSTR(svc_name.as_ptr()),
            Some(service_ctrl_handler),
            None,
        )
    }) else {
        return;
    };
    SERVICE_STATUS_HANDLE_RAW.store(handle.0 as isize, Ordering::SeqCst);

    let mut st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: SERVICE_START_PENDING,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 1,
        dwWaitHint: 5000,
    };
    let _ = unsafe { SetServiceStatus(handle, &st) };

    st.dwCurrentState = SERVICE_RUNNING;
    st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
    st.dwCheckPoint = 0;
    st.dwWaitHint = 0;
    let _ = unsafe { SetServiceStatus(handle, &st) };

    let entry = SERVICE_ENTRY.lock().ok().and_then(|mut g| g.take());
    if let Some(f) = entry {
        f();
    }

    st.dwCurrentState = SERVICE_STOPPED;
    st.dwControlsAccepted = 0;
    let _ = unsafe { SetServiceStatus(handle, &st) };
}

pub fn run_service_dispatcher<F>(entry: F) -> Result<(), String>
where
    F: FnOnce() + Send + 'static,
{
    if let Ok(mut g) = SERVICE_ENTRY.lock() {
        *g = Some(Box::new(entry));
    }
    let mut svc_name = wide("ELabIstemci");
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(svc_name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR::null(),
            lpServiceProc: None,
        },
    ];

    match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        Ok(()) => Ok(()),
        Err(e) if e.code() == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.to_hresult() => {
            // Started directly from an interactive console — run entry directly
            if let Some(f) = SERVICE_ENTRY.lock().ok().and_then(|mut g| g.take()) {
                f();
            }
            Ok(())
        }
        Err(e) => Err(format!("StartServiceCtrlDispatcherW başarısız: {e}")),
    }
}
