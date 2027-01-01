// SPDX-License-Identifier: GPL-3.0-or-later
//! Win32 GDI primary monitor capture for teacher screen broadcast (Phase 1b).
//! Isolated in its own module so `main.rs`, `model.rs`, `bridge.rs` and `server-core` remain `#![forbid(unsafe_code)]`.

use elab_server_core::broadcast::CapturedFrame;

/// Captures the primary display as a top-down 32-bit BGRA frame (even dimensions, capped to 1920x1080)
/// directly into `out` so steady-state frames allocate zero heap memory.
/// Uses **DXGI Desktop Duplication** (`IDXGIOutputDuplication`, GPU VSync-coherent, zero tearing)
/// first, falling back seamlessly to cached Win32 GDI `BitBlt` if DXGI is unavailable or temporarily
/// loses access (e.g. UAC / lock screen / RDP). `None` only keeps DXGI's picture up to date.
#[cfg(windows)]
pub fn capture_primary_screen_bgra(out: Option<&mut CapturedFrame>) -> bool {
    match out {
        Some(out) => dxgi_capture_primary(Some(&mut *out)) || gdi_capture_primary_screen_bgra(out),
        None => dxgi_capture_primary(None),
    }
}

#[cfg(windows)]
pub(crate) fn compute_capped_even_dims(raw_w: i32, raw_h: i32) -> Option<(u16, u16)> {
    if raw_w <= 0 || raw_h <= 0 {
        return None;
    }
    const MAX_BROADCAST_W: f64 = 1920.0;
    const MAX_BROADCAST_H: f64 = 1080.0;
    let (w, h) = if (raw_w as f64) <= MAX_BROADCAST_W && (raw_h as f64) <= MAX_BROADCAST_H {
        (raw_w, raw_h)
    } else {
        let scale = (MAX_BROADCAST_W / raw_w as f64).min(MAX_BROADCAST_H / raw_h as f64);
        (
            ((raw_w as f64 * scale).round() as i32).clamp(320, 1920),
            ((raw_h as f64 * scale).round() as i32).clamp(240, 1080),
        )
    };
    let w_even = ((w as u16) & !1).max(64);
    let h_even = ((h as u16) & !1).max(64);
    Some((w_even, h_even))
}

/// Fast bilinear downscale from top-down BGRA `(src_w x src_h, src_pitch)` into `(dst_w x dst_h)` BGRA.
///
/// Blends two source rows first and then two columns, both with vector instructions. Blending all
/// four neighbours per pixel and channel took over four times as many instructions.
#[cfg(windows)]
pub(crate) fn downscale_bgra_bilinear(
    src: &[u8],
    src_pitch: usize,
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut Vec<u8>,
) {
    dst.resize(dst_w * dst_h * 4, 0);
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return;
    }
    let row = |y: usize| &src[y * src_pitch..][..src_w * 4];
    if src_w == dst_w && src_h == dst_h {
        for (y, out) in dst.chunks_exact_mut(dst_w * 4).enumerate() {
            out.copy_from_slice(row(y));
        }
        return;
    }
    // Source position of a destination pixel: index and weight (0..=256) of the next one.
    let place = |at: usize, from: usize, to: usize| {
        let fixed = at as u64 * (((from as u64) << 16) / to as u64);
        ((fixed >> 16) as usize, (((fixed & 0xFFFF) + 128) >> 8) as u16)
    };
    let columns: Vec<(usize, u16)> = (0..dst_w)
        .map(|x| {
            let (i, weight) = place(x, src_w, dst_w);
            (i * 4, weight)
        })
        .collect();
    // The last pixel is doubled so that every column has a right neighbour.
    let mut line = vec![0u8; (src_w + 1) * 4];
    for (y, out) in dst.chunks_exact_mut(dst_w * 4).enumerate() {
        let (y0, below) = place(y, src_h, dst_h);
        blend_rows(row(y0), row((y0 + 1).min(src_h - 1)), below, &mut line);
        line.copy_within((src_w - 1) * 4..src_w * 4, src_w * 4);
        blend_columns(&line, &columns, out.as_chunks_mut::<4>().0);
    }
}

