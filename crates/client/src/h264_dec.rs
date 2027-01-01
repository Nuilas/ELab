// SPDX-License-Identifier: GPL-3.0-or-later
//! Student-side GPU video pipeline (zero external DLLs — inbox Windows 10/11 COM APIs):
//! 1. `MfH264Decoder`: Windows Media Foundation H.264 Low-Latency Decoder (`CLSID_CMSH264DecoderMFT`)
//! 2. `D3D11Presenter`: Direct3D 11 VideoProcessor GPU scaling + `IDXGISwapChain::Present(1, 0)` VSync
//! 3. `DxgiRemoteCapturer`: DXGI Desktop Duplication capture for Phase 1b remote control/view

/// Fast integer BT.601 NV12 -> BGRA converter (handles arbitrary row stride and H.264 16-px
/// macroblock vertical padding `coded_h >= h`, e.g. 1088 -> 1080, preventing a bottom green bar).
pub fn nv12_to_bgra(
    nv12: &[u8],
    stride: usize,
    coded_h: usize,
    w: usize,
    h: usize,
    out_bgra: &mut Vec<u8>,
) -> bool {
    let plane_h = coded_h.max(h);
    let y_plane_size = stride.saturating_mul(plane_h);
    let uv_plane_size = stride.saturating_mul(h / 2);
    if w == 0
        || h == 0
        || stride < w
        || nv12.len() < y_plane_size.saturating_add(uv_plane_size)
    {
        return false;
    }
    let out_len = w * h * 4;
    if out_bgra.len() != out_len {
        out_bgra.resize(out_len, 0);
    }
    let y_plane = &nv12[..y_plane_size];
    let uv_plane = &nv12[y_plane_size..y_plane_size + uv_plane_size];
    let row_bytes = w * 4;
    let pairs = w / 2;

    // Process 2x2 luma blocks per UV pair so chroma math runs once per 4 pixels (~2.5x faster).
    for by in 0..(h / 2) {
        let y0_row = &y_plane[(by * 2) * stride..(by * 2) * stride + w];
        let y1_row = &y_plane[(by * 2 + 1) * stride..(by * 2 + 1) * stride + w];
        let uv_row = &uv_plane[by * stride..by * stride + w];
        let (dst_top, dst_bot) = out_bgra[(by * 2) * row_bytes..(by * 2 + 2) * row_bytes]
            .split_at_mut(row_bytes);

        for bx in 0..pairs {
            let x0 = bx * 2;
            let u_val = i32::from(uv_row[x0]) - 128;
            let v_val = i32::from(uv_row[x0 + 1]) - 128;
            let r_add = 409 * v_val + 128;
            let g_add = -100 * u_val - 208 * v_val + 128;
            let b_add = 516 * u_val + 128;

            let c00 = 298 * (i32::from(y0_row[x0]) - 16);
            let p0 = x0 * 4;
            dst_top[p0] = ((c00 + b_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 1] = ((c00 + g_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 2] = ((c00 + r_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 3] = 255;

            let c01 = 298 * (i32::from(y0_row[x0 + 1]) - 16);
            dst_top[p0 + 4] = ((c01 + b_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 5] = ((c01 + g_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 6] = ((c01 + r_add) >> 8).clamp(0, 255) as u8;
            dst_top[p0 + 7] = 255;

            let c10 = 298 * (i32::from(y1_row[x0]) - 16);
            dst_bot[p0] = ((c10 + b_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 1] = ((c10 + g_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 2] = ((c10 + r_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 3] = 255;

            let c11 = 298 * (i32::from(y1_row[x0 + 1]) - 16);
            dst_bot[p0 + 4] = ((c11 + b_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 5] = ((c11 + g_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 6] = ((c11 + r_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p0 + 7] = 255;
        }
        // Fill rightmost column when `w` is odd.
        if w % 2 == 1 {
            let x = w - 1;
            let ux = x & !1;
            let u_val = i32::from(uv_row[ux]) - 128;
            let v_val = if ux + 1 < uv_row.len() { i32::from(uv_row[ux + 1]) - 128 } else { 0 };
            let r_add = 409 * v_val + 128;
            let g_add = -100 * u_val - 208 * v_val + 128;
            let b_add = 516 * u_val + 128;
            let p = x * 4;
            let c0 = 298 * (i32::from(y0_row[x]) - 16);
            dst_top[p] = ((c0 + b_add) >> 8).clamp(0, 255) as u8;
            dst_top[p + 1] = ((c0 + g_add) >> 8).clamp(0, 255) as u8;
            dst_top[p + 2] = ((c0 + r_add) >> 8).clamp(0, 255) as u8;
            dst_top[p + 3] = 255;
            let c1 = 298 * (i32::from(y1_row[x]) - 16);
            dst_bot[p] = ((c1 + b_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p + 1] = ((c1 + g_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p + 2] = ((c1 + r_add) >> 8).clamp(0, 255) as u8;
            dst_bot[p + 3] = 255;
        }
    }
    // Fill bottom row when `h` is odd.
    if h % 2 == 1 {
        let y = h - 1;
        let y_row = &y_plane[y * stride..y * stride + w];
        let uv_by = y / 2;
        if (uv_by + 1) * stride <= uv_plane.len() {
            let uv_row = &uv_plane[uv_by * stride..uv_by * stride + w];
            let dst = &mut out_bgra[y * row_bytes..(y + 1) * row_bytes];
            for (x, &y_px) in y_row.iter().enumerate().take(w) {
                let ux = x & !1;
                if ux + 1 >= uv_row.len() {
                    break;
                }
                let u_val = i32::from(uv_row[ux]) - 128;
                let v_val = i32::from(uv_row[ux + 1]) - 128;
                let r_add = 409 * v_val + 128;
                let g_add = -100 * u_val - 208 * v_val + 128;
                let b_add = 516 * u_val + 128;
                let c = 298 * (i32::from(y_px) - 16);
                let p = x * 4;
                dst[p] = ((c + b_add) >> 8).clamp(0, 255) as u8;
                dst[p + 1] = ((c + g_add) >> 8).clamp(0, 255) as u8;
                dst[p + 2] = ((c + r_add) >> 8).clamp(0, 255) as u8;
                dst[p + 3] = 255;
            }
        }
    }
    true
}

#[cfg(windows)]
pub use win_impl::{D3D11Presenter, DxgiCaptureOutcome, DxgiRemoteCapturer, MfH264Decoder, MfH264Encoder};

#[cfg(windows)]
mod win_impl {
    use std::sync::Once;

    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
        D3D11_CPU_ACCESS_WRITE,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
        D3D11_MAP_WRITE_DISCARD,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_DYNAMIC, D3D11_USAGE_STAGING, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
        D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
        D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
        D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11CreateDevice,
        D3D11CreateDeviceAndSwapChain, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
        ID3D11Texture2D,
        ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
        ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
        ID3D11VideoProcessorOutputView,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_MODE_DESC,
        DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
        DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
        IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, IDXGISwapChain,
    };
    use windows::Win32::Media::MediaFoundation::{
        CLSID_MSH264DecoderMFT, CLSID_MSH264EncoderMFT, CODECAPI_AVEncCommonBufferSize,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
        CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
        ICodecAPI, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFShutdown,
        IMFTransform, MF_E_NO_MORE_TYPES,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
        MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_VERSION,
        MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFMediaType_Video,
        MFSampleExtension_CleanPoint, MFSTARTUP_NOSOCKET, MFStartup, MFT_MESSAGE_COMMAND_FLUSH,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER,
        MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFVideoFormat_H264,
        MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncCommonRateControlMode_CBR,
        eAVEncH264VProfile_Base,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::Interface;

    use super::nv12_to_bgra;

    static MF_DEC_INIT: Once = Once::new();

    fn ensure_mf_started() {
        MF_DEC_INIT.call_once(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        });
    }

    fn unpack_u32_pair(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
    }

    fn shutdown_mft(mft: &IMFTransform) {
        unsafe {
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if let Ok(sh) = mft.cast::<IMFShutdown>() {
                let _ = sh.Shutdown();
            }
        }
    }

    /// Low-latency Windows Media Foundation H.264 Decoder MFT (`CLSID_CMSH264DecoderMFT`).
    /// Attaches an `IMFDXGIDeviceManager` when hardware D3D11 is available so Windows enables
    /// DXVA hardware decoding transparently, falling back to CPU decoding otherwise.
    pub struct MfH264Decoder {
        mft: IMFTransform,
        using_dxva: bool,
        dxva_lock_failures: u32,
        dxva_slow_frames: u32,
        _dxgi_mgr: Option<IMFDXGIDeviceManager>,
        _d3d_device: Option<ID3D11Device>,
        expected_w: usize,
        expected_h: usize,
        coded_w: usize,
        coded_h: usize,
        display_w: usize,
        display_h: usize,
        stride: usize,
        mft_provides_samples: bool,
        out_buf_size: u32,
        seen_keyframe: bool,
        sample_idx: i64,
        diag_start: std::time::Instant,
        diag_frames: u32,
        diag_in_frames: u32,
        diag_need_more: u32,
        diag_dec_us: u64,
        diag_dec_max_us: u64,
        diag_inp_us: u64,
        diag_tot_us: u64,
        diag_tot_max_us: u64,
        diag_conv_us: u64,
        diag_conv_max_us: u64,
        diag_bytes: u64,
    }

    // SAFETY: Exclusively owned by the single helper pipe reader thread.
    unsafe impl Send for MfH264Decoder {}

    impl Drop for MfH264Decoder {
        fn drop(&mut self) {
            shutdown_mft(&self.mft);
        }
    }

    fn create_d3d11_dxgi_manager() -> Option<(ID3D11Device, IMFDXGIDeviceManager)> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .ok()?;
            let device = device?;
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            let mut reset_token = 0u32;
            let mut mgr: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).ok()?;
            let mgr = mgr?;
            mgr.ResetDevice(&device, reset_token).ok()?;
            Some((device, mgr))
        }
    }

    impl MfH264Decoder {
        fn build_with_dxva(expected_w: u16, expected_h: u16, use_dxva: bool) -> Option<Self> {
            unsafe {
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;

                let (d3d_device, dxgi_mgr) = if use_dxva {
                    match create_d3d11_dxgi_manager() {
                        Some((dev, mgr)) => {
                            if mft
                                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                                .is_ok()
                            {
                                (Some(dev), Some(mgr))
                            } else {
                                (None, None)
                            }
                        }
                        None => (None, None),
                    }
                } else {
                    (None, None)
                };

                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                if let Ok(api) = mft.cast::<ICodecAPI>() {
                    let v_true = VARIANT::from(true);
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                }

                let in_type: IMFMediaType = MFCreateMediaType().ok()?;
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).ok()?;
                in_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .ok()?;
                if expected_w > 0 && expected_h > 0 {
                    let packed = (u64::from(expected_w) << 32) | u64::from(expected_h);
                    let _ = in_type.SetUINT64(&MF_MT_FRAME_SIZE, packed);
                }
                mft.SetInputType(0, &in_type, 0).ok()?;
                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                if let Ok(api) = mft.cast::<ICodecAPI>() {
                    let v_true = VARIANT::from(true);
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                }

                let using_dxva = dxgi_mgr.is_some();
                let mut dec = Self {
                    mft,
                    using_dxva,
                    dxva_lock_failures: 0,
                    dxva_slow_frames: 0,
                    _dxgi_mgr: dxgi_mgr,
                    _d3d_device: d3d_device,
                    expected_w: usize::from(expected_w),
                    expected_h: usize::from(expected_h),
                    coded_w: usize::from(expected_w),
                    coded_h: usize::from(expected_h),
                    display_w: usize::from(expected_w),
                    display_h: usize::from(expected_h),
                    stride: usize::from(expected_w),
                    mft_provides_samples: false,
                    out_buf_size: 4 * 1024 * 1024,
                    seen_keyframe: false,
                    sample_idx: 0,
                    diag_start: std::time::Instant::now(),
                    diag_frames: 0,
                    diag_in_frames: 0,
                    diag_need_more: 0,
                    diag_dec_us: 0,
                    diag_dec_max_us: 0,
                    diag_inp_us: 0,
                    diag_tot_us: 0,
                    diag_tot_max_us: 0,
                    diag_conv_us: 0,
                    diag_conv_max_us: 0,
                    diag_bytes: 0,
                };
                let _ = dec.configure_nv12_output();
                let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
                Some(dec)
            }
        }

        fn fallback_to_cpu(&mut self) -> bool {
            if !self.using_dxva {
                return false;
            }
            if let Some(cpu) =
                Self::build_with_dxva(self.expected_w as u16, self.expected_h as u16, false)
            {
                // Dropping the old `self` calls `shutdown_mft` on the failing DXVA decoder.
                *self = cpu;
                true
            } else {
                false
            }
        }

        pub fn new(expected_w: u16, expected_h: u16) -> Option<Self> {
            ensure_mf_started();
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            Self::build_with_dxva(expected_w, expected_h, true)
                .or_else(|| Self::build_with_dxva(expected_w, expected_h, false))
        }

        fn configure_nv12_output(&mut self) -> bool {
            unsafe {
                for idx in 0..16u32 {
                    match self.mft.GetOutputAvailableType(0, idx) {
                        Ok(mt) => {
                            if mt.GetGUID(&MF_MT_SUBTYPE).is_ok_and(|g| g == MFVideoFormat_NV12)
                                && self.mft.SetOutputType(0, &mt, 0).is_ok()
                            {
                                if let Ok(sz) = mt.GetUINT64(&MF_MT_FRAME_SIZE) {
                                    let (w, h) = unpack_u32_pair(sz);
                                    if w > 0 && h > 0 && w <= 3840 && h <= 2160 {
                                        self.coded_w = w as usize;
                                        self.coded_h = h as usize;
                                        // Crop 16-px H.264 macroblock padding (e.g. 1088 -> 1080)
                                        // back to the real display size so the bottom padding
                                        // rows (YUV 0,0,0 = bright green) are never rendered.
                                        self.display_w = if self.expected_w > 0 && self.expected_w <= self.coded_w {
                                            self.expected_w
                                        } else {
                                            self.coded_w
                                        };
                                        self.display_h = if self.expected_h > 0 && self.expected_h <= self.coded_h {
                                            self.expected_h
                                        } else {
                                            self.coded_h
                                        };
                                    }
                                }
                                let s = mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(self.coded_w as u32) as i32;
                                self.stride = s.unsigned_abs().max(self.coded_w as u32) as usize;
                                if let Ok(info) = self.mft.GetOutputStreamInfo(0) {
                                    self.mft_provides_samples =
                                        (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)) != 0;
                                    self.out_buf_size = info.cbSize.max(4 * 1024 * 1024);
                                }
                                return true;
                            }
                        }
                        Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
                        Err(_) => break,
                    }
                }
                false
            }
        }

        /// Decodes one complete H.264 Annex-B access unit into top-down BGRA `(w, h)`.
        pub fn decode(
            &mut self,
            annex_b: &[u8],
            is_keyframe: bool,
            out_bgra: &mut Vec<u8>,
        ) -> Option<(u16, u16)> {
            if annex_b.is_empty() {
                return None;
            }
            if is_keyframe {
                self.seen_keyframe = true;
            } else if !self.seen_keyframe {
                // Wait for the first IDR keyframe before feeding P-frames so decoder never shows garbage.
                return None;
            }

            unsafe {
                let buf: IMFMediaBuffer = MFCreateMemoryBuffer(annex_b.len() as u32).ok()?;
                let mut dst: *mut u8 = std::ptr::null_mut();
                if buf.Lock(&mut dst, None, None).is_err() || dst.is_null() {
                    return None;
                }
                std::ptr::copy_nonoverlapping(annex_b.as_ptr(), dst, annex_b.len());
                let _ = buf.Unlock();
                buf.SetCurrentLength(annex_b.len() as u32).ok()?;

                let sample: IMFSample = MFCreateSample().ok()?;
                sample.AddBuffer(&buf).ok()?;
                let dur = 166_667i64;
                let _ = sample.SetSampleTime(self.sample_idx * dur);
                let _ = sample.SetSampleDuration(dur);
                self.sample_idx = self.sample_idx.wrapping_add(1);
                self.diag_in_frames += 1;

                if self.mft.ProcessInput(0, &sample, 0).is_err() {
                    let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    self.seen_keyframe = false;
                    return None;
                }

                let mut decoded_dims = None;
                for _ in 0..4 {
                    let mut out_sample: Option<IMFSample> = None;
                    if !self.mft_provides_samples {
                        let Ok(s) = MFCreateSample() else { break };
                        let Ok(ob) = MFCreateMemoryBuffer(self.out_buf_size) else { break };
                        if s.AddBuffer(&ob).is_err() {
                            break;
                        }
                        out_sample = Some(s);
                    }
                    let mut odb = MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(out_sample),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    };
                    let mut status = 0u32;
                    let t_dec = std::time::Instant::now();
                    let hr = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
                    let dec_us = t_dec.elapsed().as_micros() as u64;
                    let returned_sample = std::mem::ManuallyDrop::into_inner(odb.pSample);
                    let _events = std::mem::ManuallyDrop::into_inner(odb.pEvents);

                    match hr {
                        Ok(()) => {
                            let mut ok_this_sample = false;
                            let mut conv_us = 0u64;
                            if let Some(s) = returned_sample
                                && let Ok(cbuf) = s.ConvertToContiguousBuffer()
                            {
                                let mut ptr: *mut u8 = std::ptr::null_mut();
                                let mut len: u32 = 0;
                                if cbuf.Lock(&mut ptr, None, Some(&mut len)).is_ok()
                                    && !ptr.is_null()
                                    && len > 0
                                {
                                    let slice = std::slice::from_raw_parts(ptr, len as usize);
                                    let t_conv = std::time::Instant::now();
                                    if nv12_to_bgra(
                                        slice,
                                        self.stride,
                                        self.coded_h,
                                        self.display_w,
                                        self.display_h,
                                        out_bgra,
                                    ) {
                                        decoded_dims = Some((self.display_w as u16, self.display_h as u16));
                                        ok_this_sample = true;
                                    }
                                    conv_us = t_conv.elapsed().as_micros() as u64;
                                    let _ = cbuf.Unlock();
                                }
                            }
                            if ok_this_sample {
                                self.dxva_lock_failures = 0;
                                self.diag_frames += 1;
                                self.diag_dec_us += dec_us;
                                self.diag_dec_max_us = self.diag_dec_max_us.max(dec_us);
                                self.diag_conv_us += conv_us;
                                self.diag_conv_max_us = self.diag_conv_max_us.max(conv_us);
                                self.diag_bytes += annex_b.len() as u64;
                                let elapsed = self.diag_start.elapsed().as_secs_f32();
                                if elapsed >= 1.0 {
                                    let n = self.diag_frames.max(1) as f64;
                                    let line = format!(
                                        "dxva={} fps={:.1} wh={}x{} stride={} coded_h={} dec_avg={:.2}ms dec_max={:.2}ms conv_avg={:.2}ms conv_max={:.2}ms mbps={:.2}\n",
                                        self.using_dxva,
                                        f64::from(self.diag_frames) / f64::from(elapsed),
                                        self.display_w,
                                        self.display_h,
                                        self.stride,
                                        self.coded_h,
                                        (self.diag_dec_us as f64 / n) / 1000.0,
                                        self.diag_dec_max_us as f64 / 1000.0,
                                        (self.diag_conv_us as f64 / n) / 1000.0,
                                        self.diag_conv_max_us as f64 / 1000.0,
                                        (self.diag_bytes as f64 * 8.0 / f64::from(elapsed)) / 1_000_000.0,
                                    );
                                    let _ = std::fs::write(
                                        std::env::temp_dir().join("elab_video_diag.txt"),
                                        line,
                                    );
                                    self.diag_start = std::time::Instant::now();
                                    self.diag_frames = 0;
                                    self.diag_dec_us = 0;
                                    self.diag_dec_max_us = 0;
                                    self.diag_conv_us = 0;
                                    self.diag_conv_max_us = 0;
                                    self.diag_bytes = 0;
                                }
                            } else if self.using_dxva {
                                self.dxva_lock_failures = self.dxva_lock_failures.saturating_add(1);
                                if self.dxva_lock_failures >= 5 && self.fallback_to_cpu() {
                                    return if is_keyframe {
                                        self.decode(annex_b, true, out_bgra)
                                    } else {
                                        None
                                    };
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            if !self.configure_nv12_output() {
                                break;
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                            self.diag_need_more += 1;
                            break;
                        }
                        Err(_) => break,
                    }
                }
                decoded_dims
            }
        }
        /// Decodes one Annex-B H.264 access unit into raw NV12 bytes WITHOUT running CPU
        /// `nv12_to_bgra`. Returns `(display_w, display_h, stride, coded_h)`.
        pub fn decode_nv12(
            &mut self,
            annex_b: &[u8],
            is_keyframe: bool,
            out_nv12: &mut Vec<u8>,
        ) -> Option<(u16, u16, usize, usize)> {
            let t_tot = std::time::Instant::now();
            if annex_b.is_empty() {
                return None;
            }
            if is_keyframe {
                self.seen_keyframe = true;
            } else if !self.seen_keyframe {
                return None;
            }

            unsafe {
                let buf: IMFMediaBuffer = MFCreateMemoryBuffer(annex_b.len() as u32).ok()?;
                let mut dst: *mut u8 = std::ptr::null_mut();
                if buf.Lock(&mut dst, None, None).is_err() || dst.is_null() {
                    return None;
                }
                std::ptr::copy_nonoverlapping(annex_b.as_ptr(), dst, annex_b.len());
                let _ = buf.Unlock();
                buf.SetCurrentLength(annex_b.len() as u32).ok()?;

                let sample: IMFSample = MFCreateSample().ok()?;
                sample.AddBuffer(&buf).ok()?;
                let dur = 166_667i64;
                let _ = sample.SetSampleTime(self.sample_idx * dur);
                let _ = sample.SetSampleDuration(dur);
                self.sample_idx = self.sample_idx.wrapping_add(1);
                self.diag_in_frames += 1;

                let t_inp = std::time::Instant::now();
                if self.mft.ProcessInput(0, &sample, 0).is_err() {
                    let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    self.seen_keyframe = false;
                    return None;
                }
                self.diag_inp_us += t_inp.elapsed().as_micros() as u64;

                let mut decoded = None;
                for _ in 0..4 {
                    let mut out_sample: Option<IMFSample> = None;
                    if !self.mft_provides_samples {
                        let Ok(s) = MFCreateSample() else { break };
                        let Ok(ob) = MFCreateMemoryBuffer(self.out_buf_size) else { break };
                        if s.AddBuffer(&ob).is_err() {
                            break;
                        }
                        out_sample = Some(s);
                    }
                    let mut odb = MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(out_sample),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    };
                    let mut status = 0u32;
                    let t_dec = std::time::Instant::now();
                    let hr = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
                    let dec_us = t_dec.elapsed().as_micros() as u64;
                    let returned_sample = std::mem::ManuallyDrop::into_inner(odb.pSample);
                    let _events = std::mem::ManuallyDrop::into_inner(odb.pEvents);

                    match hr {
                        Ok(()) => {
                            let mut ok_this_sample = false;
                            let mut copy_us = 0u64;
                            if let Some(s) = returned_sample
                                && let Ok(cbuf) = s.ConvertToContiguousBuffer()
                            {
                                let mut ptr: *mut u8 = std::ptr::null_mut();
                                let mut len: u32 = 0;
                                if cbuf.Lock(&mut ptr, None, Some(&mut len)).is_ok()
                                    && !ptr.is_null()
                                    && len > 0
                                {
                                    let plane_h = self.coded_h.max(self.display_h);
                                    let need = self
                                        .stride
                                        .saturating_mul(plane_h)
                                        .saturating_add(self.stride.saturating_mul(plane_h / 2));
                                    if (len as usize) >= need && self.stride >= self.display_w {
                                        let t_cp = std::time::Instant::now();
                                        let src = std::slice::from_raw_parts(ptr, need);
                                        out_nv12.clear();
                                        out_nv12.extend_from_slice(src);
                                        copy_us = t_cp.elapsed().as_micros() as u64;
                                        decoded = Some((
                                            self.display_w as u16,
                                            self.display_h as u16,
                                            self.stride,
                                            plane_h,
                                        ));
                                        ok_this_sample = true;
                                    }
                                    let _ = cbuf.Unlock();
                                }
                            }
                            if ok_this_sample {
                                let tot_us = t_tot.elapsed().as_micros() as u64;
                                self.dxva_lock_failures = 0;
                                self.diag_frames += 1;
                                self.diag_dec_us += dec_us;
                                self.diag_dec_max_us = self.diag_dec_max_us.max(dec_us);
                                self.diag_tot_us += tot_us;
                                self.diag_tot_max_us = self.diag_tot_max_us.max(tot_us);
                                // Some older GPUs (e.g. Fermi GT 730 DXVA) stall 25-35 ms inside
                                // `ConvertToContiguousBuffer`/`Lock`/`Unlock` while reporting fast
                                // `ProcessOutput`. Auto-fallback to CPU decode (keeping GPU NV12
                                // presentation) so 60 FPS stays smooth instead of dropping to ~31 FPS.
                                if self.using_dxva {
                                    if tot_us > 14_000 {
                                        self.dxva_slow_frames = self.dxva_slow_frames.saturating_add(1);
                                        if self.dxva_slow_frames >= 8 && self.fallback_to_cpu() {
                                            return if is_keyframe {
                                                self.decode_nv12(annex_b, true, out_nv12)
                                            } else {
                                                None
                                            };
                                        }
                                    } else {
                                        self.dxva_slow_frames = 0;
                                    }
                                }
                                self.diag_conv_us += copy_us;
                                self.diag_conv_max_us = self.diag_conv_max_us.max(copy_us);
                                self.diag_bytes += annex_b.len() as u64;
                                let elapsed = self.diag_start.elapsed().as_secs_f32();
                                if elapsed >= 1.0 {
                                    let n = self.diag_frames.max(1) as f64;
                                    let line = format!(
                                        "mode=nv12 dxva={} in_fps={:.1} fps={:.1} need_more={} inp_avg={:.2}ms dec_avg={:.2}ms copy_avg={:.2}ms tot_avg={:.2}ms tot_max={:.2}ms mbps={:.2}\n",
                                        self.using_dxva,
                                        f64::from(self.diag_in_frames) / f64::from(elapsed),
                                        f64::from(self.diag_frames) / f64::from(elapsed),
                                        self.diag_need_more,
                                        (self.diag_inp_us as f64 / n) / 1000.0,
                                        (self.diag_dec_us as f64 / n) / 1000.0,
                                        (self.diag_conv_us as f64 / n) / 1000.0,
                                        (self.diag_tot_us as f64 / n) / 1000.0,
                                        self.diag_tot_max_us as f64 / 1000.0,
                                        (self.diag_bytes as f64 * 8.0 / f64::from(elapsed)) / 1_000_000.0,
                                    );
                                    let _ = std::fs::write(
                                        std::env::temp_dir().join("elab_video_diag.txt"),
                                        line,
                                    );
                                    self.diag_start = std::time::Instant::now();
                                    self.diag_frames = 0;
                                    self.diag_in_frames = 0;
                                    self.diag_need_more = 0;
                                    self.diag_inp_us = 0;
                                    self.diag_dec_us = 0;
                                    self.diag_dec_max_us = 0;
                                    self.diag_tot_us = 0;
                                    self.diag_tot_max_us = 0;
                                    self.diag_conv_us = 0;
                                    self.diag_conv_max_us = 0;
                                    self.diag_bytes = 0;
                                }
                            } else if self.using_dxva {
                                self.dxva_lock_failures = self.dxva_lock_failures.saturating_add(1);
                                if self.dxva_lock_failures >= 5 && self.fallback_to_cpu() {
                                    return if is_keyframe {
                                        self.decode_nv12(annex_b, true, out_nv12)
                                    } else {
                                        None
                                    };
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            if !self.configure_nv12_output() {
                                break;
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                            self.diag_need_more += 1;
                            break;
                        }
                        Err(_) => break,
                    }
                }
                decoded
            }
        }
    }

    /// Direct3D 11 VideoProcessor + VSync SwapChain presenter (`IDXGISwapChain::Present(1, 0)`).
    /// Performs hardware GPU aspect-ratio scaling and tear-free VSync presentation with zero HLSL
    /// compiler DLL dependencies; callers fall back to GDI if hardware D3D11 is unavailable.
    pub struct D3D11Presenter {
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
        src_w: u32,
        src_h: u32,
        src_tex_h: u32,
        src_fmt: DXGI_FORMAT,
    }

    // SAFETY: Exclusively accessed on the helper's single UI thread inside `show_wnd_proc`.
    unsafe impl Send for D3D11Presenter {}

    impl D3D11Presenter {
        pub fn new(hwnd: HWND, dst_w: u32, dst_h: u32) -> Option<Self> {
            let dw = dst_w.max(1);
            let dh = dst_h.max(1);
            unsafe {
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
                    SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                    Flags: 0,
                };
                let mut swap_chain: Option<IDXGISwapChain> = None;
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                D3D11CreateDeviceAndSwapChain(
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
                .ok()?;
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
                    src_w: 0,
                    src_h: 0,
                    src_tex_h: 0,
                    src_fmt: DXGI_FORMAT_B8G8R8A8_UNORM,
                })
            }
        }

        fn ensure_pipeline(
            &mut self,
            src_w: u32,
            src_h: u32,
            tex_h: u32,
            dst_w: u32,
            dst_h: u32,
            fmt: DXGI_FORMAT,
        ) -> bool {
            let dw = dst_w.max(1);
            let dh = dst_h.max(1);
            let th = tex_h.max(src_h).max(1);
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
                let src_changed = self.src_w != src_w
                    || self.src_h != src_h
                    || self.src_tex_h != th
                    || self.src_fmt != fmt;
                if src_changed {
                    self.in_view = None;
                    self.src_tex = None;
                    self.vp = None;
                    self.vp_enum = None;
                    if fmt == DXGI_FORMAT_B8G8R8A8_UNORM {
                        let desc = D3D11_TEXTURE2D_DESC {
                            Width: src_w,
                            Height: th,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: fmt,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Usage: D3D11_USAGE_DYNAMIC,
                            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                            MiscFlags: 0,
                        };
                        // VideoProcessorInputView requires DEFAULT usage; stage via DYNAMIC -> DEFAULT.
                        let mut dyn_tex: Option<ID3D11Texture2D> = None;
                        if self.device.CreateTexture2D(&desc, None, Some(&mut dyn_tex)).is_err() {
                            return false;
                        }
                        let Some(dyn_tex) = dyn_tex else { return false };
                        self.src_tex = Some((src_w, th, dyn_tex));
                    }
                    self.src_w = src_w;
                    self.src_h = src_h;
                    self.src_tex_h = th;
                    self.src_fmt = fmt;
                }
                if self.vp.is_none() || self.vp_enum.is_none() || self.out_view.is_none() || self.in_view.is_none() {
                    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                        InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                        InputWidth: src_w,
                        InputHeight: th,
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
                    // Create DEFAULT GPU texture for VideoProcessorInputView.
                    let gpu_desc = D3D11_TEXTURE2D_DESC {
                        Width: src_w,
                        Height: th,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: fmt,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: if fmt == DXGI_FORMAT_NV12 {
                            0
                        } else {
                            D3D11_BIND_RENDER_TARGET.0 as u32
                        },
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

        /// Uploads raw NV12 bytes directly into a `DXGI_FORMAT_NV12` GPU texture so the hardware
        /// `ID3D11VideoProcessor` handles color conversion and scaling with zero CPU `nv12_to_bgra`.
        pub fn upload_nv12(
            &mut self,
            src_w: u16,
            src_h: u16,
            stride: usize,
            coded_h: usize,
            nv12: &[u8],
            dst: (i32, i32),
        ) -> bool {
            let (dst_w, dst_h) = dst;
            let sw = u32::from(src_w);
            let sh = u32::from(src_h);
            let th = coded_h.max(sh as usize);
            let need = stride.saturating_mul(th).saturating_add(stride.saturating_mul(th / 2));
            if sw == 0 || sh == 0 || stride < (sw as usize) || nv12.len() < need {
                return false;
            }
            if !self.ensure_pipeline(
                sw,
                sh,
                th as u32,
                dst_w.max(1) as u32,
                dst_h.max(1) as u32,
                DXGI_FORMAT_NV12,
            ) {
                return false;
            }
            unsafe {
                let Some(in_view) = self.in_view.as_ref() else { return false };
                let Ok(in_res) = in_view.GetResource() else { return false };
                self.context.UpdateSubresource(
                    &in_res,
                    0,
                    None,
                    nv12.as_ptr().cast(),
                    stride as u32,
                    0,
                );
                true
            }
        }

        /// Uploads `bgra` (`src_w x src_h`) into the GPU staging texture so the caller can release
        /// any framebuffer mutex BEFORE running the VSync-blocking `present_uploaded` call.
        pub fn upload_bgra(
            &mut self,
            src_w: u16,
            src_h: u16,
            bgra: &[u8],
            dst_w: i32,
            dst_h: i32,
        ) -> bool {
            let sw = u32::from(src_w);
            let sh = u32::from(src_h);
            if sw == 0 || sh == 0 || bgra.len() != (sw as usize) * (sh as usize) * 4 {
                return false;
            }
            if !self.ensure_pipeline(
                sw,
                sh,
                sh,
                dst_w.max(1) as u32,
                dst_h.max(1) as u32,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            ) {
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
                self.context.Unmap(dyn_tex, 0);

                let Some(in_view) = self.in_view.as_ref() else { return false };
                if let Ok(in_res) = in_view.GetResource() {
                    self.context.CopyResource(&in_res, dyn_tex);
                    true
                } else {
                    false
                }
            }
        }

        /// Scales the previously uploaded frame via hardware VideoProcessor into `letterbox` and
        /// presents with VSync (`Present(1, 0)`). Safe to call without holding `SHOW_FB`.
        pub fn present_uploaded(&mut self, letterbox: (i32, i32, i32, i32)) -> bool {
            unsafe {
                let Some(in_view) = self.in_view.as_ref() else { return false };
                let Some(out_view) = self.out_view.as_ref() else { return false };
                let Some(vp) = self.vp.as_ref() else { return false };

                let bg_color = D3D11_VIDEO_COLOR {
                    Anonymous: D3D11_VIDEO_COLOR_0 {
                        RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.05, G: 0.055, B: 0.06, A: 1.0 },
                    },
                };
                self.video_context.VideoProcessorSetOutputBackgroundColor(vp, false, &bg_color);

                let src_rc = RECT { left: 0, top: 0, right: self.src_w as i32, bottom: self.src_h as i32 };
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

    /// DXGI Desktop Duplication capturer for Phase 1b remote control/view on student PCs.
    /// Returns tear-free VSync-coherent frames and copies nothing while the screen stands still or
    /// only the mouse moves; callers automatically fall back to GDI if DXGI loses access (e.g. UAC
    /// secure desktop).
    pub struct DxgiRemoteCapturer {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        staging: Option<(u32, u32, ID3D11Texture2D)>,
        last_w: u16,
        last_h: u16,
        last_bgra: Vec<u8>,
        last_stamp: u64,
    }

    // SAFETY: Exclusively owned by the single remote capture thread in `win.rs`.
    unsafe impl Send for DxgiRemoteCapturer {}

    pub enum DxgiCaptureOutcome<'a> {
        /// Width, height, BGRA and the picture's stamp (`crate::remote::PreviousPicture`).
        Frame(u16, u16, &'a [u8], u64),
        Pending,
        Lost,
    }

    impl DxgiRemoteCapturer {
        pub fn init() -> Option<Self> {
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
                    last_stamp: 0,
                })
            }
        }

        fn last_frame(&self) -> DxgiCaptureOutcome<'_> {
            DxgiCaptureOutcome::Frame(self.last_w, self.last_h, &self.last_bgra, self.last_stamp)
        }

        /// Captures the primary desktop as top-down BGRA (capped to `max_w x max_h`).
        /// Returns `Frame` on success, `Pending` if no first frame yet, or `Lost` if DXGI
        /// access was lost and the caller should re-init / fall back to GDI.
        pub fn capture(&mut self, max_w: u16, max_h: u16) -> DxgiCaptureOutcome<'_> {
            unsafe {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource: Option<IDXGIResource> = None;
                match self.dupl.AcquireNextFrame(0, &mut info, &mut resource) {
                    // Only the mouse pointer moved: the picture is still the last one.
                    Ok(()) if info.LastPresentTime == 0 && !self.last_bgra.is_empty() => {
                        let _ = self.dupl.ReleaseFrame();
                        self.last_frame()
                    }
                    Ok(()) => {
                        let ok = (|| -> Option<()> {
                            let tex: ID3D11Texture2D = resource?.cast().ok()?;
                            let mut desc = D3D11_TEXTURE2D_DESC::default();
                            tex.GetDesc(&mut desc);
                            let src_w = desc.Width as usize;
                            let src_h = desc.Height as usize;
                            if src_w == 0 || src_h == 0 {
                                return None;
                            }
                            let (dst_w, dst_h) = if src_w <= usize::from(max_w) && src_h <= usize::from(max_h) {
                                (src_w, src_h)
                            } else {
                                let s = (f64::from(max_w) / src_w as f64)
                                    .min(f64::from(max_h) / src_h as f64);
                                (
                                    ((src_w as f64 * s).round() as usize).clamp(320, usize::from(max_w)),
                                    ((src_h as f64 * s).round() as usize).clamp(240, usize::from(max_h)),
                                )
                            };
                            if self
                                .staging
                                .as_ref()
                                .is_none_or(|(w, h, _)| *w != desc.Width || *h != desc.Height)
                            {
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

                            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                            self.context.Map(s_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
                            if !mapped.pData.is_null() && mapped.RowPitch as usize >= src_w * 4 {
                                let pitch = mapped.RowPitch as usize;
                                let src = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * src_h);
                                self.last_bgra.resize(dst_w * dst_h * 4, 0);
                                if src_w == dst_w && src_h == dst_h {
                                    let rb = dst_w * 4;
                                    for y in 0..dst_h {
                                        self.last_bgra[y * rb..(y + 1) * rb]
                                            .copy_from_slice(&src[y * pitch..y * pitch + rb]);
                                    }
                                } else {
                                    crate::remote::downscale_bgra_area(
                                        src,
                                        pitch,
                                        (src_w, src_h),
                                        (dst_w, dst_h),
                                        &mut self.last_bgra,
                                    );
                                }
                                self.last_w = dst_w as u16;
                                self.last_h = dst_h as u16;
                                self.last_stamp = crate::remote::next_picture_stamp();
                            }
                            self.context.Unmap(s_tex, 0);
                            Some(())
                        })();
                        let _ = self.dupl.ReleaseFrame();
                        if ok.is_some() && !self.last_bgra.is_empty() {
                            self.last_frame()
                        } else {
                            DxgiCaptureOutcome::Lost
                        }
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        if !self.last_bgra.is_empty() {
                            self.last_frame()
                        } else {
                            DxgiCaptureOutcome::Pending
                        }
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => DxgiCaptureOutcome::Lost,
                    Err(_) => DxgiCaptureOutcome::Lost,
                }
            }
        }
    }

    fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
        (u64::from(hi) << 32) | u64::from(lo)
    }

    /// Low-latency Windows Media Foundation H.264 Encoder MFT (`CLSID_MSH264EncoderMFT`) for
    /// student-side 1:1 remote view/control streams (Constrained Baseline, 0 B-frames, 8 Mbps CBR,
    /// 1 MB VBV buffer, balanced quality/speed).
    pub struct MfH264Encoder {
        mft: IMFTransform,
        codec_api: Option<ICodecAPI>,
        width: usize,
        height: usize,
        fps: u32,
        frame_idx: u64,
        mft_provides_samples: bool,
        out_buf_size: u32,
    }

    // SAFETY: Exclusively owned by the single remote capture thread.
    unsafe impl Send for MfH264Encoder {}

    impl MfH264Encoder {
        pub fn new(w: u16, h: u16, fps: u32) -> Option<Self> {
            let w_even = (w & !1) as u32;
            let h_even = (h & !1) as u32;
            if w_even < 64 || h_even < 64 {
                return None;
            }
            ensure_mf_started();
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;
                let codec_api: Option<ICodecAPI> = mft.cast().ok();
                let target_bps = 8_000_000u32;
                let gop_frames = fps.max(15).saturating_mul(6);
                let apply_ll = |api: &ICodecAPI| {
                    let v_true = VARIANT::from(true);
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                    let v_cbr = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &v_cbr);
                    let v_bps = VARIANT::from(target_bps);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v_bps);
                    let v_zero = VARIANT::from(0u32);
                    let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &v_zero);
                    let v_qvs = VARIANT::from(50u32);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &v_qvs);
                    let v_buf = VARIANT::from(1_000_000u32);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonBufferSize, &v_buf);
                    let v_gop = VARIANT::from(gop_frames);
                    let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &v_gop);
                };
                if let Some(api) = &codec_api {
                    apply_ll(api);
                }

                let out_type: IMFMediaType = MFCreateMediaType().ok()?;
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).ok()?;
                out_type.SetUINT32(&MF_MT_AVG_BITRATE, target_bps).ok()?;
                out_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .ok()?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w_even, h_even))
                    .ok()?;
                out_type
                    .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps.max(15), 1))
                    .ok()?;
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32);
                mft.SetOutputType(0, &out_type, 0).ok()?;

                let in_type: IMFMediaType = MFCreateMediaType().ok()?;
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).ok()?;
                in_type
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .ok()?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(w_even, h_even))
                    .ok()?;
                in_type
                    .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps.max(15), 1))
                    .ok()?;
                mft.SetInputType(0, &in_type, 0).ok()?;

                if let Some(api) = &codec_api {
                    apply_ll(api);
                }
                let out_info = mft.GetOutputStreamInfo(0).ok()?;
                let mft_provides_samples =
                    (out_info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)) != 0;
                let out_buf_size = out_info.cbSize.max(512 * 1024);
                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
                Some(Self {
                    mft,
                    codec_api,
                    width: w_even as usize,
                    height: h_even as usize,
                    fps: fps.max(15),
                    frame_idx: 0,
                    mft_provides_samples,
                    out_buf_size,
                })
            }
        }

        pub fn encode(
            &mut self,
            bgra: &[u8],
            src_w: usize,
            force_keyframe: bool,
            out_annex_b: &mut Vec<u8>,
        ) -> Option<bool> {
            out_annex_b.clear();
            if src_w < self.width || bgra.len() < src_w * self.height * 4 {
                return None;
            }
            let nv12_len = self.width * self.height * 3 / 2;
            unsafe {
                if force_keyframe && let Some(api) = &self.codec_api {
                    let v_one = VARIANT::from(1u32);
                    let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_one);
                }
                let buf: IMFMediaBuffer = MFCreateMemoryBuffer(nv12_len as u32).ok()?;
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                if buf.Lock(&mut dst_ptr, None, None).is_err() || dst_ptr.is_null() {
                    return None;
                }
                // SAFETY: the locked buffer holds the `nv12_len` bytes it was created with and
                // nothing else refers to it before `Unlock`.
                let nv12 = std::slice::from_raw_parts_mut(dst_ptr, nv12_len);
                let converted =
                    elab_stream::pixels::bgra_to_nv12(bgra, src_w * 4, self.width, self.height, nv12);
                let _ = buf.Unlock();
                if !converted {
                    return None;
                }
                buf.SetCurrentLength(nv12_len as u32).ok()?;

                let sample: IMFSample = MFCreateSample().ok()?;
                sample.AddBuffer(&buf).ok()?;
                let dur = 10_000_000i64 / i64::from(self.fps);
                let _ = sample.SetSampleTime((self.frame_idx as i64) * dur);
                let _ = sample.SetSampleDuration(dur);
                self.frame_idx = self.frame_idx.wrapping_add(1);

                if self.mft.ProcessInput(0, &sample, 0).is_err() {
                    let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    return None;
                }
                let mut is_kf = force_keyframe;
                for _ in 0..4 {
                    let mut out_sample: Option<IMFSample> = None;
                    if !self.mft_provides_samples {
                        let Ok(s) = MFCreateSample() else { break };
                        let Ok(ob) = MFCreateMemoryBuffer(self.out_buf_size) else { break };
                        if s.AddBuffer(&ob).is_err() {
                            break;
                        }
                        out_sample = Some(s);
                    }
                    let mut odb = MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(out_sample),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    };
                    let mut status = 0u32;
                    let hr = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
                    let returned_sample = std::mem::ManuallyDrop::into_inner(odb.pSample);
                    let _events = std::mem::ManuallyDrop::into_inner(odb.pEvents);
                    match hr {
                        Ok(()) => {
                            if let Some(s) = returned_sample {
                                if s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 {
                                    is_kf = true;
                                }
                                if let Ok(cbuf) = s.ConvertToContiguousBuffer() {
                                    let mut ptr: *mut u8 = std::ptr::null_mut();
                                    let mut len: u32 = 0;
                                    if cbuf.Lock(&mut ptr, None, Some(&mut len)).is_ok()
                                        && !ptr.is_null()
                                        && len > 0
                                    {
                                        out_annex_b.extend_from_slice(std::slice::from_raw_parts(
                                            ptr,
                                            len as usize,
                                        ));
                                        let _ = cbuf.Unlock();
                                    }
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => continue,
                        Err(_) => break,
                    }
                }
                if out_annex_b.is_empty() { None } else { Some(is_kf) }
            }
        }
    }
}
