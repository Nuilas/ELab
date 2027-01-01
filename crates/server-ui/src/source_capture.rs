// SPDX-License-Identifier: GPL-3.0-or-later
//! Teacher-chosen broadcast sources: one monitor or one application window.
//!
//! Windows are captured with **Windows.Graphics.Capture**, which reads the window's own surface.
//! They are never cropped out of the desktop, so whatever lies on top of the shared window
//! (messages, grade lists, ELab itself) cannot leak to the students.

#[cfg(not(windows))]
use elab_server_core::broadcast::FrameCapturer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Monitor,
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    /// GDI device name (`\\.\DISPLAY2`); unlike `HMONITOR` it survives mode changes.
    Monitor { device: String },
    /// `pid` guards against Windows reusing the handle for another program's window.
    Window { hwnd: isize, pid: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetState {
    Present,
    /// The window exists but is hidden (e.g. closed to the tray).
    Hidden,
    Gone,
}

pub struct SourceItem {
    pub target: CaptureTarget,
    pub title: String,
    pub subtitle: String,
    /// Current picture as `(width, height, RGBA)`.
    pub preview: Option<(u32, u32, Vec<u8>)>,
}

#[cfg(windows)]
pub use win::{list_sources, open_capturer, own_menu_guard, target_state};

#[cfg(not(windows))]
pub fn list_sources(_kind: SourceKind) -> Vec<SourceItem> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn open_capturer(_target: &CaptureTarget) -> Result<FrameCapturer, String> {
    Err("yalnız Windows'ta desteklenir".into())
}

#[cfg(not(windows))]
pub fn target_state(_target: &CaptureTarget) -> TargetState {
    TargetState::Gone
}

#[cfg(not(windows))]
pub fn own_menu_guard() -> elab_server_core::broadcast::CaptureHold {
    std::sync::Arc::new(|| false)
}

#[cfg(windows)]
mod win {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use elab_server_core::broadcast::{CaptureHold, CapturedFrame, FrameCapturer, next_frame_stamp};
    use windows::Graphics::Capture::{
        Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
        GraphicsCaptureSession,
    };
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Graphics::SizeInt32;
    use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW, HALFTONE,
        HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW,
        MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode,
        StretchBlt,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::System::WinRT::Direct3D11::{
        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
    };
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
        IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY, PW_RENDERFULLCONTENT, SW_RESTORE,
        ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    use windows::core::{Interface, PCWSTR, PWSTR, w};

    use super::{CaptureTarget, SourceItem, SourceKind, TargetState};
    use crate::capture::{compute_capped_even_dims, downscale_bgra_bilinear};

    const PREVIEW_W: i32 = 480;
    const PREVIEW_H: i32 = 270;
    const MAX_WINDOWS: usize = 60;

    // ---------------------------------------------------------------- monitors

    struct MonitorDesc {
        handle: HMONITOR,
        device: String,
        rect: RECT,
        primary: bool,
    }

    fn wide_to_string(w: &[u16]) -> String {
        let len = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..len])
    }

    fn rect_size(r: &RECT) -> (i32, i32) {
        (r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top))
    }

    fn describe_monitor(handle: HMONITOR) -> Option<MonitorDesc> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `cbSize` announces the EX layout and `info` outlives the call.
        let ok = unsafe { GetMonitorInfoW(handle, (&raw mut info).cast::<MONITORINFO>()) };
        ok.as_bool().then(|| MonitorDesc {
            handle,
            device: wide_to_string(&info.szDevice),
            rect: info.monitorInfo.rcMonitor,
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    }

    /// Primary first, then left to right.
    fn monitors() -> Vec<MonitorDesc> {
        unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
            // SAFETY: `out` is the `Vec` passed below; enumeration is synchronous.
            unsafe { (*(out.0 as *mut Vec<HMONITOR>)).push(h) };
            BOOL(1)
        }
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: the callback only runs during this call, while `handles` is alive.
        let _ = unsafe {
            EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize))
        };
        let mut list: Vec<MonitorDesc> = handles.into_iter().filter_map(describe_monitor).collect();
        list.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
        list
    }

    fn find_monitor(device: &str) -> Option<MonitorDesc> {
        monitors().into_iter().find(|m| m.device == device)
    }

    // ---------------------------------------------------------------- windows

    fn hwnd_of(raw: isize) -> HWND {
        HWND(raw as *mut core::ffi::c_void)
    }

    fn window_pid(hwnd: HWND) -> u32 {
        let mut pid = 0u32;
        // SAFETY: plain query; a dead handle leaves `pid` at 0.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    }

    fn same_window(raw: isize, pid: u32) -> bool {
        let hwnd = hwnd_of(raw);
        // SAFETY: `IsWindow` accepts any value.
        let exists = unsafe { IsWindow(Some(hwnd)).as_bool() };
        exists && window_pid(hwnd) == pid
    }

    /// File name of the owning program without `.exe`.
    fn program_name(pid: u32) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: `buf`/`len` describe one buffer; the handle is closed on every path.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let res = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(process);
            res.ok()?;
        }
        let path = String::from_utf16_lossy(buf.get(..len as usize)?);
        std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// Title of a window the taskbar would list, or `None` for everything else.
    fn shareable_title(hwnd: HWND) -> Option<String> {
        // SAFETY: read-only queries with correctly sized local buffers.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_APPWINDOW.0 == 0 {
                let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
                if owned || ex & WS_EX_TOOLWINDOW.0 != 0 {
                    return None;
                }
            }
            // Suspended store apps and windows on other virtual desktops.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return None;
            }
            let mut class = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
            let class = String::from_utf16_lossy(&class[..n]);
            if class == "Progman" || class == "WorkerW" {
                return None;
            }
            let mut title = [0u16; 256];
            let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
            let title = String::from_utf16_lossy(&title[..n]).trim().to_owned();
            (!title.is_empty()).then_some(title)
        }
    }

    fn windows() -> Vec<(HWND, u32, String)> {
        unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> BOOL {
            // SAFETY: `out` is the `Vec` passed below; enumeration is synchronous.
            unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
            BOOL(1)
        }
        let mut handles: Vec<HWND> = Vec::new();
        // SAFETY: the callback only runs during this call, while `handles` is alive.
        let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut handles as isize)) };
        // ELab's own windows show enrollment/uninstall codes and are never offered.
        let own_pid = std::process::id();
        handles
            .into_iter()
            .filter_map(|h| {
                let pid = window_pid(h);
                if pid == 0 || pid == own_pid {
                    return None;
                }
                shareable_title(h).map(|t| (h, pid, t))
            })
            .take(MAX_WINDOWS)
            .collect()
    }

    /// Whether this process shows a native pop-up menu (class `#32768`), i.e. the tray menu.
    fn own_menu_open() -> bool {
        let own_pid = std::process::id();
        let mut after: Option<HWND> = None;
        // Bounded: menus of other programs may come and go while walking the list.
        for _ in 0..64 {
            // SAFETY: plain queries; a window that vanished meanwhile ends the walk.
            let Ok(h) = (unsafe { FindWindowExW(None, after, w!("#32768"), PCWSTR::null()) }) else {
                return false;
            };
            if window_pid(h) == own_pid && unsafe { IsWindowVisible(h).as_bool() } {
                return true;
            }
            after = Some(h);
        }
        false
    }

    /// Whether Explorer shows its hidden-icons panel, where the ELab icon usually lives. Explorer
    /// keeps the window around and only hides it, so existence alone means nothing.
    fn hidden_icons_open() -> bool {
        // Windows 11, Windows 10.
        [w!("TopLevelWindowForOverflowXamlIsland"), w!("NotifyIconOverflowWindow")]
            .into_iter()
            // SAFETY: plain queries.
            .any(|class| unsafe {
                FindWindowExW(None, None, class, PCWSTR::null())
                    .is_ok_and(|h| IsWindowVisible(h).as_bool())
            })
    }

    /// Reports the tray menu and the hidden-icons panel as on screen until they have faded out.
    pub fn own_menu_guard() -> CaptureHold {
        const FADE_OUT: Duration = Duration::from_millis(400);
        let last_seen: Mutex<Option<Instant>> = Mutex::new(None);
        Arc::new(move || {
            let open = own_menu_open() || hidden_icons_open();
            let Ok(mut seen) = last_seen.lock() else {
                return open;
            };
            if open {
                *seen = Some(Instant::now());
            }
            seen.is_some_and(|t| t.elapsed() < FADE_OUT)
        })
    }

    // ---------------------------------------------------------------- GDI pictures

    /// Top-down BGRA memory bitmap selected into its own DC.
    struct MemBitmap {
        dc: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *const u8,
        len: usize,
    }

    impl MemBitmap {
        fn new(w: i32, h: i32) -> Option<Self> {
            if !(1..=16_384).contains(&w) || !(1..=16_384).contains(&h) {
                return None;
            }
            let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: every handle is checked and released on failure; on success `Drop` owns them.
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    return None;
                }
                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(bitmap) if !bits.is_null() => {
                        let old = SelectObject(dc, bitmap.into());
                        Some(Self { dc, bitmap, old, bits: bits.cast(), len })
                    }
                    _ => {
                        let _ = DeleteDC(dc);
                        None
                    }
                }
            }
        }

        fn pixels(&self) -> &[u8] {
            // SAFETY: the DIB section holds exactly `len` bytes for as long as `self` lives.
            unsafe {
                let _ = GdiFlush();
                std::slice::from_raw_parts(self.bits, self.len)
            }
        }
    }

    impl Drop for MemBitmap {
        fn drop(&mut self) {
            // SAFETY: handles created in `new` and released exactly once.
            unsafe {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    /// Copies a desktop rectangle scaled to `w` x `h`.
    fn grab_desktop(rect: &RECT, w: i32, h: i32) -> Option<MemBitmap> {
        let (rw, rh) = rect_size(rect);
        let mem = MemBitmap::new(w, h)?;
        // SAFETY: the screen DC is released right after the copy.
        let ok = unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            SetStretchBltMode(mem.dc, HALFTONE);
            let _ = SetBrushOrgEx(mem.dc, 0, 0, None);
            let ok = StretchBlt(
                mem.dc, 0, 0, w, h, Some(screen), rect.left, rect.top, rw, rh, SRCCOPY,
            );
            ReleaseDC(None, screen);
            ok.as_bool()
        };
        ok.then_some(mem)
    }

    /// Largest size inside `max_w` x `max_h` with the source's proportions; never enlarges.
    fn fit_inside(w: i32, h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
        let scale = (f64::from(max_w) / f64::from(w.max(1)))
            .min(f64::from(max_h) / f64::from(h.max(1)))
            .min(1.0);
        (
            ((f64::from(w) * scale).round() as i32).clamp(1, max_w),
            ((f64::from(h) * scale).round() as i32).clamp(1, max_h),
        )
    }

    fn to_rgba(bgra: &[u8]) -> Vec<u8> {
        bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect()
    }

    fn monitor_preview(rect: &RECT) -> Option<(u32, u32, Vec<u8>)> {
        let (rw, rh) = rect_size(rect);
        let (w, h) = fit_inside(rw, rh, PREVIEW_W, PREVIEW_H);
        let mem = grab_desktop(rect, w, h)?;
        Some((w as u32, h as u32, to_rgba(mem.pixels())))
    }

    fn window_preview(hwnd: HWND) -> Option<(u32, u32, Vec<u8>)> {
        // SAFETY: read-only queries; `PrintWindow` draws into our own bitmap. Hung windows are
        // skipped because `PrintWindow` waits for the target program.
        unsafe {
            if IsIconic(hwnd).as_bool() || IsHungAppWindow(hwnd).as_bool() {
                return None;
            }
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect).ok()?;
            let (ww, wh) = rect_size(&rect);
            let mem = MemBitmap::new(ww, wh)?;
            if !PrintWindow(hwnd, mem.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
                return None;
            }
            let (w, h) = fit_inside(ww, wh, PREVIEW_W, PREVIEW_H);
            let mut small = Vec::new();
            downscale_bgra_bilinear(
                mem.pixels(),
                ww as usize * 4,
                ww as usize,
                wh as usize,
                w as usize,
                h as usize,
                &mut small,
            );
            Some((w as u32, h as u32, to_rgba(&small)))
        }
    }

    pub fn list_sources(kind: SourceKind) -> Vec<SourceItem> {
        match kind {
            SourceKind::Monitor => {
                let list = monitors();
                // A single screen is shared without asking, so no picture is needed.
                let want_preview = list.len() > 1;
                list.into_iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let (w, h) = rect_size(&m.rect);
                        SourceItem {
                            title: format!("Ekran {}", i + 1),
                            subtitle: format!("{w}×{h}{}", if m.primary { " · Ana ekran" } else { "" }),
                            preview: want_preview.then(|| monitor_preview(&m.rect)).flatten(),
                            target: CaptureTarget::Monitor { device: m.device },
                        }
                    })
                    .collect()
            }
            SourceKind::Window => windows()
                .into_iter()
                .map(|(hwnd, pid, title)| {
                    let program = program_name(pid).unwrap_or_else(|| "Uygulama".into());
                    // SAFETY: plain query.
                    let minimized = unsafe { IsIconic(hwnd).as_bool() };
                    SourceItem {
                        target: CaptureTarget::Window { hwnd: hwnd.0 as isize, pid },
                        title,
                        subtitle: if minimized { format!("{program} · simge durumunda") } else { program },
                        preview: window_preview(hwnd),
                    }
                })
                .collect(),
        }
    }

    pub fn target_state(target: &CaptureTarget) -> TargetState {
        match target {
            // Displays drop out briefly during mode changes: treated like a hidden window.
            CaptureTarget::Monitor { device } => {
                if find_monitor(device).is_some() { TargetState::Present } else { TargetState::Hidden }
            }
            CaptureTarget::Window { hwnd, pid } => {
                if !same_window(*hwnd, *pid) {
                    TargetState::Gone
                // SAFETY: plain query.
                } else if unsafe { IsWindowVisible(hwnd_of(*hwnd)).as_bool() } {
                    TargetState::Present
                } else {
                    TargetState::Hidden
                }
            }
        }
    }

    // ---------------------------------------------------------------- live capture

    /// One Windows.Graphics.Capture session.
    struct Wgc {
        winrt_device: IDirect3DDevice,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
        pool_size: SizeInt32,
        staging: Option<(u32, u32, ID3D11Texture2D)>,
        /// Size of the picture in `staging` until it is drawn.
        unread: Option<(usize, usize)>,
    }

    impl Drop for Wgc {
        fn drop(&mut self) {
            let _ = self.session.Close();
            let _ = self.pool.Close();
        }
    }

    impl Wgc {
        fn open(
            make_item: impl FnOnce(&IGraphicsCaptureItemInterop) -> windows::core::Result<GraphicsCaptureItem>,
        ) -> windows::core::Result<Self> {
            let interop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item = make_item(&interop)?;
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            // SAFETY: out-pointers are valid locals; results are checked before use.
            let winrt_device: IDirect3DDevice = unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
                let dev = device.as_ref().ok_or_else(windows::core::Error::empty)?;
                // The capture service uses the same device from its own threads.
                let _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
                CreateDirect3D11DeviceFromDXGIDevice(&dev.cast::<IDXGIDevice>()?)?.cast()?
            };
            let (Some(device), Some(context)) = (device, context) else {
                return Err(windows::core::Error::empty());
            };
            let pool_size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                pool_size,
            )?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsCursorCaptureEnabled(true);
            session.StartCapture()?;
            Ok(Self { winrt_device, device, context, pool, session, pool_size, staging: None, unread: None })
        }

        /// Newest pending frame; older queued ones are returned to the pool.
        fn newest_frame(&self) -> Option<Direct3D11CaptureFrame> {
            let mut newest: Option<Direct3D11CaptureFrame> = None;
            while let Ok(f) = self.pool.TryGetNextFrame() {
                if let Some(old) = newest.replace(f) {
                    let _ = old.Close();
                }
            }
            newest
        }

        /// Takes the newest frame, if any, out of the queue. The copy stays on the GPU.
        fn pull(&mut self) -> windows::core::Result<()> {
            let Some(frame) = self.newest_frame() else {
                return Ok(());
            };
            let content = frame.ContentSize()?;
            let res = self.copy_frame(&frame, content);
            let _ = frame.Close();
            if content != self.pool_size && content.Width > 0 && content.Height > 0 {
                self.pool.Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    2,
                    content,
                )?;
                self.pool_size = content;
            }
            res
        }

        fn copy_frame(
            &mut self,
            frame: &Direct3D11CaptureFrame,
            content: SizeInt32,
        ) -> windows::core::Result<()> {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            // SAFETY: the texture belongs to `self.device`; out-pointers are valid locals.
            unsafe {
                let tex: ID3D11Texture2D = access.GetInterface()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                let reuse = self
                    .staging
                    .as_ref()
                    .is_some_and(|(w, h, _)| *w == desc.Width && *h == desc.Height);
                if !reuse {
                    let sdesc = D3D11_TEXTURE2D_DESC {
                        MipLevels: 1,
                        ArraySize: 1,
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                        ..desc
                    };
                    let mut st: Option<ID3D11Texture2D> = None;
                    self.device.CreateTexture2D(&sdesc, None, Some(&mut st))?;
                    self.staging = st.map(|t| (desc.Width, desc.Height, t));
                }
                let Some((_, _, staging)) = &self.staging else {
                    return Ok(());
                };
                self.context.CopyResource(staging, &tex);
                // While a window is being resized the texture may be larger than its content.
                let w = content.Width.clamp(0, desc.Width as i32) as usize;
                let h = content.Height.clamp(0, desc.Height as i32) as usize;
                if w > 0 && h > 0 {
                    self.unread = Some((w, h));
                }
                Ok(())
            }
        }

        /// Draws the last pulled frame into `canvas`, unless it is there already.
        fn draw(&mut self, canvas: &mut Canvas) -> windows::core::Result<()> {
            let (Some((w, h)), Some((_, tex_h, staging))) = (self.unread, &self.staging) else {
                return Ok(());
            };
            // SAFETY: the mapped slice covers `RowPitch * Height` bytes of our own texture and is
            // not used after `Unmap`.
            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pitch = mapped.RowPitch as usize;
                if !mapped.pData.is_null() && pitch >= w * 4 {
                    let src =
                        std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * *tex_h as usize);
                    canvas.draw(src, pitch, w, h);
                }
                self.context.Unmap(staging, 0);
            }
            self.unread = None;
            Ok(())
        }
    }

    /// Fixed-size broadcast picture. The stream keeps one resolution while the shared window is
    /// resized: the content is centred on black, reduced if needed and never enlarged.
    struct Canvas {
        w: u16,
        h: u16,
        bgra: Vec<u8>,
        scaled: Vec<u8>,
        /// [`CapturedFrame::stamp`] of `bgra`; 0 until something was drawn.
        stamp: u64,
    }

    impl Canvas {
        fn new(w: u16, h: u16) -> Self {
            Self { w, h, bgra: Vec::new(), scaled: Vec::new(), stamp: 0 }
        }

        fn draw(&mut self, src: &[u8], pitch: usize, sw: usize, sh: usize) {
            let (cw, ch) = (usize::from(self.w), usize::from(self.h));
            self.stamp = next_frame_stamp();
            // `fit_inside` can miss the canvas by a pixel for a whole monitor (even rounding).
            let (dw, dh) = fit_inside(sw as i32, sh as i32, cw as i32, ch as i32);
            let (mut dw, mut dh) = (dw as usize, dh as usize);
            if cw - dw <= 2 && ch - dh <= 2 {
                (dw, dh) = (cw, ch);
            }
            if (dw, dh) == (cw, ch) {
                downscale_bgra_bilinear(src, pitch, sw, sh, cw, ch, &mut self.bgra);
                return;
            }
            downscale_bgra_bilinear(src, pitch, sw, sh, dw, dh, &mut self.scaled);
            self.bgra.clear();
            self.bgra.resize(cw * ch * 4, 0);
            let (ox, oy) = ((cw - dw) / 2, (ch - dh) / 2);
            for (y, row) in self.scaled.chunks_exact(dw * 4).enumerate() {
                let at = ((oy + y) * cw + ox) * 4;
                self.bgra[at..at + row.len()].copy_from_slice(row);
            }
        }

        fn copy_to(&self, out: &mut CapturedFrame) -> bool {
            if self.stamp == 0 {
                return false;
            }
            out.set(self.w, self.h, self.stamp, &self.bgra);
            true
        }
    }

    struct Source {
        target: CaptureTarget,
        /// Display handle the session was opened on (monitors only).
        monitor: Option<HMONITOR>,
        /// `None` for a monitor on systems without Windows.Graphics.Capture: GDI copy.
        wgc: Option<Wgc>,
        canvas: Canvas,
    }

    // SAFETY: used only behind the `Mutex` in `open_capturer`. The WinRT objects are agile, the
    // D3D11 device is multithread-protected and `HMONITOR` is a plain system-wide handle.
    unsafe impl Send for Source {}

    impl Source {
        fn open(target: &CaptureTarget) -> Result<Self, String> {
            let (monitor, rect, wgc) = match target {
                CaptureTarget::Monitor { device } => {
                    let m = find_monitor(device).ok_or("ekran artık bağlı değil")?;
                    // SAFETY: `m.handle` was just enumerated.
                    let wgc = Wgc::open(|i| unsafe { i.CreateForMonitor(m.handle) }).ok();
                    (Some(m.handle), m.rect, wgc)
                }
                CaptureTarget::Window { hwnd, pid } => {
                    if !same_window(*hwnd, *pid) {
                        return Err("pencere kapatılmış".into());
                    }
                    let h = hwnd_of(*hwnd);
                    restore_if_minimized(h);
                    // SAFETY: a stale handle makes these calls fail, nothing more.
                    let display = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
                    let rect = describe_monitor(display).ok_or("ekran bilgisi okunamadı")?.rect;
                    let wgc = Wgc::open(|i| unsafe { i.CreateForWindow(h) }).map_err(|e| {
                        format!("pencere yakalanamadı ({e}); Windows 10 1903 veya üstü gerekir")
                    })?;
                    (None, rect, Some(wgc))
                }
            };
            let (rw, rh) = rect_size(&rect);
            let (w, h) = compute_capped_even_dims(rw, rh).ok_or("ekran boyutu okunamadı")?;
            Ok(Self { target: target.clone(), monitor, wgc, canvas: Canvas::new(w, h) })
        }

        fn capture(&mut self, out: Option<&mut CapturedFrame>) -> bool {
            match &self.target {
                CaptureTarget::Window { hwnd, pid } => {
                    if !same_window(*hwnd, *pid) {
                        return false;
                    }
                    // SAFETY: plain query.
                    if unsafe { IsIconic(hwnd_of(*hwnd)).as_bool() } {
                        // Minimized: students keep seeing the last picture.
                        return self.deliver(out);
                    }
                }
                CaptureTarget::Monitor { .. } => {
                    // Reopen if Windows issued a new handle after a display change.
                    let known = self.monitor.and_then(describe_monitor);
                    let Some(m) = known else {
                        if let Ok(mut fresh) = Self::open(&self.target) {
                            std::mem::swap(&mut fresh.canvas, &mut self.canvas);
                            *self = fresh;
                        }
                        return self.deliver(out);
                    };
                    if self.wgc.is_none() {
                        let (w, h) = rect_size(&m.rect);
                        if out.is_some()
                            && let Some(mem) = grab_desktop(&m.rect, w, h)
                        {
                            self.canvas.draw(mem.pixels(), w as usize * 4, w as usize, h as usize);
                        }
                        return self.deliver(out);
                    }
                }
            }
            if let Some(wgc) = &mut self.wgc {
                let _ = wgc.pull();
            }
            self.deliver(out)
        }

        fn deliver(&mut self, out: Option<&mut CapturedFrame>) -> bool {
            let Some(out) = out else {
                return true;
            };
            if let Some(wgc) = &mut self.wgc {
                let _ = wgc.draw(&mut self.canvas);
            }
            self.canvas.copy_to(out)
        }
    }

    fn restore_if_minimized(hwnd: HWND) {
        // SAFETY: asynchronous show request plus plain queries.
        unsafe {
            if !IsIconic(hwnd).as_bool() {
                return;
            }
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            let deadline = Instant::now() + Duration::from_secs(1);
            while IsIconic(hwnd).as_bool() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// Opens the source and waits for its first picture. Blocks; call off the UI thread.
    pub fn open_capturer(target: &CaptureTarget) -> Result<FrameCapturer, String> {
        let mut source = Source::open(target)?;
        let mut first = CapturedFrame::default();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !source.capture(Some(&mut first)) {
            if Instant::now() >= deadline {
                return Err("kaynaktan görüntü alınamadı".into());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let shared = Mutex::new(source);
        Ok(Arc::new(move |out: Option<&mut CapturedFrame>| {
            shared.lock().is_ok_and(|mut s| s.capture(out))
        }))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn small_window_is_centred_on_black_without_enlarging() {
            let mut c = Canvas::new(64, 64);
            c.draw(&[200u8; 16 * 8 * 4], 16 * 4, 16, 8);
            let px = |x: usize, y: usize| c.bgra[(y * 64 + x) * 4];
            assert_eq!(c.bgra.len(), 64 * 64 * 4);
            assert_eq!((px(0, 0), px(23, 28), px(24, 27)), (0, 0, 0));
            assert_eq!((px(24, 28), px(39, 35)), (200, 200));
            assert_eq!((px(40, 35), px(39, 36)), (0, 0));
        }

        #[test]
        fn empty_canvas_never_reports_a_frame() {
            let mut out = CapturedFrame::default();
            assert!(!Canvas::new(64, 64).copy_to(&mut out));
        }

        #[test]
        fn large_window_shrinks_and_keeps_proportions() {
            assert_eq!(fit_inside(3840, 1080, 1920, 1080), (1920, 540));
            assert_eq!(fit_inside(800, 600, 1920, 1080), (800, 600));
        }
    }
}