// Not inlined: inside the caller the compiler runs out of registers and gives up vectorizing.
#[cfg(windows)]
#[inline(never)]
fn blend_rows(top: &[u8], bottom: &[u8], below: u16, line: &mut [u8]) {
    let above = 256 - below;
    for (l, (&a, &b)) in line.iter_mut().zip(top.iter().zip(bottom)) {
        *l = ((u16::from(a) * above + u16::from(b) * below + 128) >> 8) as u8;
    }
}

/// `columns`: byte offset of the left pixel and weight of the right one.
#[cfg(windows)]
#[inline(never)]
fn blend_columns(line: &[u8], columns: &[(usize, u16)], out: &mut [[u8; 4]]) {
    for (px, &(at, right)) in out.iter_mut().zip(columns) {
        let Some(pair) = line.get(at..).and_then(|l| l.first_chunk::<8>()) else {
            return;
        };
        let left = 256 - right;
        for c in 0..4 {
            px[c] = ((u16::from(pair[c]) * left + u16::from(pair[c + 4]) * right + 128) >> 8) as u8;
        }
    }
}

/// `None` only fetches the newest picture into GPU memory, for when nobody looks at it.
#[cfg(windows)]
fn dxgi_capture_primary(out: Option<&mut CapturedFrame>) -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use elab_server_core::broadcast::next_frame_stamp;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1,
        IDXGIOutputDuplication, IDXGIResource,
    };
    use windows::core::Interface;

    /// Creating the device takes tens of milliseconds: not on every frame where it is impossible.
    const RETRY_AFTER: Duration = Duration::from_secs(1);

    struct DxgiState {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        staging: Option<(u32, u32, ID3D11Texture2D)>,
        /// `staging` holds a newer picture than `last`.
        unread: bool,
        last: CapturedFrame,
    }

    // SAFETY: Serialized by the static `Mutex`; D3D11/DXGI interfaces are thread-safe when externally synchronized.
    unsafe impl Send for DxgiState {}

    impl DxgiState {
        fn init() -> Option<Self> {
            // SAFETY: out-pointers are valid locals; results are checked before use.
            unsafe {
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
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
                )
                .ok()?;
                let device = device?;
                let context = context?;
                let dxgi_dev: IDXGIDevice = device.cast().ok()?;
                let adapter = dxgi_dev.GetAdapter().ok()?;
                let output = adapter.EnumOutputs(0).ok()?;
                let output1: IDXGIOutput1 = output.cast().ok()?;
                let dupl = output1.DuplicateOutput(&device).ok()?;
                Some(Self {
                    device,
                    context,
                    dupl,
                    staging: None,
                    unread: false,
                    last: CapturedFrame::default(),
                })
            }
        }

        fn has_picture(&self) -> bool {
            self.unread || !self.last.bgra.is_empty()
        }

        /// Copies the acquired desktop picture on the GPU.
        fn copy_to_staging(&mut self, resource: Option<IDXGIResource>) -> Option<()> {
            let tex: ID3D11Texture2D = resource?.cast().ok()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: both textures belong to `self.device`; out-pointers are valid locals.
            unsafe {
                tex.GetDesc(&mut desc);
                // On HDR / 10-bit desktops (`R16G16B16A16_FLOAT` / `R10G10B10A2_UNORM`),
                // `CopyResource` into a BGRA8 staging texture is a silent no-op (all black).
                // Reject non-BGRA8 frames so the caller cleanly falls back to GDI capture.
                if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                    return None;
                }
                let need_staging = self
                    .staging
                    .as_ref()
                    .is_none_or(|(sw, sh, _)| *sw != desc.Width || *sh != desc.Height);
                if need_staging {
                    let sdesc = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut s_tex: Option<ID3D11Texture2D> = None;
                    self.device.CreateTexture2D(&sdesc, None, Some(&mut s_tex)).ok()?;
                    self.staging = Some((desc.Width, desc.Height, s_tex?));
                }
                let (_, _, s_tex) = self.staging.as_ref()?;
                self.context.CopyResource(s_tex, &tex);
            }
            self.unread = true;
            Some(())
        }

        /// Brings `staging` into `last`, scaled to the broadcast size.
        fn read_staging(&mut self) -> Option<()> {
            let (w, h, tex) = self.staging.as_ref()?;
            let (dst_w, dst_h) = compute_capped_even_dims(*w as i32, *h as i32)?;
            let (w, h) = (*w as usize, *h as usize);
            // SAFETY: the mapped slice covers `RowPitch * Height` bytes of our own texture and is
            // not used after `Unmap`.
            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context.Map(tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
                let pitch = mapped.RowPitch as usize;
                let readable = !mapped.pData.is_null() && pitch >= w * 4;
                if readable {
                    let src = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * h);
                    let (dw, dh) = (usize::from(dst_w), usize::from(dst_h));
                    downscale_bgra_bilinear(src, pitch, w, h, dw, dh, &mut self.last.bgra);
                }
                self.context.Unmap(tex, 0);
                readable.then_some(())?;
            }
            (self.last.width, self.last.height, self.last.stamp) = (dst_w, dst_h, next_frame_stamp());
            self.unread = false;
            Some(())
        }
    }

    struct Cache {
        state: Option<DxgiState>,
        retry_at: Option<Instant>,
    }

    static CACHE: Mutex<Cache> = Mutex::new(Cache { state: None, retry_at: None });
    let Ok(mut guard) = CACHE.lock() else {
        return false;
    };
    let cache = &mut *guard;
    if cache.state.is_none() {
        if cache.retry_at.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        cache.state = DxgiState::init();
        cache.retry_at = cache.state.is_none().then(|| Instant::now() + RETRY_AFTER);
    }
    let Some(st) = cache.state.as_mut() else {
        return false;
    };

    let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
    let mut resource: Option<IDXGIResource> = None;
    // SAFETY: out-pointers are valid locals; every acquired frame is released before the next one.
    let current = match unsafe { st.dupl.AcquireNextFrame(0, &mut frame_info, &mut resource) } {
        Ok(()) => {
            // No present time: only the mouse pointer moved, the picture is the one we have.
            let pointer_only = frame_info.LastPresentTime == 0 && st.has_picture();
            let copied = pointer_only || st.copy_to_staging(resource).is_some();
            // SAFETY: see above.
            let _ = unsafe { st.dupl.ReleaseFrame() };
            copied
        }
        // Desktop has not changed since the last VSync-coherent frame: that one is current.
        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => true,
        Err(_) => {
            cache.state = None;
            return false;
        }
    };
    if !current {
        // What we have is outdated from now on.
        st.unread = false;
        st.last = CapturedFrame::default();
        return false;
    }
    let Some(out) = out else {
        return true;
    };
    if st.unread && st.read_staging().is_none() {
        return false;
    }
    if st.last.bgra.is_empty() {
        return false;
    }
    let (raw_w, raw_h) = st
        .staging
        .as_ref()
        .map(|(w, h, _)| (*w as i32, *h as i32))
        .unwrap_or((i32::from(st.last.width), i32::from(st.last.height)));
    let cur = current_cursor_snapshot();
    let cur_stamp = cursor_frame_stamp(st.last.stamp, cur.sig);
    let prev_stamp = out.stamp;
    out.set(st.last.width, st.last.height, cur_stamp, &st.last.bgra);
    if out.stamp != prev_stamp {
        draw_cursor_on_frame(out, raw_w, raw_h, cur.info);
    }
    true
}

