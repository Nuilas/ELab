// SPDX-License-Identifier: GPL-3.0-or-later
//! Separate native viewer / remote-control window for `ELab.exe` (plan.md §0 2026-12-16,
//! §13 "Ekran aktarımı", Tur 8 #60c).
//!
//! Pure coordinate/letterbox mapping lives outside `win_impl` and is covered by unit tests.
//! The Win32 GDI/HWND viewer (`win_impl`) is only opened interactively when the teacher clicks
//! "İzle" or "Kontrol et"; it is never invoked during `cargo test`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};

use elab_proto::remote::RemoteCursor;
use elab_server_core::remote::RemoteView;

use crate::bridge::LiveBridge;

/// Computes the aspect-ratio-preserving destination rectangle `(x, y, w, h)` inside the canvas
/// region `(dst_x, dst_y, dst_w, dst_h)` (no stretching; black letterbox/pillarbox bars).
pub fn letterbox_rect(
    src_w: i32,
    src_h: i32,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
) -> (i32, i32, i32, i32) {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return (dst_x, dst_y, dst_w.max(0), dst_h.max(0));
    }
    let lhs = i64::from(src_w) * i64::from(dst_h);
    let rhs = i64::from(src_h) * i64::from(dst_w);
    if lhs >= rhs {
        let out_h = ((i64::from(dst_w) * i64::from(src_h)) / i64::from(src_w)).max(1) as i32;
        let y = dst_y + (dst_h - out_h) / 2;
        (dst_x, y, dst_w, out_h)
    } else {
        let out_w = ((i64::from(dst_h) * i64::from(src_w)) / i64::from(src_h)).max(1) as i32;
        let x = dst_x + (dst_w - out_w) / 2;
        (x, dst_y, out_w, dst_h)
    }
}

/// Client size for a new viewer window: the remote screen pixel for pixel, or as large as
/// `(max_w, max_h)` allows with the same aspect ratio. A smaller window makes text unreadable.
pub fn initial_client_size(src_w: i32, src_h: i32, max_w: i32, max_h: i32) -> (i32, i32) {
    if src_w <= max_w && src_h <= max_h {
        return (src_w, src_h);
    }
    let (_, _, w, h) = letterbox_rect(src_w, src_h, 0, 0, max_w, max_h);
    (w, h)
}

/// Maps a viewer client-area point `(px, py)` inside the letterboxed image rect `(rx, ry, rw, rh)`
/// to the `0..=65535` absolute coordinate space required by `RemoteInputMsg` / `SendInput`.
/// Returns `None` if the point lies on the toolbar or black letterbox bars.
pub fn map_client_point_to_abs(px: i32, py: i32, rect: (i32, i32, i32, i32)) -> Option<(u16, u16)> {
    let (rx, ry, rw, rh) = rect;
    if rw <= 0 || rh <= 0 {
        return None;
    }
    if px < rx || py < ry || px >= rx + rw || py >= ry + rh {
        return None;
    }
    let x = if rw == 1 {
        0u16
    } else {
        ((i64::from(px - rx) * 65535) / i64::from(rw - 1)).clamp(0, 65535) as u16
    };
    let y = if rh == 1 {
        0u16
    } else {
        ((i64::from(py - ry) * 65535) / i64::from(rh - 1)).clamp(0, 65535) as u16
    };
    Some((x, y))
}

/// Maps a remote student cursor `(cx, cy)` in `src_w × src_h` pixels into viewer client coordinates.
pub fn map_remote_cursor_to_client(
    cursor: RemoteCursor,
    src_w: u16,
    src_h: u16,
    rect: (i32, i32, i32, i32),
) -> Option<(i32, i32)> {
    let (rx, ry, rw, rh) = rect;
    if src_w == 0 || src_h == 0 || rw <= 0 || rh <= 0 {
        return None;
    }
    if cursor.x >= src_w || cursor.y >= src_h {
        return None;
    }
    let x = rx + ((i64::from(cursor.x) * i64::from(rw)) / i64::from(src_w)) as i32;
    let y = ry + ((i64::from(cursor.y) * i64::from(rh)) / i64::from(src_h)) as i32;
    Some((x, y))
}

/// Validates a Win32 virtual-key code from `WM_KEYDOWN`/`WM_KEYUP` (`1..=254`).
pub fn is_valid_vk(wparam: usize) -> Option<u16> {
    let vk = u16::try_from(wparam).ok()?;
    (1..=254).contains(&vk).then_some(vk)
}

/// Extracts the 8-bit hardware scancode plus bit 8 (`0x0100`) for `KF_EXTENDED` (bit 24)
/// from a Win32 key message `lparam` so AltGr and extended navigation keys round-trip properly.
pub fn extract_scancode(lparam: isize) -> u16 {
    (((lparam as usize) >> 16) & 0x1FF) as u16
}

/// Shared per-host viewer state pushed at ~30 Hz by `bridge.rs` and painted by the viewer window.
pub struct ViewerShared {
    pub frame_gen: u64,
    pub width: u16,
    pub height: u16,
    pub bgra: Arc<Vec<u8>>,
    pub cursor: Option<RemoteCursor>,
    pub control: bool,
    pub stalled: bool,
    pub closed_by_server: bool,
    pub bring_to_front: bool,
    pub dirty: bool,
}

impl ViewerShared {
    fn new(control: bool) -> Self {
        Self {
            frame_gen: 0,
            width: 0,
            height: 0,
            bgra: Arc::new(Vec::new()),
            cursor: None,
            control,
            stalled: false,
            closed_by_server: false,
            bring_to_front: false,
            dirty: true,
        }
    }

    /// Redraws only for something visible: while controlling, the teacher's own mouse pointer is on
    /// screen and the student's is not drawn.
    pub fn apply_view(&mut self, view: RemoteView) {
        if let Some(bgra) = view.bgra {
            self.bgra = bgra;
            self.width = view.width;
            self.height = view.height;
        }
        if self.frame_gen != view.frame_gen
            || (self.cursor != view.cursor && !view.control)
            || self.control != view.control
            || self.stalled != view.stalled
        {
            self.dirty = true;
        }
        self.frame_gen = view.frame_gen;
        self.cursor = view.cursor;
        self.control = view.control;
        self.stalled = view.stalled;
    }
}

static VIEWERS: LazyLock<StdMutex<HashMap<String, Arc<StdMutex<ViewerShared>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Returns the known `frame_gen` for an open viewer window, if any.
pub fn known_frame_gen(host_id: &str) -> Option<u64> {
    let entry = VIEWERS.lock().ok()?.get(host_id).cloned()?;
    let g = entry.lock().ok()?.frame_gen;
    Some(g)
}

/// Pushes a fresh `RemoteView` snapshot from `bridge.rs` into the open viewer window.
pub fn push_view(host_id: &str, view: RemoteView) {
    if let Some(entry) = VIEWERS.lock().ok().and_then(|m| m.get(host_id).cloned())
        && let Ok(mut st) = entry.lock()
    {
        st.apply_view(view);
    }
}

/// Marks a viewer window closed because the remote session ended on the server/client side.
/// Immediately removes `host_id` from `VIEWERS` so a subsequent `open_or_update_viewer` cannot
/// race with the dying window's `WM_DESTROY`.
pub fn close_viewer(host_id: &str) {
    if let Some(entry) = VIEWERS.lock().ok().and_then(|mut m| m.remove(host_id))
        && let Ok(mut st) = entry.lock()
    {
        st.closed_by_server = true;
        st.dirty = true;
    }
}

