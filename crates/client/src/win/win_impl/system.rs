// SPDX-License-Identifier: GPL-3.0-or-later
//! Registry/USB/TCP helpers, forced power, process metrics and foreground app name.

use super::*;

pub fn is_usbstor_disabled_win() -> bool {
    let subkey = wide(r"SYSTEM\CurrentControlSet\Services\USBSTOR");
    let val_name = wide("Start");
    let mut data: u32 = 0;
    let mut cb: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(val_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut cb),
        )
    };
    status.is_ok() && data == 4
}

pub fn close_tcp_connections_to_win(ips: &std::collections::HashSet<std::net::Ipv4Addr>) -> usize {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetTcpTable, MIB_TCP_STATE_DELETE_TCB, MIB_TCP_STATE_ESTAB, MIB_TCPROW_LH, MIB_TCPTABLE,
        SetTcpEntry,
    };
    if ips.is_empty() {
        return 0;
    }
    // u64 backing keeps the table 8-byte aligned; the size is re-queried if it grew meanwhile.
    let mut size: u32 = 0;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..4 {
        let ptr = (!buf.is_empty()).then(|| buf.as_mut_ptr().cast::<MIB_TCPTABLE>());
        let rc = unsafe { GetTcpTable(ptr, &mut size, false) };
        if rc == 0 && !buf.is_empty() {
            ok = true;
            break;
        }
        if rc != ERROR_INSUFFICIENT_BUFFER.0 {
            return 0;
        }
        buf = vec![0u64; (size as usize).div_ceil(8) + 1];
    }
    if !ok {
        return 0;
    }
    let base = buf.as_ptr().cast::<u8>();
    let rows_off = std::mem::offset_of!(MIB_TCPTABLE, table);
    let row_sz = std::mem::size_of::<MIB_TCPROW_LH>();
    let cap = (buf.len() * 8).saturating_sub(rows_off) / row_sz;
    // SAFETY: `dwNumEntries` is the first u32 of the table GetTcpTable just filled; the row
    // count is clamped to what fits in `buf`, and rows are plain-old-data.
    let n = (unsafe { base.cast::<u32>().read() } as usize).min(cap);
    let rows = unsafe { std::slice::from_raw_parts(base.add(rows_off).cast::<MIB_TCPROW_LH>(), n) };
    let mut dropped = 0;
    for row in rows {
        // SAFETY: both union members are the same 4-byte state value.
        let state = unsafe { row.Anonymous.dwState };
        if state != MIB_TCP_STATE_ESTAB.0 as u32 {
            continue;
        }
        // dwRemoteAddr holds the in_addr bytes in network order.
        if !ips.contains(&std::net::Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes())) {
            continue;
        }
        let mut kill = *row;
        kill.Anonymous.State = MIB_TCP_STATE_DELETE_TCB;
        if unsafe { SetTcpEntry(&kill) } == 0 {
            dropped += 1;
        }
    }
    dropped
}

pub(super) const CHROMIUM_POLICY_KEYS: [&str; 2] = [
    r"SOFTWARE\Policies\Google\Chrome",
    r"SOFTWARE\Policies\Microsoft\Edge",
];
pub(super) const FIREFOX_DOH_KEY: &str = r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS";

pub(super) fn policy_dword(subkey: &str, name: &str, value: u32, on: bool) {
    use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW};
    let (wsub, wname) = (wide(subkey), wide(name));
    unsafe {
        if on {
            let data = value.to_le_bytes();
            let _ = RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                PCWSTR(wname.as_ptr()),
                REG_DWORD.0,
                Some(data.as_ptr().cast()),
                4,
            );
            return;
        }
        let mut cur: u32 = 0;
        let mut cb: u32 = 4;
        let st = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wsub.as_ptr()),
            PCWSTR(wname.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut cur as *mut u32).cast()),
            Some(&mut cb),
        );
        if st.is_ok() && cur == value {
            let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(wsub.as_ptr()), PCWSTR(wname.as_ptr()));
        }
    }
}

pub(super) fn policy_sz(subkey: &str, name: &str, value: &str, on: bool) {
    use windows::Win32::System::Registry::{REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
    let (wsub, wname, wval) = (wide(subkey), wide(name), wide(value));
    unsafe {
        if on {
            let _ = RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                PCWSTR(wname.as_ptr()),
                REG_SZ.0,
                Some(wval.as_ptr().cast()),
                (wval.len() * 2) as u32,
            );
            return;
        }
        let mut cur = [0u16; 16];
        let mut cb: u32 = (cur.len() * 2) as u32;
        let st = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wsub.as_ptr()),
            PCWSTR(wname.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(cur.as_mut_ptr().cast()),
            Some(&mut cb),
        );
        let len = (cb as usize / 2).saturating_sub(1).min(cur.len());
        if st.is_ok() && String::from_utf16_lossy(&cur[..len]) == value {
            let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(wsub.as_ptr()), PCWSTR(wname.as_ptr()));
        }
    }
}