#[cfg(windows)]
struct CursorSnapshot {
    info: Option<(windows::Win32::UI::WindowsAndMessaging::HICON, i32, i32)>,
    sig: u64,
}

#[cfg(windows)]
fn current_cursor_snapshot() -> CursorSnapshot {
    use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo, HICON};
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `cbSize` is set; `ci` is a valid local out-parameter.
    if unsafe { GetCursorInfo(&mut ci) }.is_ok()
        && (ci.flags.0 & CURSOR_SHOWING.0) != 0
        && !ci.hCursor.0.is_null()
    {
        let x = ci.ptScreenPos.x;
        let y = ci.ptScreenPos.y;
        let h = ci.hCursor.0 as usize as u64;
        // Pack position + cursor handle into a stable signature so pointer moves break the frame stamp.
        let sig = ((x as u32 as u64) << 32) ^ (y as u32 as u64) ^ h.rotate_left(17) ^ 1;
        CursorSnapshot {
            info: Some((HICON(ci.hCursor.0), x, y)),
            sig,
        }
    } else {
        CursorSnapshot { info: None, sig: 0 }
    }
}

#[cfg(windows)]
fn cursor_frame_stamp(base_stamp: u64, cursor_sig: u64) -> u64 {
    use std::sync::Mutex;
    static LAST: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));
    let Ok(mut g) = LAST.lock() else {
        return elab_server_core::broadcast::next_frame_stamp();
    };
    if g.0 == base_stamp && g.1 == cursor_sig && g.2 != 0 {
        return g.2;
    }
    let s = elab_server_core::broadcast::next_frame_stamp();
    *g = (base_stamp, cursor_sig, s);
    s
}

