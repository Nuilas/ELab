// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows Media Foundation H.264 Low-Latency Encoder MFT (`CLSID_CMSH264EncoderMFT`) for
//! teacher screen broadcast. Built exclusively on inbox Windows 10/11 Media Foundation COM APIs
//! via `windows 0.59` — zero external DLLs or FFmpeg dependencies.

use elab_server_core::broadcast::{EncodedVideoFrame, VideoEncoderFactory};
use elab_server_core::remote::RemoteH264DecoderFactory;

/// Creates a `VideoEncoderFactory` backed by Windows Media Foundation `CLSID_CMSH264EncoderMFT`.
#[cfg(windows)]
pub fn make_h264_encoder_factory() -> VideoEncoderFactory {
    std::sync::Arc::new(|w: u16, h: u16, fps: u32| {
        let mut enc = win_impl::EncoderLease::open(w, h, fps)?;
        Some(Box::new(move |bgra: &[u8], force_kf: bool, out: &mut EncodedVideoFrame| {
            enc.encode(bgra, force_kf, out)
        }))
    })
}

#[cfg(not(windows))]
pub fn make_h264_encoder_factory() -> VideoEncoderFactory {
    std::sync::Arc::new(|_, _, _| None)
}

/// Creates a `RemoteH264DecoderFactory` backed by Windows Media Foundation `CLSID_MSH264DecoderMFT`
/// for 1:1 remote view/control streams.
#[cfg(windows)]
pub fn make_h264_decoder_factory() -> RemoteH264DecoderFactory {
    std::sync::Arc::new(|w: u16, h: u16| {
        let mut dec = win_impl::MfH264Decoder::new(w, h)?;
        Some(Box::new(move |annex_b: &[u8], is_kf: bool, out_bgra: &mut Vec<u8>| {
            dec.decode(annex_b, is_kf, out_bgra)
        }))
    })
}

#[cfg(not(windows))]
pub fn make_h264_decoder_factory() -> RemoteH264DecoderFactory {
    std::sync::Arc::new(|_, _| None)
}