/// Opens a new separate remote viewer/control window for `host_id` (or updates its mode if already open).
pub fn open_or_update_viewer(host_id: String, control: bool, bridge: LiveBridge) {
    let shared = {
        let Ok(mut map) = VIEWERS.lock() else { return };
        if let Some(existing) = map.get(&host_id).cloned() {
            if let Ok(mut st) = existing.lock() {
                st.control = control;
                st.closed_by_server = false;
                st.bring_to_front = true;
                st.dirty = true;
            }
            return;
        }
        let s = Arc::new(StdMutex::new(ViewerShared::new(control)));
        map.insert(host_id.clone(), s.clone());
        s
    };

    #[cfg(windows)]
    {
        win_impl::spawn_viewer_thread(host_id, shared, bridge);
    }
    #[cfg(not(windows))]
    {
        let _ = (shared, bridge);
    }
}

/// Spawns a lightweight background watcher (Windows only) that applies the embedded EXE icon
/// (resource ID 1) via `WM_SETICON` (`ICON_BIG` + `ICON_SMALL`) to Rune's main window so both
/// the title bar and the Windows taskbar show the ELab logo.
pub fn install_main_window_icon_watcher() {
    #[cfg(windows)]
    {
        win_impl::spawn_main_window_icon_watcher();
    }
}

/// Copies a UTF-8 string into the Windows clipboard (`CF_UNICODETEXT`).
pub fn copy_text_to_clipboard(text: &str) {
    #[cfg(windows)]
    win_impl::copy_text_to_clipboard(text);
    #[cfg(not(windows))]
    let _ = text;
}

/// Synchronizes the main window's Win32 DWM title bar and outer border with the active theme.
/// No-op when `colors` has not changed since the last application.
#[cfg(windows)]
pub fn set_main_window_theme(colors: crate::theme::WindowFrameColors) {
    win_impl::set_main_window_theme(colors);
}