/// Size of a cursor in the broadcast picture: shrunk like the screen, but never below 32 pixels
/// (or its own size, if that is smaller) so that it stays easy to see.
#[cfg(windows)]
fn cursor_size_in_frame(native: i32, dst: i32, raw: i32) -> i32 {
    let scaled = i64::from(native) * i64::from(dst) / i64::from(raw);
    (scaled as i32).max(native.min(32))
}

/// Draws the cursor on black and on white, which shows what it does to any background. Old cursors
/// (text beam, cross, many hands) have no alpha channel, they only mask and invert the screen.
#[cfg(windows)]
fn draw_cursor_on_frame(
    out: &mut CapturedFrame,
    raw_w: i32,
    raw_h: i32,
    cursor: Option<(windows::Win32::UI::WindowsAndMessaging::HICON, i32, i32)>,
) {
    use std::ffi::c_void;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetObjectW, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, GetIconInfo, ICONINFO};

    let Some((hicon, screen_x, screen_y)) = cursor else { return };
    if raw_w <= 0 || raw_h <= 0 || out.width == 0 || out.height == 0 {
        return;
    }
    let (dst_w, dst_h) = (i32::from(out.width), i32::from(out.height));
    if out.bgra.len() != (dst_w as usize) * (dst_h as usize) * 4 {
        return;
    }

    // SAFETY: the `ICONINFO` bitmaps are ours and deleted before returning; `BITMAP` is a valid local
    // of the given size. The DIB section is our own memory, `cw * 2 * ch` pixels of four bytes, and
    // is not used after it is deleted.
    unsafe {
        let mut ii = ICONINFO::default();
        if GetIconInfo(hicon, &mut ii).is_err() {
            return;
        }
        let has_color = !ii.hbmColor.0.is_null();
        let mut shape = BITMAP::default();
        let known = GetObjectW(
            if has_color { ii.hbmColor.into() } else { ii.hbmMask.into() },
            std::mem::size_of::<BITMAP>() as i32,
            Some((&raw mut shape).cast()),
        ) != 0;
        if has_color {
            let _ = DeleteObject(ii.hbmColor.into());
        }
        if !ii.hbmMask.0.is_null() {
            let _ = DeleteObject(ii.hbmMask.into());
        }
        // Without a colour bitmap the mask holds two pictures, one above the other.
        let (native_w, native_h) =
            (shape.bmWidth, if has_color { shape.bmHeight } else { shape.bmHeight / 2 });
        if !known || !(1..=512).contains(&native_w) || !(1..=512).contains(&native_h) {
            return;
        }
        let cw = cursor_size_in_frame(native_w, dst_w, raw_w);
        let ch = cursor_size_in_frame(native_h, dst_h, raw_h);
        let place = |at: i32, dst: i32, raw: i32, hot: u32, size: i32, native: i32| {
            let hot = i64::from(hot) * i64::from(size) / i64::from(native);
            (i64::from(at) * i64::from(dst) / i64::from(raw) - hot) as i32
        };
        let cx = place(screen_x, dst_w, raw_w, ii.xHotspot, cw, native_w);
        let cy = place(screen_y, dst_h, raw_h, ii.yHotspot, ch, native_h);
        if cx + cw <= 0 || cy + ch <= 0 || cx >= dst_w || cy >= dst_h {
            return;
        }

        let hdc = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return;
        }
        // Left half black, right half white.
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw * 2,
                biHeight: -ch,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbm.into());
            let _ = DeleteDC(hdc);
            return;
        }
        let old = SelectObject(hdc, hbm.into());
        let half = cw as usize * 4;
        let bytes = half * 2 * ch as usize;
        for row in 0..ch as usize {
            let row = bits.cast::<u8>().add(row * half * 2);
            std::ptr::write_bytes(row, 0, half);
            std::ptr::write_bytes(row.add(half), 255, half);
        }
        let drawn = DrawIconEx(hdc, 0, 0, hicon, cw, ch, 0, None, DI_NORMAL).is_ok()
            && DrawIconEx(hdc, cw, 0, hicon, cw, ch, 0, None, DI_NORMAL).is_ok();
        let _ = GdiFlush();
        if drawn {
            let src = std::slice::from_raw_parts(bits.cast::<u8>(), bytes);
            for (y, row) in (cy..).zip(src.chunks_exact(half * 2)) {
                if !(0..dst_h).contains(&y) {
                    continue;
                }
                let (black, white) = row.split_at(half);
                let pixels = black.as_chunks::<4>().0.iter().zip(white.as_chunks::<4>().0);
                for (x, (black, white)) in (cx..).zip(pixels) {
                    if (0..dst_w).contains(&x) {
                        let at = ((y * dst_w + x) * 4) as usize;
                        put_cursor_pixel(&mut out.bgra[at..at + 3], black, white);
                    }
                }
            }
        }
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc);
    }
}