#[cfg(windows)]
mod win_impl {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, Once};
    use std::time::{Duration, Instant};

    use elab_server_core::broadcast::EncodedVideoFrame;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11CreateDevice, ID3D11Device, ID3D11Multithread,
    };
    use windows::Win32::Media::MediaFoundation::{
        CLSID_MSH264DecoderMFT, CLSID_MSH264EncoderMFT, CODECAPI_AVEncCommonBufferSize,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
        CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
        ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator,
        IMFMediaType, IMFSample, IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
        METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE, MF_E_NO_MORE_TYPES,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
        MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
        MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
        MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFMediaType_Video, MFSampleExtension_CleanPoint, MFSTARTUP_NOSOCKET, MFStartup,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
        MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncCommonRateControlMode_CBR,
        eAVEncH264VProfile_Base,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::Interface;

    static MF_INIT: Once = Once::new();

    fn ensure_mf_started() {
        MF_INIT.call_once(|| unsafe {
            // Parked encoders outlive the worker threads that created them, so the multithreaded
            // apartment has to stay alive for the whole process.
            let _ = CoIncrementMTAUsage();
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        });
    }

    /// Pause between two looks for a finished frame.
    const OUTPUT_POLL: Duration = Duration::from_micros(500);

    /// Longest wait for the output of the frame just handed over: three quarters of a frame.
    pub(super) fn output_wait(fps: u32) -> Duration {
        Duration::from_micros(750_000 / u64::from(fps.max(1)))
    }

    /// Whether to wait for the output. An encoder that is too slow for it would only hold back the
    /// previous picture, so after 8 misses in a row it is tried just once a second.
    pub(super) fn waits_for_output(late_outputs: u32, fps: u32) -> bool {
        late_outputs < 8 || late_outputs.is_multiple_of(fps.max(1))
    }

    fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
        (u64::from(hi) << 32) | u64::from(lo)
    }

    /// Hardware encoders of finished broadcasts, reused by the next one.
    ///
    /// They are never shut down: NVIDIA's `nvEncMFTH264x.dll` deletes its critical section in
    /// `IMFShutdown::Shutdown` and enters it again afterwards, which killed ELab with an access
    /// violation whenever a broadcast was stopped. The pool stays small, one entry per
    /// resolution/FPS pair in practice.
    static PARKED: Mutex<Vec<MfH264Encoder>> = Mutex::new(Vec::new());

    /// Set once a hardware encoder failed; the rest of the process then encodes in software, so
    /// failing encoders (which must be leaked, see [`PARKED`]) cannot pile up.
    static HARDWARE_BROKEN: AtomicBool = AtomicBool::new(false);

    /// Encoder of one broadcast; hardware goes back to [`PARKED`] when the broadcast ends.
    pub struct EncoderLease(Option<MfH264Encoder>);

    impl EncoderLease {
        pub fn open(w: u16, h: u16, fps: u32) -> Option<Self> {
            MfH264Encoder::new(w, h, fps).map(|e| Self(Some(e)))
        }

        pub fn encode(&mut self, bgra: &[u8], force_keyframe: bool, out: &mut EncodedVideoFrame) -> bool {
            self.0.as_mut().is_some_and(|e| e.encode(bgra, force_keyframe, out))
        }
    }

    impl Drop for EncoderLease {
        fn drop(&mut self) {
            let Some(mut enc) = self.0.take() else { return };
            // The synchronous Microsoft encoder is simply released.
            if !enc.is_hardware {
                return;
            }
            enc.discard_pending();
            match PARKED.lock() {
                Ok(mut parked) => parked.push(enc),
                Err(_) => std::mem::forget(enc),
            }
        }
    }

    /// Takes a parked encoder that still has a working GPU device behind it.
    fn take_parked(w: usize, h: usize, fps: u32) -> Option<MfH264Encoder> {
        let mut parked = PARKED.lock().ok()?;
        while let Some(i) = parked.iter().position(|e| (e.width, e.height, e.fps) == (w, h, fps)) {
            let enc = parked.swap_remove(i);
            // SAFETY: plain status query on a live device.
            let lost = enc
                ._d3d_device
                .as_ref()
                .is_some_and(|d| unsafe { d.GetDeviceRemovedReason().is_err() });
            if !lost {
                return Some(enc);
            }
            std::mem::forget(enc);
        }
        None
    }

    pub struct MfH264Encoder {
        mft: IMFTransform,
        codec_api: Option<ICodecAPI>,
        event_gen: Option<IMFMediaEventGenerator>,
        async_need_input: u32,
        is_hardware: bool,
        hw_stall_ticks: u32,
        _dxgi_mgr: Option<IMFDXGIDeviceManager>,
        _d3d_device: Option<ID3D11Device>,
        width: usize,
        height: usize,
        fps: u32,
        frame_idx: u64,
        /// Output older than this belongs to an earlier broadcast and is never sent.
        min_sample_time: i64,
        /// Sample time of the newest output.
        last_output_time: i64,
        /// Frames in a row whose output was not ready in time, see [`waits_for_output`].
        late_outputs: u32,
        mft_provides_samples: bool,
        out_buf_size: u32,
    }

    // SAFETY: `MfH264Encoder` is created and exclusively owned by the single broadcast blocking
    // worker task (never shared across threads concurrently). COM is initialized multithreaded.
    unsafe impl Send for MfH264Encoder {}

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

    fn configure_encoder_mft(
        mft: &IMFTransform,
        w_even: u32,
        h_even: u32,
        fps: u32,
    ) -> Option<(Option<ICodecAPI>, bool, u32)> {
        unsafe {
            let codec_api: Option<ICodecAPI> = mft.cast().ok();
            let target_bps = if fps >= 60 { 10_000_000u32 } else { 6_000_000u32 };
            let gop_frames = fps.max(15) * elab_server_core::broadcast::KEYFRAME_INTERVAL_SECS;
            let apply_low_latency = |api: &ICodecAPI| {
                let v_true = VARIANT::from(true);
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                let v_cbr = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
                let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &v_cbr);
                let v_bps = VARIANT::from(target_bps);
                let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v_bps);
                let v_zero = VARIANT::from(0u32);
                let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &v_zero);
                let _ = api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &v_zero);
                // Measured with NVENC and scrolling text: keyframes of ~300 KB instead of ~650 KB, which
                // is ~25 ms on a student's 100 Mbit/s port. 250 kbit and less blur the text visibly.
                let v_buf = VARIANT::from(400_000u32);
                let _ = api.SetValue(&CODECAPI_AVEncCommonBufferSize, &v_buf);
                let v_gop = VARIANT::from(gop_frames);
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &v_gop);
            };
            if let Some(api) = &codec_api {
                apply_low_latency(api);
            }

            // 1) Set H.264 Baseline output media type first (Baseline forbids B-frames &
            //    DPB reordering, eliminating multi-frame buffering latency in the decoder).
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

            // 2) Set NV12 input media type.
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

            // Re-apply ICodecAPI low-latency settings AFTER SetOutputType/SetInputType:
            // MFTs often reset internal VBV/lookahead defaults on SetOutputType.
            if let Some(api) = &codec_api {
                apply_low_latency(api);
            }

            let out_info = mft.GetOutputStreamInfo(0).ok()?;
            let mft_provides_samples =
                (out_info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)) != 0;
            let out_buf_size = out_info.cbSize.max(512 * 1024);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Some((codec_api, mft_provides_samples, out_buf_size))
        }
    }

    /// Tries to instantiate a GPU hardware H.264 encoder MFT (NVENC / QuickSync / AMF)
    /// via `MFTEnumEx(MFT_ENUM_FLAG_HARDWARE)`. Returns `None` on any error so callers fall
    /// back seamlessly to the synchronous software `CLSID_MSH264EncoderMFT`.
    fn try_new_hardware(w_even: u32, h_even: u32, fps: u32) -> Option<MfH264Encoder> {
        unsafe {
            let in_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            let out_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let mut pp_activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&in_info),
                Some(&out_info),
                &mut pp_activates,
                &mut count,
            )
            .ok()?;
            if pp_activates.is_null() || count == 0 {
                if !pp_activates.is_null() {
                    CoTaskMemFree(Some(pp_activates as *const _));
                }
                return None;
            }
            let mut chosen: Option<MfH264Encoder> = None;
            for i in 0..(count as usize) {
                let slot = pp_activates.add(i);
                let act = std::ptr::replace(slot, None);
                if chosen.is_some() {
                    continue;
                }
                let Some(act) = act else { continue };
                let Ok(mft) = act.ActivateObject::<IMFTransform>() else {
                    continue;
                };
                let mut is_async = false;
                if let Ok(attrs) = mft.GetAttributes() {
                    is_async = attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0;
                    if is_async {
                        let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                    }
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                let d3d = create_d3d11_dxgi_manager();
                if let Some((_, ref mgr)) = d3d {
                    let _ = mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize);
                }
                let event_gen = if is_async {
                    match mft.cast::<IMFMediaEventGenerator>() {
                        Ok(eg) => Some(eg),
                        Err(_) => {
                            let _ = act.ShutdownObject();
                            continue;
                        }
                    }
                } else {
                    None
                };
                let Some((codec_api, mft_provides_samples, out_buf_size)) =
                    configure_encoder_mft(&mft, w_even, h_even, fps)
                else {
                    let _ = act.ShutdownObject();
                    continue;
                };
                let (d3d_device, dxgi_mgr) = match d3d {
                    Some((d, m)) => (Some(d), Some(m)),
                    None => (None, None),
                };
                chosen = Some(MfH264Encoder {
                    mft,
                    codec_api,
                    event_gen,
                    async_need_input: 0,
                    is_hardware: true,
                    hw_stall_ticks: 0,
                    _dxgi_mgr: dxgi_mgr,
                    _d3d_device: d3d_device,
                    width: w_even as usize,
                    height: h_even as usize,
                    fps: fps.max(15),
                    frame_idx: 0,
                    min_sample_time: 0,
                    last_output_time: -1,
                    late_outputs: 0,
                    mft_provides_samples,
                    out_buf_size,
                });
            }
            CoTaskMemFree(Some(pp_activates as *const _));
            chosen
        }
    }

    impl MfH264Encoder {
        fn new_software(w_even: u32, h_even: u32, fps: u32) -> Option<Self> {
            unsafe {
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;
                let (codec_api, mft_provides_samples, out_buf_size) =
                    configure_encoder_mft(&mft, w_even, h_even, fps)?;
                Some(Self {
                    mft,
                    codec_api,
                    event_gen: None,
                    async_need_input: 0,
                    is_hardware: false,
                    hw_stall_ticks: 0,
                    _dxgi_mgr: None,
                    _d3d_device: None,
                    width: w_even as usize,
                    height: h_even as usize,
                    fps: fps.max(15),
                    frame_idx: 0,
                    min_sample_time: 0,
                    last_output_time: -1,
                    late_outputs: 0,
                    mft_provides_samples,
                    out_buf_size,
                })
            }
        }

        fn fallback_to_software(&mut self) -> bool {
            if !self.is_hardware {
                return false;
            }
            if let Some(sw) = Self::new_software(self.width as u32, self.height as u32, self.fps) {
                HARDWARE_BROKEN.store(true, Ordering::Relaxed);
                // Leaked on purpose: see `PARKED`.
                std::mem::forget(std::mem::replace(self, sw));
                true
            } else {
                false
            }
        }

        pub fn new(w: u16, h: u16, fps: u32) -> Option<Self> {
            let w_even = (w & !1) as u32;
            let h_even = (h & !1) as u32;
            if w_even < 64 || h_even < 64 {
                return None;
            }
            ensure_mf_started();
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if !HARDWARE_BROKEN.load(Ordering::Relaxed) {
                if let Some(parked) = take_parked(w_even as usize, h_even as usize, fps.max(15)) {
                    return Some(parked);
                }
                if let Some(hw) = try_new_hardware(w_even, h_even, fps) {
                    return Some(hw);
                }
            }
            Self::new_software(w_even, h_even, fps)
        }

        fn sample_duration(&self) -> i64 {
            10_000_000i64 / i64::from(self.fps)
        }

        /// Drops everything still queued so the next broadcast starts clean.
        fn discard_pending(&mut self) {
            // SAFETY: documented flush/restart messages and non-blocking event reads.
            unsafe {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                if let Some(eg) = &self.event_gen {
                    // Input requests from before the flush are void.
                    for _ in 0..64 {
                        if eg
                            .GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(MF_EVENT_FLAG_NO_WAIT.0))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                self.async_need_input = 0;
                self.hw_stall_ticks = 0;
                self.late_outputs = 0;
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            }
            self.min_sample_time = (self.frame_idx as i64) * self.sample_duration();
        }

        unsafe fn drain_one_output(&mut self, out: &mut EncodedVideoFrame) -> Result<bool, windows::core::HRESULT> {
            unsafe {
                let mut out_sample: Option<IMFSample> = None;
                if !self.mft_provides_samples {
                    let s = MFCreateSample().map_err(|e| e.code())?;
                    let ob = MFCreateMemoryBuffer(self.out_buf_size).map_err(|e| e.code())?;
                    s.AddBuffer(&ob).map_err(|e| e.code())?;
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
                            if let Ok(t) = s.GetSampleTime() {
                                if t < self.min_sample_time {
                                    return Ok(true);
                                }
                                self.last_output_time = t;
                            }
                            if s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 {
                                out.is_keyframe = true;
                            }
                            if let Ok(cbuf) = s.ConvertToContiguousBuffer() {
                                let mut ptr: *mut u8 = std::ptr::null_mut();
                                let mut len: u32 = 0;
                                if cbuf.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                                    if !ptr.is_null() && len > 0 {
                                        out.annex_b.extend_from_slice(std::slice::from_raw_parts(
                                            ptr,
                                            len as usize,
                                        ));
                                    }
                                    let _ = cbuf.Unlock();
                                }
                            }
                        }
                        Ok(true)
                    }
                    Err(e) => Err(e.code()),
                }
            }
        }

        pub fn encode(&mut self, bgra: &[u8], force_keyframe: bool, out: &mut EncodedVideoFrame) -> bool {
            out.annex_b.clear();
            out.is_keyframe = false;
            let expected = self.width * self.height * 4;
            if bgra.len() != expected {
                return false;
            }

            unsafe {
                if force_keyframe
                    && let Some(api) = &self.codec_api
                {
                    let v_one = VARIANT::from(1u32);
                    let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_one);
                }

                // Async hardware MFT: poll ready events first (non-blocking) to track input slots
                // and collect any already-finished access units.
                if let Some(eg) = self.event_gen.clone() {
                    let mut stream_change = false;
                    let mut event_err = false;
                    for _ in 0..8 {
                        match eg.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(MF_EVENT_FLAG_NO_WAIT.0)) {
                            Ok(ev) => {
                                let ty = ev.GetType().unwrap_or(0);
                                if ty == METransformNeedInput.0 as u32 {
                                    self.async_need_input = self.async_need_input.saturating_add(1);
                                } else if ty == METransformHaveOutput.0 as u32 {
                                    match self.drain_one_output(out) {
                                        Err(code) if code == MF_E_TRANSFORM_STREAM_CHANGE => {
                                            stream_change = true;
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                            Err(_) => {
                                event_err = true;
                                break;
                            }
                        }
                    }
                    if stream_change || event_err {
                        self.hw_stall_ticks = self.hw_stall_ticks.saturating_add(10);
                        if self.fallback_to_software() {
                            return self.encode(bgra, true, out);
                        }
                        return !out.annex_b.is_empty();
                    }
                    if self.async_need_input == 0 {
                        if !out.annex_b.is_empty() {
                            self.hw_stall_ticks = 0;
                            return true;
                        }
                        self.hw_stall_ticks = self.hw_stall_ticks.saturating_add(1);
                        if self.hw_stall_ticks >= 30 && self.fallback_to_software() {
                            return self.encode(bgra, true, out);
                        }
                        return false;
                    }
                }

                // Converted only now that the encoder takes a frame, straight into its buffer.
                let nv12_len = self.width * self.height * 3 / 2;
                let Ok(buf): Result<IMFMediaBuffer, _> = MFCreateMemoryBuffer(nv12_len as u32) else {
                    return false;
                };
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                if buf.Lock(&mut dst_ptr, None, None).is_err() || dst_ptr.is_null() {
                    return false;
                }
                // SAFETY: the locked buffer holds the `nv12_len` bytes it was created with and
                // nothing else refers to it before `Unlock`.
                let nv12 = std::slice::from_raw_parts_mut(dst_ptr, nv12_len);
                let converted =
                    elab_stream::pixels::bgra_to_nv12(bgra, self.width * 4, self.width, self.height, nv12);
                let _ = buf.Unlock();
                if !converted || buf.SetCurrentLength(nv12_len as u32).is_err() {
                    return false;
                }

                let Ok(sample): Result<IMFSample, _> = MFCreateSample() else {
                    return false;
                };
                if sample.AddBuffer(&buf).is_err() {
                    return false;
                }
                let dur = self.sample_duration();
                let sample_time = (self.frame_idx as i64) * dur;
                let _ = sample.SetSampleTime(sample_time);
                let _ = sample.SetSampleDuration(dur);
                self.frame_idx = self.frame_idx.wrapping_add(1);

                if self.mft.ProcessInput(0, &sample, 0).is_err() {
                    let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    if self.is_hardware {
                        self.hw_stall_ticks = self.hw_stall_ticks.saturating_add(5);
                        if self.hw_stall_ticks >= 10 && self.fallback_to_software() {
                            return self.encode(bgra, true, out);
                        }
                    }
                    return false;
                }

                if let Some(eg) = self.event_gen.clone() {
                    self.async_need_input = self.async_need_input.saturating_sub(1);
                    let mut stream_change = false;
                    let mut event_err = false;
                    // The output is usually ready within 5 ms. Collecting it on the next tick instead
                    // would show every picture one frame late.
                    let waits = waits_for_output(self.late_outputs, self.fps);
                    let deadline = Instant::now() + output_wait(self.fps);
                    while self.last_output_time < sample_time {
                        match eg.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(MF_EVENT_FLAG_NO_WAIT.0)) {
                            Ok(ev) => {
                                let ty = ev.GetType().unwrap_or(0);
                                if ty == METransformNeedInput.0 as u32 {
                                    self.async_need_input = self.async_need_input.saturating_add(1);
                                } else if ty == METransformHaveOutput.0 as u32 {
                                    match self.drain_one_output(out) {
                                        Err(code) if code == MF_E_TRANSFORM_STREAM_CHANGE => {
                                            stream_change = true;
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                                if !waits || Instant::now() >= deadline {
                                    break;
                                }
                                std::thread::sleep(OUTPUT_POLL);
                            }
                            Err(_) => {
                                event_err = true;
                                break;
                            }
                        }
                    }
                    self.late_outputs = if self.last_output_time >= sample_time {
                        0
                    } else {
                        self.late_outputs.saturating_add(1)
                    };
                    if !out.annex_b.is_empty() {
                        self.hw_stall_ticks = 0;
                        return true;
                    }
                    if stream_change || event_err {
                        if self.fallback_to_software() {
                            return self.encode(bgra, true, out);
                        }
                        return false;
                    }
                    self.hw_stall_ticks = self.hw_stall_ticks.saturating_add(1);
                    if self.hw_stall_ticks >= 30 && self.fallback_to_software() {
                        return self.encode(bgra, true, out);
                    }
                    return false;
                }

                // Synchronous MFT: drain any produced H.264 access units immediately.
                for _ in 0..4 {
                    match self.drain_one_output(out) {
                        Ok(_) => {}
                        Err(code) if code == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                        Err(code) if code == MF_E_TRANSFORM_STREAM_CHANGE => continue,
                        Err(_) => break,
                    }
                }
                if !out.annex_b.is_empty() {
                    self.hw_stall_ticks = 0;
                    true
                } else if self.is_hardware {
                    self.hw_stall_ticks = self.hw_stall_ticks.saturating_add(1);
                    if self.hw_stall_ticks >= 30 && self.fallback_to_software() {
                        self.encode(bgra, true, out)
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        }
    }

    fn unpack_u32_pair(v: u64) -> (u32, u32) {
        ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
    }

    fn nv12_to_bgra(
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
        }
        true
    }

    pub struct MfH264Decoder {
        mft: IMFTransform,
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
    }

    // SAFETY: Exclusively owned by its single `RemoteSession` under the sessions mutex.
    unsafe impl Send for MfH264Decoder {}

    impl MfH264Decoder {
        pub fn new(expected_w: u16, expected_h: u16) -> Option<Self> {
            ensure_mf_started();
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let mft: IMFTransform =
                    CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;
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
                    let _ = in_type
                        .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(u32::from(expected_w), u32::from(expected_h)));
                }
                mft.SetInputType(0, &in_type, 0).ok()?;
                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                if let Ok(api) = mft.cast::<ICodecAPI>() {
                    let v_true = VARIANT::from(true);
                    let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                }
                let mut dec = Self {
                    mft,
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
                };
                let _ = dec.configure_nv12_output();
                let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
                Some(dec)
            }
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
                let dur = 333_333i64;
                let _ = sample.SetSampleTime(self.sample_idx * dur);
                let _ = sample.SetSampleDuration(dur);
                self.sample_idx = self.sample_idx.wrapping_add(1);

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
                    let hr = self.mft.ProcessOutput(0, std::slice::from_mut(&mut odb), &mut status);
                    let returned_sample = std::mem::ManuallyDrop::into_inner(odb.pSample);
                    let _events = std::mem::ManuallyDrop::into_inner(odb.pEvents);
                    match hr {
                        Ok(()) => {
                            if let Some(s) = returned_sample
                                && let Ok(cbuf) = s.ConvertToContiguousBuffer()
                            {
                                let mut ptr: *mut u8 = std::ptr::null_mut();
                                let mut len: u32 = 0;
                                if cbuf.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                                    if !ptr.is_null() && len > 0 {
                                        let slice = std::slice::from_raw_parts(ptr, len as usize);
                                        if nv12_to_bgra(
                                            slice,
                                            self.stride,
                                            self.coded_h,
                                            self.display_w,
                                            self.display_h,
                                            out_bgra,
                                        ) {
                                            decoded_dims = Some((self.display_w as u16, self.display_h as u16));
                                        }
                                    }
                                    let _ = cbuf.Unlock();
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            if !self.configure_nv12_output() {
                                break;
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                        Err(_) => break,
                    }
                }
                decoded_dims
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::win_impl::{output_wait, waits_for_output};

    #[test]
    fn slow_encoder_is_waited_for_only_once_a_second() {
        assert!((0..8).all(|late| waits_for_output(late, 60)));
        let later: Vec<u32> = (8..200).filter(|&late| waits_for_output(late, 60)).collect();
        assert_eq!(later, [60, 120, 180]);
        // The wait has to leave time for capturing and sending within the same frame.
        assert_eq!(output_wait(60).as_micros(), 12_500);
        assert_eq!(output_wait(30).as_micros(), 25_000);
    }
}
