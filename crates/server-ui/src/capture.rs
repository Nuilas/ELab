// SPDX-License-Identifier: GPL-3.0-or-later
//! Win32 GDI primary monitor capture for teacher screen broadcast (Phase 1b).
//! Isolated in its own module so `main.rs`, `model.rs`, `bridge.rs` and `server-core` remain `#![forbid(unsafe_code)]`.

use elab_server_core::broadcast::CapturedFrame;

/// Captures the primary display as a top-down 32-bit BGRA frame (even dimensions, capped to 1920x1080)
/// directly into `out` so steady-state frames allocate zero heap memory.
/// Uses **DXGI Desktop Duplication** (`IDXGIOutputDuplication`, GPU VSync-coherent, zero tearing)
/// first, falling back seamlessly to cached Win32 GDI `BitBlt` if DXGI is unavailable or temporarily
/// loses access (e.g. UAC / lock screen / RDP).
#[cfg(windows)]
pub fn capture_primary_screen_bgra(out: &mut CapturedFrame) -> bool {
    if dxgi_capture_primary(out) {
        return true;
    }
    gdi_capture_primary_screen_bgra(out)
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
    if src_w == dst_w && src_h == dst_h {
        let row_bytes = dst_w * 4;
        for y in 0..dst_h {
            let s_off = y * src_pitch;
            let d_off = y * row_bytes;
            dst[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
        }
        return;
    }
    let scale_x = ((src_w as u64) << 16) / (dst_w as u64);
    let scale_y = ((src_h as u64) << 16) / (dst_h as u64);
    let max_x = src_w - 1;
    let max_y = src_h - 1;
    for dy in 0..dst_h {
        let sy_fp = (dy as u64) * scale_y;
        let y0 = (sy_fp >> 16) as usize;
        let y1 = (y0 + 1).min(max_y);
        let fy = (sy_fp & 0xFFFF) as u32;
        let iy = 65536 - fy;
        let row0 = &src[y0 * src_pitch..];
        let row1 = &src[y1 * src_pitch..];
        let dst_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for dx in 0..dst_w {
            let sx_fp = (dx as u64) * scale_x;
            let x0 = (sx_fp >> 16) as usize;
            let x1 = (x0 + 1).min(max_x);
            let fx = (sx_fp & 0xFFFF) as u32;
            let ix = 65536 - fx;
            let p00 = x0 * 4;
            let p10 = x1 * 4;
            let dp = dx * 4;
            let w00 = (ix as u64 * iy as u64) >> 16;
            let w10 = (fx as u64 * iy as u64) >> 16;
            let w01 = (ix as u64 * fy as u64) >> 16;
            let w11 = (fx as u64 * fy as u64) >> 16;
            for c in 0..4 {
                let v = u64::from(row0[p00 + c]) * w00
                    + u64::from(row0[p10 + c]) * w10
                    + u64::from(row1[p00 + c]) * w01
                    + u64::from(row1[p10 + c]) * w11;
                dst_row[dp + c] = ((v + 32768) >> 16).min(255) as u8;
            }
        }
    }
}

#[cfg(windows)]
fn dxgi_capture_primary(out: &mut CapturedFrame) -> bool {
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice,
        IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    };
    use windows::core::Interface;

    struct DxgiState {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        staging: Option<(u32, u32, ID3D11Texture2D)>,
        last_w: u16,
        last_h: u16,
        last_bgra: Vec<u8>,
    }

    // SAFETY: Serialized by the static `Mutex`; D3D11/DXGI interfaces are thread-safe when externally synchronized.
    unsafe impl Send for DxgiState {}

    impl DxgiState {
        fn init() -> Option<Self> {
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
                    last_w: 0,
                    last_h: 0,
                    last_bgra: Vec::new(),
                })
            }
        }
    }

    static DXGI_CACHE: OnceLock<Mutex<Option<DxgiState>>> = OnceLock::new();
    let Ok(mut guard) = DXGI_CACHE.get_or_init(|| Mutex::new(None)).lock() else {
        return false;
    };
    if guard.is_none() {
        *guard = DxgiState::init();
    }
    let Some(st) = guard.as_mut() else {
        return false;
    };

    unsafe {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match st.dupl.AcquireNextFrame(0, &mut frame_info, &mut resource) {
            Ok(()) => {
                let res = (|| -> Option<()> {
                    let tex: ID3D11Texture2D = resource?.cast().ok()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut desc);
                    // On HDR / 10-bit desktops (`R16G16B16A16_FLOAT` / `R10G10B10A2_UNORM`),
                    // `CopyResource` into a BGRA8 staging texture is a silent no-op (all black).
                    // Reject non-BGRA8 frames so the caller cleanly falls back to GDI capture.
                    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                        return None;
                    }
                    let (dst_w, dst_h) = compute_capped_even_dims(desc.Width as i32, desc.Height as i32)?;

                    let need_staging = st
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
                        st.device.CreateTexture2D(&sdesc, None, Some(&mut s_tex)).ok()?;
                        st.staging = Some((desc.Width, desc.Height, s_tex?));
                    }
                    let (_, _, s_tex) = st.staging.as_ref()?;
                    st.context.CopyResource(s_tex, &tex);

                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    st.context.Map(s_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
                    if !mapped.pData.is_null() && mapped.RowPitch as usize >= (desc.Width as usize) * 4 {
                        let pitch = mapped.RowPitch as usize;
                        let total_src = pitch * (desc.Height as usize);
                        let src_slice = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_src);
                        downscale_bgra_bilinear(
                            src_slice,
                            pitch,
                            desc.Width as usize,
                            desc.Height as usize,
                            usize::from(dst_w),
                            usize::from(dst_h),
                            &mut st.last_bgra,
                        );
                        st.last_w = dst_w;
                        st.last_h = dst_h;
                    }
                    st.context.Unmap(s_tex, 0);
                    Some(())
                })();
                let _ = st.dupl.ReleaseFrame();
                if res.is_some() && !st.last_bgra.is_empty() {
                    out.width = st.last_w;
                    out.height = st.last_h;
                    out.bgra.clear();
                    out.bgra.extend_from_slice(&st.last_bgra);
                    return true;
                }
                false
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                // Desktop has not changed since the last VSync-coherent frame: reuse cached frame.
                if !st.last_bgra.is_empty() {
                    out.width = st.last_w;
                    out.height = st.last_h;
                    out.bgra.clear();
                    out.bgra.extend_from_slice(&st.last_bgra);
                    true
                } else {
                    false
                }
            }
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                *guard = None;
                false
            }
            Err(_) => {
                *guard = None;
                false
            }
        }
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
        out.width = w as u16;
        out.height = h as u16;
        out.bgra.clear();
        out.bgra.extend_from_slice(std::slice::from_raw_parts(surface.bits, surface.byte_len));
        true
    }
}