/// `black` and `white`: the cursor's pixel drawn on a black and on a white background.
#[cfg(windows)]
fn put_cursor_pixel(px: &mut [u8], black: &[u8; 4], white: &[u8; 4]) {
    // Inverting hides the cursor on medium grey: use the colour that stands out instead.
    let inverts = (0..3).all(|c| white[c] < black[c]);
    let bright = px.iter().map(|c| u32::from(*c)).sum::<u32>() >= 3 * 128;
    for c in 0..3 {
        px[c] = if inverts {
            if bright { 0 } else { 255 }
        } else {
            let (b, w, under) = (i32::from(black[c]), i32::from(white[c]), i32::from(px[c]));
            (b + under * (w - b) / 255).clamp(0, 255) as u8
        };
    }
}

#[cfg(windows)]
fn gdi_capture_primary_screen_bgra(out: &mut CapturedFrame) -> bool {
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HALFTONE, HBITMAP, HDC, HGDIOBJ,
        ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    struct CachedGdiSurface {
        w: i32,
        h: i32,
        hdc_mem: HDC,
        hbm: HBITMAP,
        old: HGDIOBJ,
        bits: *const u8,
        byte_len: usize,
    }

    // SAFETY: GDI memory DCs and DIBSections are process-wide handles; access is serialized
    // by the static `Mutex`.
    unsafe impl Send for CachedGdiSurface {}

    impl Drop for CachedGdiSurface {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.hdc_mem, self.old);
                let _ = DeleteObject(self.hbm.into());
                let _ = DeleteDC(self.hdc_mem);
            }
        }
    }

    static CACHE: OnceLock<Mutex<Option<CachedGdiSurface>>> = OnceLock::new();

    unsafe {
        let raw_w = GetSystemMetrics(SM_CXSCREEN);
        let raw_h = GetSystemMetrics(SM_CYSCREEN);
        let Some((w_u16, h_u16)) = compute_capped_even_dims(raw_w, raw_h) else {
            return false;
        };
        let (w, h) = (i32::from(w_u16), i32::from(h_u16));
        let Some(byte_len) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else {
            return false;
        };

        let Ok(mut guard) = CACHE.get_or_init(|| Mutex::new(None)).lock() else {
            return false;
        };
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return false;
        }

        let needs_rebuild = guard.as_ref().is_none_or(|s| s.w != w || s.h != h);
        if needs_rebuild {
            *guard = None;
            let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
            if hdc_mem.is_invalid() {
                let _ = ReleaseDC(None, hdc_screen);
                return false;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // negative height -> top-down BGRA rows matching TilePacket
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(None, hdc_screen);
                return false;
            };
            if hbm.is_invalid() || bits.is_null() {
                if !hbm.is_invalid() {
                    let _ = DeleteObject(hbm.into());
                }
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(None, hdc_screen);
                return false;
            }
            let old = SelectObject(hdc_mem, hbm.into());
            if old.is_invalid() {
                let _ = DeleteObject(hbm.into());
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(None, hdc_screen);
                return false;
            }
            *guard = Some(CachedGdiSurface {
                w,
                h,
                hdc_mem,
                hbm,
                old,
                bits: bits.cast::<u8>(),
                byte_len,
            });
        }

        let Some(surface) = guard.as_ref() else {
            return false;
        };
        let ok = if w == raw_w && h == raw_h {
            BitBlt(surface.hdc_mem, 0, 0, w, h, Some(hdc_screen), 0, 0, SRCCOPY).is_ok()
        } else {
            let _ = SetStretchBltMode(surface.hdc_mem, HALFTONE);
            let _ = SetBrushOrgEx(surface.hdc_mem, 0, 0, None);
            StretchBlt(
                surface.hdc_mem,
                0,
                0,
                w,
                h,
                Some(hdc_screen),
                0,
                0,
                raw_w,
                raw_h,
                SRCCOPY,
            )
            .as_bool()
        };
        let _ = ReleaseDC(None, hdc_screen);
        if !ok {
            // Invalidate cached surface so display/session changes recover cleanly on next tick.
            *guard = None;
            return false;
        }
        let _ = GdiFlush();
        // GDI does not tell whether anything changed: no stamp.
        out.set(w_u16, h_u16, 0, std::slice::from_raw_parts(surface.bits, surface.byte_len));
        let cur = current_cursor_snapshot();
        draw_cursor_on_frame(out, raw_w, raw_h, cur.info);
        true
    }
}