#[cfg(windows)]
mod win_impl {
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Arc, LazyLock, Mutex as StdMutex, Once};
    use std::time::{Duration, Instant};

    use elab_proto::messages::RemoteInputMsg;
    use elab_proto::remote::RemoteCursor;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
        D3D11_SDK_VERSION, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
        D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
        D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
        D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDeviceAndSwapChain, ID3D11Device,
        ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
        ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
        ID3D11VideoProcessorOutputView,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_DESC, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_DISCARD, DXGI_SWAP_EFFECT_FLIP_DISCARD,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGISwapChain,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
        CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
        CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER,
        DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint, FF_DONTCARE,
        FillRect, FW_NORMAL, HALFTONE, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect,
        OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, ScreenToClient, SelectObject, SetBkMode,
        SetStretchBltMode, SetTextColor, StretchDIBits, TRANSPARENT, GetMonitorInfoW,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, SetFocus,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyIcon,
        DestroyWindow, DispatchMessageW, DrawIconEx, EnumWindows, GWLP_USERDATA, GetClientRect,
        GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
        GWL_STYLE, GW_OWNER, HICON,
        ICON_BIG, ICON_SMALL, IDC_ARROW, IMAGE_ICON, IsIconic, IsWindowVisible, KillTimer,
        LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MSG, MoveWindow, PostQuitMessage, RegisterClassW,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOW,
        SW_SHOWNA,
        SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
        TranslateMessage, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
        WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETICON, WM_SIZE,
        WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_CHILD,
        WS_CLIPCHILDREN, WS_DISABLED, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_VISIBLE, IsZoomed,
        SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };
    use windows::core::{Interface, PCWSTR};

    use super::{
        VIEWERS, ViewerShared, extract_scancode, is_valid_vk, letterbox_rect,
        map_client_point_to_abs, map_remote_cursor_to_client,
    };
    use crate::bridge::{LiveBridge, UiCommand};

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    const TIMER_REFRESH_ID: usize = 1;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    static REGISTER_CLASS: Once = Once::new();

    struct MainWindowThemeState {
        desired: Option<crate::theme::WindowFrameColors>,
        applied: Option<crate::theme::WindowFrameColors>,
        hwnds: Vec<isize>,
    }

    static MAIN_WINDOW_THEME: LazyLock<StdMutex<MainWindowThemeState>> = LazyLock::new(|| {
        StdMutex::new(MainWindowThemeState {
            desired: None,
            applied: None,
            hwnds: Vec::new(),
        })
    });

    /// Applies the active theme's outer 1 px frame border and dark/light window mode.
    /// The title bar itself is rendered by Rune (`App::titlebar`) so it fades in sync with the UI.
    unsafe fn apply_window_frame_theme(hwnd: HWND, colors: crate::theme::WindowFrameColors) {
        let dark_attr: i32 = i32::from(colors.dark);
        let border: u32 = colors.border;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_attr as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    pub fn set_main_window_theme(colors: crate::theme::WindowFrameColors) {
        let hwnds_to_apply: Vec<isize> = {
            let Ok(mut st) = MAIN_WINDOW_THEME.lock() else {
                return;
            };
            st.desired = Some(colors);
            // Prune destroyed handles so closed dialogs never accumulate or hit recycled HWNDs.
            st.hwnds.retain(|&raw| unsafe {
                windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(
                    raw as *mut core::ffi::c_void,
                )))
                .as_bool()
            });
            if st.applied == Some(colors) || st.hwnds.is_empty() {
                return;
            }
            st.applied = Some(colors);
            st.hwnds.clone()
        };
        unsafe {
            for raw in hwnds_to_apply {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                if IsWindowVisible(hwnd).as_bool() {
                    apply_window_frame_theme(hwnd, colors);
                }
            }
        }
    }

    /// Classic 12×18 arrow bitmap (`#` = black outline, `O` = white fill) stamped directly into
    /// the mapped GPU texture in View-Only mode so D3D11 VSync presentation needs zero GDI overlay.
    const ARROW_ROWS: [&[u8]; 18] = [
        b"#...........",
        b"##..........",
        b"#O#.........",
        b"#OO#........",
        b"#OOO#.......",
        b"#OOOO#......",
        b"#OOOOO#.....",
        b"#OOOOOO#....",
        b"#OOOOOOO#...",
        b"#OOOOOOOO#..",
        b"#OOOOOOOOO#.",
        b"#OOOOOO#####",
        b"#OOO#OO#....",
        b"#OO#.#OO#...",
        b"#O#..#OO#...",
        b"##....#OO#..",
        b"......#OO#..",
        b".......##...",
    ];

    /// Direct3D 11 VideoProcessor + `IDXGISwapChain::Present(1, 0)` hardware VSync canvas.
    struct ViewerD3D11 {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        swap_chain: IDXGISwapChain,
        video_device: ID3D11VideoDevice,
        video_context: ID3D11VideoContext,
        vp_enum: Option<ID3D11VideoProcessorEnumerator>,
        vp: Option<ID3D11VideoProcessor>,
        out_view: Option<ID3D11VideoProcessorOutputView>,
        src_tex: Option<(u32, u32, ID3D11Texture2D)>,
        in_view: Option<ID3D11VideoProcessorInputView>,
        dst_w: u32,
        dst_h: u32,
    }

    impl ViewerD3D11 {
        fn new(hwnd: HWND, dst_w: u32, dst_h: u32) -> Option<Self> {
            let dw = dst_w.max(1);
            let dh = dst_h.max(1);
            unsafe {
                let mut swap_chain: Option<IDXGISwapChain> = None;
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                // Prefer Windows 10/11 Flip-model (`DXGI_SWAP_EFFECT_FLIP_DISCARD`) for true
                // DWM-synchronized tear-free VSync; fall back to `DISCARD` on legacy drivers.
                let mut created = false;
                for swap_effect in [DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_SWAP_EFFECT_DISCARD] {
                    let sc_desc = DXGI_SWAP_CHAIN_DESC {
                        BufferDesc: DXGI_MODE_DESC {
                            Width: dw,
                            Height: dh,
                            RefreshRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            ..Default::default()
                        },
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        OutputWindow: hwnd,
                        Windowed: true.into(),
                        SwapEffect: swap_effect,
                        Flags: 0,
                    };
                    if D3D11CreateDeviceAndSwapChain(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        Default::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&sc_desc),
                        Some(&mut swap_chain),
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .is_ok()
                    {
                        created = true;
                        break;
                    }
                }
                if !created {
                    return None;
                }
                let device = device?;
                let context = context?;
                let swap_chain = swap_chain?;
                let video_device: ID3D11VideoDevice = device.cast().ok()?;
                let video_context: ID3D11VideoContext = context.cast().ok()?;
                Some(Self {
                    device,
                    context,
                    swap_chain,
                    video_device,
                    video_context,
                    vp_enum: None,
                    vp: None,
                    out_view: None,
                    src_tex: None,
                    in_view: None,
                    dst_w: dw,
                    dst_h: dh,
                })
            }
        }

        fn ensure_pipeline(&mut self, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> bool {
            let dw = dst_w.max(1);
            let dh = dst_h.max(1);
            unsafe {
                if dw != self.dst_w || dh != self.dst_h {
                    self.out_view = None;
                    self.vp = None;
                    self.vp_enum = None;
                    if self
                        .swap_chain
                        .ResizeBuffers(2, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM, Default::default())
                        .is_err()
                    {
                        return false;
                    }
                    self.dst_w = dw;
                    self.dst_h = dh;
                }
                if self.src_tex.as_ref().is_none_or(|(w, h, _)| *w != src_w || *h != src_h) {
                    self.in_view = None;
                    self.src_tex = None;
                    self.vp = None;
                    self.vp_enum = None;
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: src_w,
                        Height: src_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DYNAMIC,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut dyn_tex: Option<ID3D11Texture2D> = None;
                    if self.device.CreateTexture2D(&desc, None, Some(&mut dyn_tex)).is_err() {
                        return false;
                    }
                    let Some(dyn_tex) = dyn_tex else { return false };
                    self.src_tex = Some((src_w, src_h, dyn_tex));
                }
                if self.vp.is_none() || self.vp_enum.is_none() || self.out_view.is_none() || self.in_view.is_none() {
                    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                        InputFrameRate: DXGI_RATIONAL { Numerator: 30, Denominator: 1 },
                        InputWidth: src_w,
                        InputHeight: src_h,
                        OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                        OutputWidth: dw,
                        OutputHeight: dh,
                        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                    };
                    let Ok(vp_enum) = self.video_device.CreateVideoProcessorEnumerator(&content) else {
                        return false;
                    };
                    let Ok(vp) = self.video_device.CreateVideoProcessor(&vp_enum, 0) else {
                        return false;
                    };
                    let Ok(back_buf): Result<ID3D11Texture2D, _> = self.swap_chain.GetBuffer(0) else {
                        return false;
                    };
                    let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                        },
                    };
                    let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
                    if self
                        .video_device
                        .CreateVideoProcessorOutputView(&back_buf, &vp_enum, &ov_desc, Some(&mut out_view))
                        .is_err()
                    {
                        return false;
                    }
                    let gpu_desc = D3D11_TEXTURE2D_DESC {
                        Width: src_w,
                        Height: src_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut gpu_tex: Option<ID3D11Texture2D> = None;
                    if self.device.CreateTexture2D(&gpu_desc, None, Some(&mut gpu_tex)).is_err() {
                        return false;
                    }
                    let Some(gpu_tex) = gpu_tex else { return false };
                    let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        FourCC: 0,
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                        },
                    };
                    let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
                    if self
                        .video_device
                        .CreateVideoProcessorInputView(&gpu_tex, &vp_enum, &iv_desc, Some(&mut in_view))
                        .is_err()
                    {
                        return false;
                    }
                    self.vp_enum = Some(vp_enum);
                    self.vp = Some(vp);
                    self.out_view = out_view;
                    self.in_view = in_view;
                }
                true
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn present(
            &mut self,
            src_w: u16,
            src_h: u16,
            bgra: &[u8],
            dst_w: i32,
            dst_h: i32,
            letterbox: (i32, i32, i32, i32),
            view_only_cursor: Option<RemoteCursor>,
        ) -> bool {
            let sw = u32::from(src_w);
            let sh = u32::from(src_h);
            if sw == 0 || sh == 0 || bgra.len() != (sw as usize) * (sh as usize) * 4 {
                return false;
            }
            if !self.ensure_pipeline(sw, sh, dst_w.max(1) as u32, dst_h.max(1) as u32) {
                return false;
            }
            unsafe {
                let Some((_, _, dyn_tex)) = self.src_tex.as_ref() else { return false };
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if self
                    .context
                    .Map(dyn_tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                    .is_err()
                    || mapped.pData.is_null()
                {
                    return false;
                }
                let row_bytes = (sw as usize) * 4;
                let pitch = mapped.RowPitch as usize;
                if pitch < row_bytes {
                    self.context.Unmap(dyn_tex, 0);
                    return false;
                }
                let dst_base = mapped.pData.cast::<u8>();
                for y in 0..(sh as usize) {
                    std::ptr::copy_nonoverlapping(
                        bgra.as_ptr().add(y * row_bytes),
                        dst_base.add(y * pitch),
                        row_bytes,
                    );
                }
                if let Some(cur) = view_only_cursor {
                    let cx = usize::from(cur.x);
                    let cy = usize::from(cur.y);
                    for (ry, row) in ARROW_ROWS.iter().enumerate() {
                        let py = cy + ry;
                        if py >= sh as usize {
                            break;
                        }
                        for (rx, &ch) in row.iter().enumerate() {
                            let px = cx + rx;
                            if px >= sw as usize || ch == b'.' {
                                continue;
                            }
                            let c: [u8; 4] = if ch == b'#' {
                                [0, 0, 0, 255]
                            } else {
                                [255, 255, 255, 255]
                            };
                            std::ptr::copy_nonoverlapping(
                                c.as_ptr(),
                                dst_base.add(py * pitch + px * 4),
                                4,
                            );
                        }
                    }
                }
                self.context.Unmap(dyn_tex, 0);

                let Some(in_view) = self.in_view.as_ref() else { return false };
                let Some(out_view) = self.out_view.as_ref() else { return false };
                let Some(vp) = self.vp.as_ref() else { return false };
                if let Ok(in_res) = in_view.GetResource() {
                    self.context.CopyResource(&in_res, dyn_tex);
                } else {
                    return false;
                }

                let bg_color = D3D11_VIDEO_COLOR {
                    Anonymous: D3D11_VIDEO_COLOR_0 {
                        RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.047, G: 0.055, B: 0.063, A: 1.0 },
                    },
                };
                self.video_context.VideoProcessorSetOutputBackgroundColor(vp, false, &bg_color);
                let src_rc = RECT { left: 0, top: 0, right: sw as i32, bottom: sh as i32 };
                let (lx, ly, lw, lh) = letterbox;
                let dst_rc = RECT { left: lx, top: ly, right: lx + lw, bottom: ly + lh };
                // Driver "enhancements" (noise reduction, edge filters) smear text.
                self.video_context.VideoProcessorSetStreamAutoProcessingMode(vp, 0, false);
                self.video_context.VideoProcessorSetStreamSourceRect(vp, 0, true, Some(&src_rc));
                self.video_context.VideoProcessorSetStreamDestRect(vp, 0, true, Some(&dst_rc));
                self.video_context.VideoProcessorSetOutputTargetRect(
                    vp,
                    true,
                    Some(&RECT { left: 0, top: 0, right: self.dst_w as i32, bottom: self.dst_h as i32 }),
                );

                let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    OutputIndex: 0,
                    InputFrameOrField: 0,
                    PastFrames: 0,
                    FutureFrames: 0,
                    ppPastSurfaces: std::ptr::null_mut(),
                    pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
                    ppFutureSurfaces: std::ptr::null_mut(),
                    ppPastSurfacesRight: std::ptr::null_mut(),
                    pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
                    ppFutureSurfacesRight: std::ptr::null_mut(),
                };
                let blt_ok = self
                    .video_context
                    .VideoProcessorBlt(vp, out_view, 0, std::slice::from_ref(&stream))
                    .is_ok();
                std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
                std::mem::ManuallyDrop::drop(&mut stream.pInputSurfaceRight);
                if !blt_ok {
                    return false;
                }
                self.swap_chain.Present(1, Default::default()).is_ok()
            }
        }
    }

    struct WindowContext {
        host_id: String,
        shared: Arc<StdMutex<ViewerShared>>,
        bridge: LiveBridge,
        canvas_hwnd: HWND,
        canvas_visible: bool,
        d3d: Option<ViewerD3D11>,
        d3d_disabled: bool,
        ui_font: HFONT,
        last_title: String,
        /// The window was fitted to the remote screen; later sizes are the teacher's choice.
        fitted: bool,
        last_move_sent: Instant,
        last_control_label: bool,
        stopped_notified: bool,
        pressed_buttons: HashSet<u8>,
        pressed_keys: HashMap<u16, u16>,
        last_abs: (u16, u16),
        back_dc: HDC,
        back_bmp: HBITMAP,
        back_old: HGDIOBJ,
        back_w: i32,
        back_h: i32,
        canvas_brush: HBRUSH,
        warn_brush: HBRUSH,
        arrow_cursor: HICON,
    }

    fn format_viewer_title(host_id: &str, width: u16, height: u16, control: bool, stalled: bool) -> String {
        let mode = if control { "Uzaktan Kontrol" } else { "Yalnız İzleme" };
        if stalled {
            format!("{host_id} — Görüntü donmuş (>10 sn)")
        } else if width > 0 && height > 0 {
            format!("{host_id} · {width}×{height} · {mode}")
        } else {
            format!("{host_id} · {mode} · Bağlanıyor...")
        }
    }

    fn scale_dpi(val: i32, dpi: u32) -> i32 {
        ((i64::from(val) * i64::from(dpi.max(96)) + 48) / 96) as i32
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Grows the viewer to the remote screen's size inside the monitor's work area. Must be called
    /// without a live `WindowContext` borrow: `WM_SIZE` arrives before `SetWindowPos` returns.
    unsafe fn fit_window_to_remote(hwnd: HWND, src_w: u16, src_h: u16) {
        unsafe {
            if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                return;
            }
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                return;
            }
            let mut frame = RECT::default();
            let dpi = GetDpiForWindow(hwnd).max(96);
            if AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, false, Default::default(), dpi)
                .is_err()
            {
                return;
            }
            let (frame_w, frame_h) = (frame.right - frame.left, frame.bottom - frame.top);
            let work = mi.rcWork;
            let (work_w, work_h) = (work.right - work.left, work.bottom - work.top);
            let (cw, ch) = super::initial_client_size(
                i32::from(src_w),
                i32::from(src_h),
                (work_w - frame_w).max(320),
                (work_h - frame_h).max(240),
            );
            let (w, h) = (cw + frame_w, ch + frame_h);
            let _ = SetWindowPos(
                hwnd,
                None,
                work.left + (work_w - w) / 2,
                work.top + (work_h - h) / 2,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn canvas_rect(hwnd: HWND, src_w: u16, src_h: u16) -> (i32, i32, i32, i32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rc);
        }
        let dst_w = (rc.right - rc.left).max(1);
        let dst_h = (rc.bottom - rc.top).max(1);
        letterbox_rect(i32::from(src_w), i32::from(src_h), 0, 0, dst_w, dst_h)
    }

    fn cursor_xy_from_lparam(lparam: LPARAM) -> (i32, i32) {
        let raw = lparam.0 as u32;
        let x = (raw & 0xFFFF) as i16 as i32;
        let y = ((raw >> 16) & 0xFFFF) as i16 as i32;
        (x, y)
    }

    pub(super) fn copy_text_to_clipboard(text: &str) {
        const CF_UNICODETEXT: u32 = 13;
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * std::mem::size_of::<u16>();
        unsafe {
            if OpenClipboard(None).is_err() {
                return;
            }
            let _ = EmptyClipboard();
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                let ptr = GlobalLock(hmem) as *mut u16;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                    let _ = GlobalUnlock(hmem);
                    let _ = SetClipboardData(
                        CF_UNICODETEXT,
                        Some(windows::Win32::Foundation::HANDLE(hmem.0)),
                    );
                }
            }
            let _ = CloseClipboard();
        }
    }

    fn read_clipboard_text(hwnd: HWND) -> Option<String> {
        const CF_UNICODETEXT: u32 = 13;
        unsafe {
            if OpenClipboard(Some(hwnd)).is_err() {
                return None;
            }
            let result = (|| {
                let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
                let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(handle.0)) as *const u16;
                if ptr.is_null() {
                    return None;
                }
                let mut len = 0usize;
                let max_units = elab_proto::remote::REMOTE_MAX_PASTE_BYTES * 2;
                while len < max_units && *ptr.add(len) != 0 {
                    len += 1;
                }
                let text = if len == max_units && *ptr.add(len) != 0 {
                    None
                } else {
                    String::from_utf16(std::slice::from_raw_parts(ptr, len)).ok()
                };
                let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(handle.0));
                text
            })();
            let _ = CloseClipboard();
            result.filter(|s| !s.is_empty() && s.len() <= elab_proto::remote::REMOTE_MAX_PASTE_BYTES)
        }
    }

    fn send_if_control(ctx: &mut WindowContext, ev: RemoteInputMsg) {
        let control = ctx.shared.lock().map(|s| s.control).unwrap_or(false);
        if control {
            ctx.bridge.send(UiCommand::RemoteInput { host_id: ctx.host_id.clone(), event: ev });
        }
    }

    /// Releases every currently held mouse button on the student PC without touching keyboard state.
    /// Sends key/button-up unconditionally (even if `shared.control` already flipped to `false`)
    /// so transitioning from Control to View-Only never leaves stuck input on the student PC.
    /// Returns `true` if `ReleaseCapture()` should be invoked AFTER dropping `&mut WindowContext`.
    fn release_pressed_buttons(ctx: &mut WindowContext) -> bool {
        let had_buttons = !ctx.pressed_buttons.is_empty();
        let (ax, ay) = ctx.last_abs;
        let buttons: Vec<u8> = ctx.pressed_buttons.drain().collect();
        for button in buttons {
            ctx.bridge.send(UiCommand::RemoteInput {
                host_id: ctx.host_id.clone(),
                event: RemoteInputMsg::MouseButton { button, down: false, x: ax, y: ay },
            });
        }
        had_buttons
    }

    /// Releases every currently held mouse button and keyboard key on the student PC so focus
    /// loss, view-only toggle, or window close never leaves stuck input.
    /// Returns `true` if `ReleaseCapture()` should be invoked AFTER dropping `&mut WindowContext`
    /// (avoiding synchronous re-entrant `&mut WindowContext` aliasing via `WM_CAPTURECHANGED`).
    fn release_all_pressed_inputs(ctx: &mut WindowContext) -> bool {
        let had_buttons = release_pressed_buttons(ctx);
        let keys: Vec<(u16, u16)> = ctx.pressed_keys.drain().collect();
        for (vk, scan) in keys {
            ctx.bridge.send(UiCommand::RemoteInput {
                host_id: ctx.host_id.clone(),
                event: RemoteInputMsg::Key { vk, scan, down: false },
            });
        }
        had_buttons
    }

    fn notify_stop_once(ctx: &mut WindowContext) {
        if !ctx.stopped_notified {
            ctx.stopped_notified = true;
            let closed_by_server = ctx.shared.lock().map(|s| s.closed_by_server).unwrap_or(false);
            if !closed_by_server {
                ctx.bridge.send(UiCommand::RemoteStop { host_id: ctx.host_id.clone() });
            }
        }
    }

    unsafe extern "system" fn viewer_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowContext;
        if ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        match msg {
            WM_SIZE => {
                let ctx = unsafe { &mut *ptr };
                if !ctx.canvas_hwnd.0.is_null() {
                    let mut rc = RECT::default();
                    unsafe {
                        let _ = GetClientRect(hwnd, &mut rc);
                        let cw = (rc.right - rc.left).max(1);
                        let ch = (rc.bottom - rc.top).max(1);
                        let _ = MoveWindow(ctx.canvas_hwnd, 0, 0, cw, ch, false);
                    }
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_REFRESH_ID => {
                let (should_close, dirty, bring_to_front, release_cap, title_update, fit) = {
                    let ctx = unsafe { &mut *ptr };
                    let (should_close, dirty, control, bring_to_front, width, height, stalled) = ctx
                        .shared
                        .lock()
                        .map(|mut s| {
                            let d = s.dirty;
                            let b = s.bring_to_front;
                            s.dirty = false;
                            s.bring_to_front = false;
                            (s.closed_by_server, d, s.control, b, s.width, s.height, s.stalled)
                        })
                        .unwrap_or((true, false, false, false, 0, 0, false));
                    if should_close {
                        (true, false, false, false, None, None)
                    } else {
                        let mut release_cap = false;
                        if control != ctx.last_control_label {
                            if ctx.last_control_label && !control {
                                release_cap = release_all_pressed_inputs(ctx);
                            }
                            ctx.last_control_label = control;
                        }
                        let desired_title = format_viewer_title(&ctx.host_id, width, height, control, stalled);
                        let title_upd = if desired_title != ctx.last_title {
                            ctx.last_title = desired_title.clone();
                            Some(wide(&desired_title))
                        } else {
                            None
                        };
                        let fit = (!ctx.fitted && width > 0 && height > 0).then_some((width, height));
                        ctx.fitted |= fit.is_some();
                        (false, dirty, bring_to_front, release_cap, title_upd, fit)
                    }
                };
                if should_close {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                if let Some((w, h)) = fit {
                    unsafe { fit_window_to_remote(hwnd, w, h) };
                }
                if let Some(wtitle) = title_update {
                    unsafe {
                        let _ = SetWindowTextW(hwnd, PCWSTR(wtitle.as_ptr()));
                    }
                }
                if dirty {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                if release_cap {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                if bring_to_front {
                    unsafe {
                        if IsIconic(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let ctx = unsafe { &mut *ptr };
                if ctx.last_move_sent.elapsed() >= Duration::from_millis(8) {
                    let (sw, sh) = ctx.shared.lock().map(|s| (s.width, s.height)).unwrap_or((0, 0));
                    if sw > 0 && sh > 0 {
                        let (px, py) = cursor_xy_from_lparam(lparam);
                        if let Some((ax, ay)) = map_client_point_to_abs(px, py, canvas_rect(hwnd, sw, sh)) {
                            ctx.last_abs = (ax, ay);
                            ctx.last_move_sent = Instant::now();
                            send_if_control(ctx, RemoteInputMsg::MouseMove { x: ax, y: ay });
                        }
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
            | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let (button, down) = match msg {
                    WM_LBUTTONDOWN => (0u8, true),
                    WM_LBUTTONUP => (0u8, false),
                    WM_RBUTTONDOWN => (1u8, true),
                    WM_RBUTTONUP => (1u8, false),
                    WM_MBUTTONDOWN => (2u8, true),
                    WM_MBUTTONUP => (2u8, false),
                    WM_XBUTTONDOWN | WM_XBUTTONUP => {
                        let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
                        let b = if xbtn == 2 { 4u8 } else { 3u8 };
                        (b, msg == WM_XBUTTONDOWN)
                    }
                    _ => return LRESULT(0),
                };
                let (do_focus, do_capture, do_release) = {
                    let ctx = unsafe { &mut *ptr };
                    let (sw, sh) = ctx.shared.lock().map(|s| (s.width, s.height)).unwrap_or((0, 0));
                    if sw > 0 && sh > 0 {
                        let (px, py) = cursor_xy_from_lparam(lparam);
                        let mapped = map_client_point_to_abs(px, py, canvas_rect(hwnd, sw, sh));
                        if down {
                            if let Some((ax, ay)) = mapped {
                                ctx.last_abs = (ax, ay);
                                let is_ctl = ctx.shared.lock().map(|s| s.control).unwrap_or(false);
                                let was_empty = ctx.pressed_buttons.is_empty();
                                if is_ctl {
                                    ctx.pressed_buttons.insert(button);
                                    send_if_control(ctx, RemoteInputMsg::MouseButton { button, down: true, x: ax, y: ay });
                                }
                                (true, was_empty && is_ctl, false)
                            } else {
                                (false, false, false)
                            }
                        } else {
                            let was_pressed = ctx.pressed_buttons.remove(&button);
                            if was_pressed || mapped.is_some() {
                                let (ax, ay) = mapped.unwrap_or(ctx.last_abs);
                                ctx.last_abs = (ax, ay);
                                let release_cap = ctx.pressed_buttons.is_empty();
                                let msg = RemoteInputMsg::MouseButton { button, down: false, x: ax, y: ay };
                                if was_pressed {
                                    // Always send release for a button we pressed, even if Control
                                    // just transitioned to View-Only before the next 16 ms timer tick.
                                    ctx.bridge.send(UiCommand::RemoteInput { host_id: ctx.host_id.clone(), event: msg });
                                } else {
                                    send_if_control(ctx, msg);
                                }
                                (false, false, release_cap)
                            } else {
                                (false, false, false)
                            }
                        }
                    } else {
                        (false, false, false)
                    }
                };
                unsafe {
                    if do_focus {
                        let _ = SetFocus(Some(hwnd));
                    }
                    if do_capture {
                        let _ = SetCapture(hwnd);
                    }
                    if do_release {
                        let _ = ReleaseCapture();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let ctx = unsafe { &mut *ptr };
                let (sw, sh) = ctx.shared.lock().map(|s| (s.width, s.height)).unwrap_or((0, 0));
                if sw > 0 && sh > 0 {
                    let delta = ((wparam.0 >> 16) as u16 as i16).clamp(-1200, 1200);
                    let (sx, sy) = cursor_xy_from_lparam(lparam);
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
                    let rect = canvas_rect(hwnd, sw, sh);
                    let (ax, ay) = map_client_point_to_abs(pt.x, pt.y, rect).unwrap_or((32767, 32767));
                    send_if_control(ctx, RemoteInputMsg::Wheel { delta, x: ax, y: ay });
                }
                LRESULT(0)
            }
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let handled = {
                    let ctx = unsafe { &mut *ptr };
                    if let Some(vk) = is_valid_vk(wparam.0) {
                        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                        let scan = extract_scancode(lparam.0);
                        if ctx.shared.lock().map(|s| s.control).unwrap_or(false) {
                            // Intercept Ctrl+V on teacher side to paste teacher's text clipboard
                            // straight into the student's active window without clobbering student clipboard.
                            let pasted = if msg == WM_KEYDOWN && vk == 0x56 {
                                let ctrl_down = unsafe { (GetKeyState(0x11) as u16 & 0x8000) != 0 };
                                let alt_down = unsafe { (GetKeyState(0x12) as u16 & 0x8000) != 0 };
                                let shift_down = unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 };
                                if ctrl_down
                                    && !alt_down
                                    && !shift_down
                                    && let Some(text) = read_clipboard_text(hwnd)
                                {
                                    send_if_control(ctx, RemoteInputMsg::Paste { text });
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            if !pasted {
                                if down {
                                    ctx.pressed_keys.insert(vk, scan);
                                } else {
                                    ctx.pressed_keys.remove(&vk);
                                }
                                send_if_control(ctx, RemoteInputMsg::Key { vk, scan, down });
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if handled {
                    LRESULT(0)
                } else {
                    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
                }
            }
            WM_KILLFOCUS => {
                let release_cap = {
                    let ctx = unsafe { &mut *ptr };
                    release_all_pressed_inputs(ctx)
                };
                unsafe {
                    if release_cap {
                        let _ = ReleaseCapture();
                    }
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            WM_CAPTURECHANGED => {
                {
                    let ctx = unsafe { &mut *ptr };
                    // Only release held mouse buttons on capture loss; keep modifier keys (Ctrl/Shift/Alt) intact.
                    let _ = release_pressed_buttons(ctx);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_PAINT => unsafe {
                // BeginPaint may synchronously dispatch WM_ERASEBKGND / WM_NCPAINT before returning;
                // borrow WindowContext only AFTER BeginPaint returns to avoid re-entrant aliasing.
                let mut ps = PAINTSTRUCT::default();
                let screen_dc = BeginPaint(hwnd, &mut ps);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let client_w = (client.right - client.left).max(1);
                let client_h = (client.bottom - client.top).max(1);
                let ctx = &mut *ptr;

                // Cached offscreen double-buffer: recreated only on window resize so steady-state
                // 30 FPS painting does zero GDI bitmap/brush allocations per frame.
                if ctx.back_dc.0.is_null()
                    || ctx.back_bmp.0.is_null()
                    || ctx.back_w != client_w
                    || ctx.back_h != client_h
                {
                    if !ctx.back_dc.0.is_null() && !ctx.back_old.0.is_null() {
                        let _ = SelectObject(ctx.back_dc, ctx.back_old);
                        ctx.back_old = HGDIOBJ::default();
                    }
                    if !ctx.back_bmp.0.is_null() {
                        let _ = DeleteObject(ctx.back_bmp.into());
                        ctx.back_bmp = HBITMAP::default();
                    }
                    if ctx.back_dc.0.is_null() {
                        ctx.back_dc = CreateCompatibleDC(Some(screen_dc));
                    }
                    if !ctx.back_dc.0.is_null() {
                        let bmp = CreateCompatibleBitmap(screen_dc, client_w, client_h);
                        if !bmp.0.is_null() {
                            ctx.back_old = SelectObject(ctx.back_dc, bmp.into());
                            ctx.back_bmp = bmp;
                            ctx.back_w = client_w;
                            ctx.back_h = client_h;
                        }
                    }
                }
                let use_backbuf = !ctx.back_dc.0.is_null() && !ctx.back_bmp.0.is_null();
                let hdc = if use_backbuf { ctx.back_dc } else { screen_dc };

                // Full-window canvas background (no top toolbar strip).
                let canvas_bg_rc = RECT {
                    left: 0,
                    top: 0,
                    right: client_w,
                    bottom: client_h,
                };
                FillRect(hdc, &canvas_bg_rc, ctx.canvas_brush);

                let old_font = if !ctx.ui_font.0.is_null() {
                    Some(SelectObject(hdc, ctx.ui_font.into()))
                } else {
                    None
                };

                let snap = ctx.shared.lock().ok().map(|st| {
                    (
                        st.width,
                        st.height,
                        Arc::clone(&st.bgra),
                        st.cursor,
                        st.control,
                        st.stalled,
                    )
                });
                let mut d3d_presented_frame = false;
                if let Some((width, height, bgra, cursor, control, stalled)) = snap {
                    if width > 0 && height > 0 && bgra.len() == usize::from(width) * usize::from(height) * 4 {
                        let mut presented_d3d = false;
                        if !stalled && !ctx.d3d_disabled && !ctx.canvas_hwnd.0.is_null() {
                            if !ctx.canvas_visible {
                                let _ = MoveWindow(ctx.canvas_hwnd, 0, 0, client_w, client_h, false);
                                let _ = ShowWindow(ctx.canvas_hwnd, SW_SHOWNA);
                                ctx.canvas_visible = true;
                            }
                            if ctx.d3d.is_none() {
                                match ViewerD3D11::new(ctx.canvas_hwnd, client_w as u32, client_h as u32) {
                                    Some(p) => ctx.d3d = Some(p),
                                    None => ctx.d3d_disabled = true,
                                }
                            }
                            if let Some(d3d) = ctx.d3d.as_mut() {
                                let lb = letterbox_rect(
                                    i32::from(width),
                                    i32::from(height),
                                    0,
                                    0,
                                    client_w,
                                    client_h,
                                );
                                let view_cur = if !control { cursor } else { None };
                                if d3d.present(width, height, &bgra, client_w, client_h, lb, view_cur) {
                                    presented_d3d = true;
                                    d3d_presented_frame = true;
                                } else {
                                    ctx.d3d = None;
                                    ctx.d3d_disabled = true;
                                }
                            }
                        }
                        if !presented_d3d {
                            if ctx.canvas_visible && !ctx.canvas_hwnd.0.is_null() {
                                let _ = ShowWindow(ctx.canvas_hwnd, SW_HIDE);
                                ctx.canvas_visible = false;
                            }
                            let rect = letterbox_rect(
                                i32::from(width),
                                i32::from(height),
                                0,
                                0,
                                client_w,
                                client_h,
                            );
                            let (dx, dy, dw, dh) = rect;
                            let bmi = BITMAPINFO {
                                bmiHeader: BITMAPINFOHEADER {
                                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                    biWidth: i32::from(width),
                                    biHeight: -i32::from(height),
                                    biPlanes: 1,
                                    biBitCount: 32,
                                    biCompression: BI_RGB.0,
                                    ..Default::default()
                                },
                                ..Default::default()
                            };
                            let _ = SetStretchBltMode(hdc, HALFTONE);
                            let _ = StretchDIBits(
                                hdc,
                                dx,
                                dy,
                                dw,
                                dh,
                                0,
                                0,
                                i32::from(width),
                                i32::from(height),
                                Some(bgra.as_ptr() as *const std::ffi::c_void),
                                &bmi,
                                DIB_RGB_COLORS,
                                SRCCOPY,
                            );

                            // Draw student arrow cursor ONLY in view-only mode (in control mode the teacher's own cursor is there).
                            if !control
                                && !ctx.arrow_cursor.0.is_null()
                                && let Some(cur) = cursor
                                && let Some((cx, cy)) = map_remote_cursor_to_client(cur, width, height, rect)
                            {
                                let _ = DrawIconEx(hdc, cx, cy, ctx.arrow_cursor, 0, 0, 0, None, DI_NORMAL);
                            }
                        }
                    } else {
                        if ctx.canvas_visible && !ctx.canvas_hwnd.0.is_null() {
                            let _ = ShowWindow(ctx.canvas_hwnd, SW_HIDE);
                            ctx.canvas_visible = false;
                        }
                        let mut empty_rc = canvas_bg_rc;
                        SetBkMode(hdc, TRANSPARENT);
                        SetTextColor(hdc, COLORREF(0x00C8_D0D8));
                        let mut wmsg = wide("Öğrenci ekranı bekleniyor...");
                        let mn = wmsg.len().saturating_sub(1);
                        let _ = DrawTextW(hdc, &mut wmsg[..mn], &mut empty_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }

                    if stalled {
                        let mut banner_rc = RECT {
                            left: 0,
                            top: 0,
                            right: client_w,
                            bottom: 30,
                        };
                        FillRect(hdc, &banner_rc, ctx.warn_brush);
                        SetBkMode(hdc, TRANSPARENT);
                        SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                        let mut wwarn = wide("Görüntü donmuş (>10 sn) — öğrenci UAC veya güvenli masaüstünde olabilir.");
                        let wn = wwarn.len().saturating_sub(1);
                        let _ = DrawTextW(hdc, &mut wwarn[..wn], &mut banner_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }
                }
                if let Some(old) = old_font {
                    let _ = SelectObject(hdc, old);
                }
                if use_backbuf && !d3d_presented_frame {
                    let _ = BitBlt(screen_dc, 0, 0, client_w, client_h, Some(ctx.back_dc), 0, 0, SRCCOPY);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            },
            WM_CLOSE => {
                let release_cap = {
                    let ctx = unsafe { &mut *ptr };
                    let rel = release_all_pressed_inputs(ctx);
                    notify_stop_once(ctx);
                    rel
                };
                unsafe {
                    if release_cap {
                        let _ = ReleaseCapture();
                    }
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let (release_cap, font, back_dc, back_bmp, back_old, brushes) = {
                    let ctx = unsafe { &mut *ptr };
                    let rel = release_all_pressed_inputs(ctx);
                    notify_stop_once(ctx);
                    if let Ok(mut map) = VIEWERS.lock()
                        && map.get(&ctx.host_id).is_some_and(|cur| Arc::ptr_eq(cur, &ctx.shared))
                    {
                        map.remove(&ctx.host_id);
                    }
                    (
                        rel,
                        ctx.ui_font,
                        ctx.back_dc,
                        ctx.back_bmp,
                        ctx.back_old,
                        [ctx.canvas_brush, ctx.warn_brush],
                    )
                };
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_REFRESH_ID);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                    if release_cap {
                        // Called AFTER clearing GWLP_USERDATA and dropping ctx so synchronous
                        // WM_CAPTURECHANGED cannot re-enter with a second &mut WindowContext (UB).
                        let _ = ReleaseCapture();
                    }
                    if !back_dc.0.is_null() && !back_old.0.is_null() {
                        let _ = SelectObject(back_dc, back_old);
                    }
                    if !back_bmp.0.is_null() {
                        let _ = DeleteObject(back_bmp.into());
                    }
                    if !back_dc.0.is_null() {
                        let _ = DeleteDC(back_dc);
                    }
                    for b in brushes {
                        if !b.0.is_null() {
                            let _ = DeleteObject(b.into());
                        }
                    }
                    if !font.0.is_null() {
                        let _ = DeleteObject(font.into());
                    }
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn load_embedded_app_icons(hinst: windows::Win32::Foundation::HINSTANCE) -> (HICON, HICON) {
        unsafe {
            let res_id = PCWSTR(std::ptr::without_provenance::<u16>(1));
            let big_w = GetSystemMetrics(SM_CXICON).max(32);
            let big_h = GetSystemMetrics(SM_CYICON).max(32);
            let sm_w = GetSystemMetrics(SM_CXSMICON).max(16);
            let sm_h = GetSystemMetrics(SM_CYSMICON).max(16);
            let big = LoadImageW(Some(hinst), res_id, IMAGE_ICON, big_w, big_h, LR_DEFAULTCOLOR)
                .map(|h| HICON(h.0))
                .unwrap_or_default();
            let small = LoadImageW(Some(hinst), res_id, IMAGE_ICON, sm_w, sm_h, LR_DEFAULTCOLOR)
                .map(|h| HICON(h.0))
                .unwrap_or_default();
            (big, small)
        }
    }

    pub fn spawn_main_window_icon_watcher() {
        std::thread::spawn(|| unsafe {
            let (big, small) = match GetModuleHandleW(None) {
                Ok(hinst) => load_embedded_app_icons(hinst.into()),
                Err(_) => (HICON::default(), HICON::default()),
            };
            let my_pid = GetCurrentProcessId();
            let mut applied: HashSet<isize> = HashSet::new();
            let mut maximize_hwnd: Option<isize> = None;
            let mut maximize_pending = true;
            let mut maximize_ticks = 0u32;

            struct EnumState<'a> {
                pid: u32,
                big: HICON,
                small: HICON,
                applied: &'a mut HashSet<isize>,
                maximize_hwnd: &'a mut Option<isize>,
                maximize_pending: &'a mut bool,
                maximize_ticks: u32,
            }

            unsafe extern "system" fn enum_cb(
                hwnd: HWND,
                lparam: LPARAM,
            ) -> windows::Win32::Foundation::BOOL {
                unsafe {
                    let st = &mut *(lparam.0 as *mut EnumState<'_>);
                    let mut pid = 0u32;
                    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    if pid == st.pid && IsWindowVisible(hwnd).as_bool() {
                        // Never overwrite remote viewer windows (which keep their own dark frame).
                        let mut cls = [0u16; 64];
                        let cls_len =
                            windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut cls)
                                as usize;
                        if cls_len > 0
                            && String::from_utf16_lossy(&cls[..cls_len]) == "ELabRemoteViewerWindow"
                        {
                            return true.into();
                        }
                        let key = hwnd.0 as isize;
                        if st.applied.insert(key) {
                            let initial_colors = MAIN_WINDOW_THEME.lock().ok().and_then(|mut ts| {
                                if !ts.hwnds.contains(&key) {
                                    ts.hwnds.push(key);
                                }
                                if let Some(colors) = ts.desired {
                                    ts.applied = Some(colors);
                                    Some(colors)
                                } else {
                                    None
                                }
                            });
                            if let Some(colors) = initial_colors {
                                apply_window_frame_theme(hwnd, colors);
                            }
                            if !st.big.0.is_null() {
                                let _ = SendMessageW(
                                    hwnd,
                                    WM_SETICON,
                                    Some(WPARAM(ICON_BIG as usize)),
                                    Some(LPARAM(st.big.0 as isize)),
                                );
                            }
                            if !st.small.0.is_null() {
                                let _ = SendMessageW(
                                    hwnd,
                                    WM_SETICON,
                                    Some(WPARAM(ICON_SMALL as usize)),
                                    Some(LPARAM(st.small.0 as isize)),
                                );
                            }
                        }

                        // Only maximize the real top-level main window (unowned + WS_MAXIMIZEBOX),
                        // never a transient helper/tray/tooltip window that appeared first.
                        let is_main = *st.maximize_hwnd == Some(key)
                            || (st.maximize_hwnd.is_none()
                                && GetWindow(hwnd, GW_OWNER).is_err()
                                && (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_MAXIMIZEBOX.0) != 0);
                        if *st.maximize_pending && is_main {
                            *st.maximize_hwnd = Some(key);
                            if !IsZoomed(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                            } else if st.maximize_ticks >= 10 {
                                // Stayed maximized past the initial ~500 ms startup window; stop
                                // enforcing so user-initiated Restore/Unmaximize is respected.
                                *st.maximize_pending = false;
                            }
                        }
                    }
                    true.into()
                }
            }

            let mut tick = 0u32;
            loop {
                applied.retain(|&raw| {
                    windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(
                        raw as *mut core::ffi::c_void,
                    )))
                    .as_bool()
                });
                let mut state = EnumState {
                    pid: my_pid,
                    big,
                    small,
                    applied: &mut applied,
                    maximize_hwnd: &mut maximize_hwnd,
                    maximize_pending: &mut maximize_pending,
                    maximize_ticks,
                };
                let _ = EnumWindows(Some(enum_cb), LPARAM(&mut state as *mut EnumState<'_> as isize));
                if maximize_hwnd.is_some() && maximize_pending {
                    maximize_ticks = maximize_ticks.saturating_add(1);
                    if maximize_ticks >= 30 {
                        // Stop enforcing after ~1.5 s so the user can always unmaximize later.
                        maximize_pending = false;
                    }
                }
                // Poll every 10 ms until the main window appears, every 50 ms during the initial
                // maximize settle window, then relax to 1 s in case the window is reopened.
                let sleep_ms = if maximize_hwnd.is_none() && tick < 200 {
                    10
                } else if maximize_pending && maximize_hwnd.is_some() {
                    50
                } else {
                    1000
                };
                tick = tick.saturating_add(1);
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
        });
    }

    pub fn spawn_viewer_thread(
        host_id: String,
        shared: Arc<StdMutex<ViewerShared>>,
        bridge: LiveBridge,
    ) {
        std::thread::spawn(move || unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else {
                if let Ok(mut m) = VIEWERS.lock() {
                    m.remove(&host_id);
                }
                return;
            };
            struct IconGuard(HICON, HICON);
            impl Drop for IconGuard {
                fn drop(&mut self) {
                    unsafe {
                        if !self.0.0.is_null() {
                            let _ = DestroyIcon(self.0);
                        }
                        if !self.1.0.is_null() {
                            let _ = DestroyIcon(self.1);
                        }
                    }
                }
            }
            let (big_icon, small_icon) = load_embedded_app_icons(hinst.into());
            let _icon_guard = IconGuard(big_icon, small_icon);
            let cls = wide("ELabRemoteViewerWindow");
            REGISTER_CLASS.call_once(|| {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(viewer_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: PCWSTR(cls.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            });

            let initial_control = shared.lock().map(|s| s.control).unwrap_or(true);
            let title = format_viewer_title(&host_id, 0, 0, initial_control, false);
            let Ok(hwnd) = CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(wide(&title).as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE,
                120,
                80,
                1040,
                640,
                None,
                None,
                Some(hinst.into()),
                None,
            ) else {
                if let Ok(mut m) = VIEWERS.lock() {
                    m.remove(&host_id);
                }
                return;
            };

            // Apply both big (taskbar/Alt+Tab) and small (title bar) embedded icons explicitly.
            if !big_icon.0.is_null() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big_icon.0 as isize)),
                );
            }
            if !small_icon.0.is_null() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small_icon.0 as isize)),
                );
            }

            // Enable Windows 10/11 dark title bar to match ELab's dark UI.
            let dark_mode: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_mode as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );

            let dpi = GetDpiForWindow(hwnd).max(96);
            let font_face = wide("Segoe UI");
            let ui_font = CreateFontW(
                -scale_dpi(13, dpi),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                PCWSTR(font_face.as_ptr()),
            );

            let mut init_rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut init_rc);
            let init_cw = (init_rc.right - init_rc.left).max(1);
            let init_ch = (init_rc.bottom - init_rc.top).max(1);
            // Disabled child HWND fills the entire client area and hosts the D3D11 VSync SwapChain
            // while forwarding all mouse/keyboard input transparently to the parent viewer HWND.
            let canvas_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("STATIC").as_ptr()),
                PCWSTR(wide("").as_ptr()),
                WS_CHILD | WS_DISABLED,
                0,
                0,
                init_cw,
                init_ch,
                Some(hwnd),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();

            let ctx = Box::new(WindowContext {
                host_id,
                shared,
                bridge,
                canvas_hwnd,
                canvas_visible: false,
                d3d: None,
                d3d_disabled: false,
                ui_font,
                last_title: title,
                fitted: false,
                last_move_sent: Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .unwrap_or_else(Instant::now),
                last_control_label: initial_control,
                stopped_notified: false,
                pressed_buttons: HashSet::new(),
                pressed_keys: HashMap::new(),
                last_abs: (32767, 32767),
                back_dc: HDC::default(),
                back_bmp: HBITMAP::default(),
                back_old: HGDIOBJ::default(),
                back_w: 0,
                back_h: 0,
                canvas_brush: CreateSolidBrush(COLORREF(0x0010_0E0C)),
                warn_brush: CreateSolidBrush(COLORREF(0x0020_48C0)),
                arrow_cursor: LoadCursorW(None, IDC_ARROW)
                    .map(|c| HICON(c.0))
                    .unwrap_or_default(),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
            let _ = SetTimer(Some(hwnd), TIMER_REFRESH_ID, 16, None);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn student_pointer_redraws_only_a_view_without_control() {
        for (control, redraws) in [(false, true), (true, false)] {
            let mut v = ViewerShared::new(control);
            v.dirty = false;
            let cursor = Some(RemoteCursor { x: 3, y: 4 });
            v.apply_view(RemoteView { frame_gen: 0, width: 0, height: 0, bgra: None, cursor, control, stalled: false });
            assert_eq!(v.dirty, redraws);
            assert_eq!(v.cursor, cursor);
        }
    }

    #[test]
    fn viewer_opens_pixel_for_pixel_when_it_fits() {
        assert_eq!(initial_client_size(1920, 1080, 2544, 1353), (1920, 1080));
        assert_eq!(initial_client_size(1920, 1080, 1904, 1001), (1779, 1001));
        assert_eq!(initial_client_size(3840, 2160, 1904, 1200), (1904, 1071));
    }

    #[test]
    fn letterbox_and_abs_coordinate_mapping_reject_black_bars() {
        // 16:9 image inside full 800x600 canvas -> y=75, h=450
        let rect = letterbox_rect(1920, 1080, 0, 0, 800, 600);
        assert_eq!(rect, (0, 75, 800, 450));

        // Top and bottom black letterbox bars must be rejected
        assert_eq!(map_client_point_to_abs(100, 10, rect), None);
        assert_eq!(map_client_point_to_abs(100, 74, rect), None);
        assert_eq!(map_client_point_to_abs(100, 75 + 450, rect), None);

        // Top-left and bottom-right corners map cleanly to 0 and 65535
        assert_eq!(map_client_point_to_abs(0, 75, rect), Some((0, 0)));
        assert_eq!(map_client_point_to_abs(799, 75 + 449, rect), Some((65535, 65535)));

        // Remote cursor maps cleanly into viewer client coordinates
        let cur = map_remote_cursor_to_client(RemoteCursor { x: 960, y: 540 }, 1920, 1080, rect).unwrap();
        assert_eq!(cur, (400, 75 + 225));
        assert!(map_remote_cursor_to_client(RemoteCursor { x: 1920, y: 0 }, 1920, 1080, rect).is_none());
    }

    #[test]
    fn vk_and_scancode_helpers_enforce_bounds() {
        assert_eq!(is_valid_vk(0), None);
        assert_eq!(is_valid_vk(255), None);
        assert_eq!(is_valid_vk(0x41), Some(0x41));
        assert_eq!(extract_scancode(0x001E_0001), 0x1E);
    }
}