#[cfg(not(windows))]
pub fn capture_primary_screen_bgra(_out: &mut CapturedFrame) -> bool {
    false
}

/// Opens the native Windows multi-file picker (`GetOpenFileNameW`) and returns selected file paths.
/// Call from a background thread so the UI thread never blocks.
#[cfg(windows)]
pub fn pick_files_dialog() -> Vec<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OPENFILENAMEW,
    };
    use windows::core::{PCWSTR, PWSTR};

    // 64 KiB wide-char buffer holds hundreds of selected file paths safely.
    let mut buf = vec![0u16; 32_768];
    let filter: Vec<u16> = "Tüm Dosyalar (*.*)\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "Gönderilecek Dosyaları Seçin\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER | OFN_ALLOWMULTISELECT | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn).as_bool() };
    if !ok {
        return Vec::new();
    }

    // Parse double-NUL-terminated buffer:
    // Single file:  "C:\path\file.docx\0\0"
    // Multi-file:   "C:\path\0file1.docx\0file2.pdf\0\0"
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    while start < buf.len() {
        let len = buf[start..].iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            break;
        }
        let s = OsString::from_wide(&buf[start..start + len])
            .to_string_lossy()
            .into_owned();
        parts.push(s);
        start += len + 1;
    }
    match parts.len() {
        0 => Vec::new(),
        1 => parts,
        _ => {
            let dir = PathBuf::from(&parts[0]);
            parts[1..]
                .iter()
                .map(|name| dir.join(name).to_string_lossy().into_owned())
                .collect()
        }
    }
}

#[cfg(not(windows))]
pub fn pick_files_dialog() -> Vec<String> {
    Vec::new()
}