#[cfg(not(windows))]
pub fn capture_primary_screen_bgra(_out: Option<&mut CapturedFrame>) -> bool {
    false
}

/// Real path of the teacher's desktop, documents or downloads folder (it may be redirected).
#[cfg(windows)]
pub fn known_folder(kind: elab_proto::validate::ProfileShortcut) -> Option<String> {
    use elab_proto::validate::ProfileShortcut;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };

    let id = match kind {
        ProfileShortcut::Desktop => FOLDERID_Desktop,
        ProfileShortcut::Documents => FOLDERID_Documents,
        ProfileShortcut::Downloads => FOLDERID_Downloads,
    };
    // SAFETY: `id` outlives the call; the returned string is copied and then freed exactly once.
    unsafe {
        let path = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text
    }
}

#[cfg(not(windows))]
pub fn known_folder(_kind: elab_proto::validate::ProfileShortcut) -> Option<String> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        HCURSOR, HICON, IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO,
        IDC_SIZEALL, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT, LoadCursorW,
    };

    /// All four neighbours with 16-bit weights, one channel at a time.
    fn reference(src: &[u8], (sw, sh): (usize, usize), (dw, dh): (usize, usize)) -> Vec<u8> {
        let (step_x, step_y) = (((sw as u64) << 16) / dw as u64, ((sh as u64) << 16) / dh as u64);
        let mut out = Vec::new();
        for y in 0..dh as u64 {
            for x in 0..dw as u64 {
                let (fx, fy) = ((x * step_x) & 0xFFFF, (y * step_y) & 0xFFFF);
                let (x0, y0) = (((x * step_x) >> 16) as usize, ((y * step_y) >> 16) as usize);
                let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
                for c in 0..4 {
                    let px = |x: usize, y: usize| u64::from(src[(y * sw + x) * 4 + c]);
                    let top = px(x0, y0) * (65_536 - fx) + px(x1, y0) * fx;
                    let bottom = px(x0, y1) * (65_536 - fx) + px(x1, y1) * fx;
                    out.push(((top * (65_536 - fy) + bottom * fy + (1 << 31)) >> 32) as u8);
                }
            }
        }
        out
    }

    /// A 200x200 picture of one colour with the cursor pointing at its middle.
    fn with_cursor(cursor: HCURSOR, colour: u8, screen: i32) -> CapturedFrame {
        let mut frame = CapturedFrame { width: 200, height: 200, bgra: vec![colour; 200 * 200 * 4], stamp: 0 };
        draw_cursor_on_frame(&mut frame, screen, screen, Some((HICON(cursor.0), screen / 2, screen / 2)));
        frame
    }

    fn changed(frame: &CapturedFrame, colour: u8) -> usize {
        frame.bgra.as_chunks::<4>().0.iter().filter(|px| px[..3] != [colour; 3]).count()
    }

    #[test]
    fn every_windows_cursor_is_visible_on_any_background() {
        let all = [
            ("ok", IDC_ARROW), ("metin", IDC_IBEAM), ("el", IDC_HAND), ("bekle", IDC_WAIT),
            ("artı", IDC_CROSS), ("yasak", IDC_NO), ("taşı", IDC_SIZEALL), ("yatay", IDC_SIZEWE),
            ("dikey", IDC_SIZENS), ("çapraz", IDC_SIZENWSE), ("yardım", IDC_HELP), ("meşgul", IDC_APPSTARTING),
        ];
        let mut hidden = Vec::new();
        for (name, id) in all {
            let cursor = unsafe { LoadCursorW(None, id) }.unwrap();
            for colour in [0, 128, 255] {
                let n = changed(&with_cursor(cursor, colour, 200), colour);
                // Less than half of the picture: no black box around it either.
                if !(20..2_500).contains(&n) {
                    hidden.push((name, colour, n));
                }
            }
        }
        assert!(hidden.is_empty(), "{hidden:?}");
    }

    #[test]
    fn cursor_points_at_the_same_place_on_every_screen_size() {
        let cross = unsafe { LoadCursorW(None, IDC_CROSS) }.unwrap();
        for screen in [200, 267, 400] {
            let frame = with_cursor(cross, 255, screen);
            let at: Vec<i32> = (0..200 * 200).filter(|i| frame.bgra[*i as usize * 4] != 255).collect();
            let middle = |v: &dyn Fn(i32) -> i32| {
                let (lo, hi) = (at.iter().map(|i| v(*i)).min().unwrap(), at.iter().map(|i| v(*i)).max().unwrap());
                (lo + hi) / 2
            };
            assert!((97..=103).contains(&middle(&|i| i % 200)), "{screen}");
            assert!((97..=103).contains(&middle(&|i| i / 200)), "{screen}");
        }
        // 96 pixels on a 4K screen look like 48 in the broadcast, a normal cursor keeps its size.
        assert_eq!(cursor_size_in_frame(96, 1920, 3840), 48);
        assert_eq!(cursor_size_in_frame(32, 1920, 2560), 32);
    }

    #[test]
    fn downscale_looks_like_exact_bilinear_filtering() {
        let (from, to) = ((256, 144), (192, 108));
        let mut state = 3u32;
        // Hard black/white edges, like text, are the worst case for coarse weights.
        let src: Vec<u8> = (0..from.0 * from.1)
            .flat_map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                [if state >> 31 == 0 { 0 } else { 255 }; 4]
            })
            .collect();
        let mut out = Vec::new();
        downscale_bgra_bilinear(&src, from.0 * 4, from.0, from.1, to.0, to.1, &mut out);
        let exact = reference(&src, from, to);
        assert_eq!(out.len(), exact.len());
        assert!(out.iter().zip(&exact).all(|(a, b)| a.abs_diff(*b) <= 2));
    }

    #[test]
    fn downscale_keeps_flat_colours_and_handles_tiny_sources() {
        for (from, to) in [((1, 1), (3, 2)), ((5, 3), (4, 3)), ((2560, 2), (1920, 1)), ((3, 3), (3, 3))] {
            let pitch = from.0 * 4 + 8;
            let mut out = Vec::new();
            downscale_bgra_bilinear(&vec![201; pitch * from.1], pitch, from.0, from.1, to.0, to.1, &mut out);
            assert_eq!(out, vec![201; to.0 * to.1 * 4]);
        }
        let mut out = Vec::new();
        downscale_bgra_bilinear(&[], 0, 0, 0, 2, 2, &mut out);
        assert_eq!(out, [0; 16]);
    }
}