pub fn set_browser_site_block_policies_win(on: bool) {
    for key in CHROMIUM_POLICY_KEYS {
        policy_dword(key, "QuicAllowed", 0, on);
        policy_sz(key, "DnsOverHttpsMode", "off", on);
    }
    policy_dword(FIREFOX_DOH_KEY, "Enabled", 0, on);
}

pub fn set_udp_rcvbuf_win(sock: &tokio::net::UdpSocket, bytes: i32) {
    let raw = sock.as_raw_socket() as usize;
    let val = bytes.to_ne_bytes();
    unsafe {
        let _ = setsockopt(SOCKET(raw), SOL_SOCKET, SO_RCVBUF, Some(&val));
    }
}

pub(super) unsafe fn enable_shutdown_privilege() {
    let mut token = HANDLE::default();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .is_err()
    {
        return;
    }
    let mut luid = LUID::default();
    if unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid) }.is_ok() {
        let mut tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        tp.Privileges[0].Luid = luid;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let _ = unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) };
    }
    let _ = unsafe { CloseHandle(token) };
}

pub fn initiate_forced_power_win(kind: PowerKind) -> Result<(), String> {
    unsafe {
        match kind {
            PowerKind::Shutdown | PowerKind::Reboot => {
                enable_shutdown_privilege();
                let flags = SHUTDOWN_FORCE_OTHERS
                    | SHUTDOWN_FORCE_SELF
                    | if kind == PowerKind::Reboot {
                        SHUTDOWN_RESTART
                    } else {
                        SHUTDOWN_POWEROFF
                    };
                let err = InitiateShutdownW(PCWSTR::null(), PCWSTR::null(), 0, flags, SHUTDOWN_REASON(0));
                if err == 0 {
                    Ok(())
                } else {
                    Err(format!("InitiateShutdownW hata kodu: {err}"))
                }
            }
        }
    }
}

/// Job Object around a started process; closing it leaves the processes alone.
pub struct ProcessTreeWin(std::os::windows::io::OwnedHandle);

impl ProcessTreeWin {
    pub fn adopt(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::{AsRawHandle, OwnedHandle};
        // SAFETY: the new job handle is owned by nobody else, and `child` keeps its process handle
        // open for the whole call.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            let tree = Self(OwnedHandle::from_raw_handle(job.0));
            AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())).ok()?;
            Some(tree)
        }
    }

    pub fn terminate(&self) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: `self` owns a live job handle.
        let _ = unsafe { TerminateJobObject(HANDLE(self.0.as_raw_handle()), 1) };
    }
}

pub(super) fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub(super) unsafe fn process_working_set_mb(h: HANDLE) -> f32 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    if unsafe { GetProcessMemoryInfo(h, &mut pmc, pmc.cb) }.is_ok() {
        pmc.WorkingSetSize as f32 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

pub fn query_service_state_code_win(name: &str) -> Option<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let svc = match OpenServiceW(scm, PCWSTR(wide.as_ptr()), SERVICE_QUERY_STATUS) {
            Ok(s) => s,
            Err(_) => {
                let _ = CloseServiceHandle(scm);
                return None;
            }
        };
        let mut status = SERVICE_STATUS::default();
        let res = QueryServiceStatus(svc, &mut status);
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        match res {
            Ok(()) => Some(status.dwCurrentState.0),
            Err(_) => None,
        }
    }
}

pub fn sample_process_metrics_win(helper_pid: Option<u32>) -> (f32, f32, f32) {
    unsafe {
        let cur = GetCurrentProcess();
        let svc_mb = process_working_set_mb(cur);

        let helper_mb = helper_pid
            .filter(|&pid| pid != 0)
            .and_then(|pid| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok())
            .map(|h| {
                let mb = process_working_set_mb(h);
                let _ = CloseHandle(h);
                mb
            })
            .unwrap_or(0.0);

        let mut create_t = FILETIME::default();
        let mut exit_t = FILETIME::default();
        let mut kernel_t = FILETIME::default();
        let mut user_t = FILETIME::default();
        let mut cpu_pct = 0.0f32;
        if GetProcessTimes(cur, &mut create_t, &mut exit_t, &mut kernel_t, &mut user_t).is_ok() {
            let total_100ns = filetime_to_u64(kernel_t).saturating_add(filetime_to_u64(user_t));
            let now = Instant::now();
            if let Ok(mut prev) = PREV_CPU_SAMPLE.lock() {
                if let Some((prev_t, prev_100ns)) = *prev {
                    let wall_s = now.saturating_duration_since(prev_t).as_secs_f64();
                    if wall_s > 0.05 {
                        let cpu_s = total_100ns.saturating_sub(prev_100ns) as f64 / 10_000_000.0;
                        let cpus = std::thread::available_parallelism()
                            .map(|n| n.get() as f64)
                            .unwrap_or(1.0);
                        cpu_pct = ((cpu_s / (wall_s * cpus)) * 100.0).clamp(0.0, 100.0) as f32;
                    }
                }
                *prev = Some((now, total_100ns));
            }
        }
        (svc_mb, helper_mb, cpu_pct)
    }
}

pub fn foreground_app_name_win() -> Option<String> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc_h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }
}
