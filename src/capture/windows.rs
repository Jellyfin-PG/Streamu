use super::{AudioCapturer, EncodedAudioFrame, EncodedVideoFrame, VideoCapturer};
use anyhow::Result;
use audiopus::{
    Application as OpusApp, Channels as OpusChannels, SampleRate as OpusSampleRate,
    coder::Encoder as OpusEncoder,
};
use bytes::Bytes;
use openh264::encoder::Encoder;
use openh264::formats::YUVBuffer;
use std::collections::HashSet;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0};
use windows::Win32::System::Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};
use windows::core::{BOOL, Interface, implement};

pub fn detect_encoders() -> Vec<String> {
    vec![
        "openh264".to_string(),
        "nvenc".to_string(),
        "amf".to_string(),
        "qsv".to_string(),
    ]
}

fn collect_process_tree_pids(root_pid: u32) -> HashSet<u32> {
    let mut pids = HashSet::new();
    pids.insert(root_pid);

    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entries = Vec::new();
            let mut pe = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut pe).is_ok() {
                loop {
                    entries.push((pe.th32ProcessID, pe.th32ParentProcessID));
                    if Process32NextW(snap, &mut pe).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);

            let mut added = true;
            while added {
                added = false;
                for &(pid, ppid) in &entries {
                    if pids.contains(&ppid) && pids.insert(pid) {
                        added = true;
                    }
                }
            }
        }
    }
    pids
}

struct FindWindowCtx {
    pids: HashSet<u32>,
    best_hwnd: HWND,
    best_area: i64,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut FindWindowCtx) };
    let mut win_pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
        if ctx.pids.contains(&win_pid)
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
        {
            let mut rect = RECT::default();
            if GetClientRect(hwnd, &mut rect).is_ok() {
                let w = (rect.right - rect.left).max(0) as i64;
                let h = (rect.bottom - rect.top).max(0) as i64;
                let area = w * h;
                if w >= 64 && h >= 64 && area > ctx.best_area {
                    ctx.best_area = area;
                    ctx.best_hwnd = hwnd;
                }
            }
        }
    }
    BOOL(1)
}

fn find_window_for_pid(root_pid: u32) -> Option<HWND> {
    let mut ctx = FindWindowCtx {
        pids: collect_process_tree_pids(root_pid),
        best_hwnd: HWND::default(),
        best_area: 0,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_windows_cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    if ctx.best_hwnd.0.is_null() {
        None
    } else {
        Some(ctx.best_hwnd)
    }
}

fn bgra_to_i420(bgra: &[u8], width: usize, height: usize, yuv_out: &mut Vec<u8>) {
    let y_size = width * height;
    let uv_size = (width / 2) * (height / 2);
    yuv_out.resize(y_size + uv_size * 2, 0);
    let (y_plane, uv_planes) = yuv_out.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);

    for row in 0..height {
        let row_off = row * width * 4;
        let y_row = row * width;
        for col in 0..width {
            let px = row_off + col * 4;
            let b = bgra[px] as i32;
            let g = bgra[px + 1] as i32;
            let r = bgra[px + 2] as i32;
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[y_row + col] = y.clamp(0, 255) as u8;

            if (row & 1) == 0 && (col & 1) == 0 {
                let uv_idx = (row / 2) * (width / 2) + (col / 2);
                let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                u_plane[uv_idx] = u.clamp(0, 255) as u8;
                v_plane[uv_idx] = v.clamp(0, 255) as u8;
            }
        }
    }
}

/// Captures a specific instance's HWND using PrintWindow(PW_RENDERFULLCONTENT)
/// so occluded/background game windows are captured without browser UI bleed.
pub struct WindowsVideoCapturer {
    running: Arc<AtomicBool>,
    keyframe_req: Arc<AtomicBool>,
}

impl WindowsVideoCapturer {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            keyframe_req: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl VideoCapturer for WindowsVideoCapturer {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedVideoFrame>) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        let running = Arc::clone(&self.running);
        let keyframe_req = Arc::clone(&self.keyframe_req);

        thread::Builder::new()
            .name(format!("streamu-vid-{pid}"))
            .spawn(move || {
                let mut encoder = match Encoder::new() {
                    Ok(enc) => enc,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to initialize OpenH264 encoder");
                        return;
                    }
                };

                let frame_interval = Duration::from_millis(16);
                let mut bgra_buf: Vec<u8> = Vec::new();
                let mut yuv_buf: Vec<u8> = Vec::new();
                let mut last_w = 0usize;
                let mut last_h = 0usize;

                while running.load(Ordering::SeqCst) {
                    let tick_start = Instant::now();
                    if let Some(hwnd) = find_window_for_pid(pid) {
                        let mut rect = RECT::default();
                        if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
                            let raw_w = (rect.right - rect.left).max(0) as usize;
                            let raw_h = (rect.bottom - rect.top).max(0) as usize;
                            let w = raw_w & !1;
                            let h = raw_h & !1;

                            if w >= 64 && h >= 64 {
                                if w != last_w || h != last_h {
                                    last_w = w;
                                    last_h = h;
                                    bgra_buf.resize(w * h * 4, 0);
                                    keyframe_req.store(true, Ordering::SeqCst);
                                    info!(pid, w, h, "Streamu attached to game HWND");
                                }

                                unsafe {
                                    let hdc_win = GetDC(Some(hwnd));
                                    let hdc_mem = CreateCompatibleDC(Some(hdc_win));
                                    let hbm = CreateCompatibleBitmap(hdc_win, w as i32, h as i32);
                                    let old = SelectObject(hdc_mem, hbm.into());

                                    // 0x1 = PW_CLIENTONLY, 0x2 = PW_RENDERFULLCONTENT
                                    let _ = PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(3));

                                    let mut bmi = BITMAPINFO {
                                        bmiHeader: BITMAPINFOHEADER {
                                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                            biWidth: w as i32,
                                            biHeight: -(h as i32),
                                            biPlanes: 1,
                                            biBitCount: 32,
                                            biCompression: BI_RGB.0,
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    };

                                    GetDIBits(
                                        hdc_mem,
                                        hbm,
                                        0,
                                        h as u32,
                                        Some(bgra_buf.as_mut_ptr() as *mut _),
                                        &mut bmi,
                                        DIB_RGB_COLORS,
                                    );

                                    SelectObject(hdc_mem, old);
                                    let _ = DeleteObject(hbm.into());
                                    let _ = DeleteDC(hdc_mem);
                                    ReleaseDC(Some(hwnd), hdc_win);
                                }

                                bgra_to_i420(&bgra_buf, w, h, &mut yuv_buf);
                                if keyframe_req.swap(false, Ordering::SeqCst) {
                                    encoder.force_intra_frame();
                                }

                                let yuv = YUVBuffer::from_vec(yuv_buf.clone(), w, h);
                                match encoder.encode(&yuv) {
                                    Ok(bitstream) => {
                                        let bytes = bitstream.to_vec();
                                        if !bytes.is_empty() {
                                            let frame = EncodedVideoFrame {
                                                data: Bytes::from(bytes),
                                                duration_ms: 16,
                                                is_keyframe: false,
                                            };
                                            if tx.blocking_send(frame).is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        debug!(pid, error = %err, "OpenH264 encode frame skipped");
                                    }
                                }
                            }
                        }
                    }

                    let elapsed = tick_start.elapsed();
                    if elapsed < frame_interval {
                        thread::sleep(frame_interval - elapsed);
                    }
                }
                info!(pid, "WindowsVideoCapturer stopped");
            })?;

        info!(pid, "WindowsVideoCapturer started (PrintWindow + OpenH264)");
        Ok(())
    }

    fn request_keyframe(&mut self) {
        self.keyframe_req.store(true, Ordering::SeqCst);
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct AudioActivationHandler {
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for AudioActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        _activateoperation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let (lock, cvar) = &*self.done;
        if let Ok(mut ready) = lock.lock() {
            *ready = true;
            cvar.notify_all();
        }
        Ok(())
    }
}

/// Windows Process Audio Loopback capturer (`PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`)
/// isolating audio strictly to the target process tree (zero browser echo).
pub struct WindowsAudioCapturer {
    running: Arc<AtomicBool>,
}

impl WindowsAudioCapturer {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl AudioCapturer for WindowsAudioCapturer {
    fn start(&mut self, pid: u32, tx: mpsc::Sender<EncodedAudioFrame>) -> Result<()> {
        self.running.store(true, Ordering::SeqCst);
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name(format!("streamu-aud-{pid}"))
            .spawn(move || {
                let opus = match OpusEncoder::new(
                    OpusSampleRate::Hz48000,
                    OpusChannels::Stereo,
                    OpusApp::LowDelay,
                ) {
                    Ok(enc) => enc,
                    Err(err) => {
                        warn!(pid, error = %err, "Failed to initialize Opus encoder");
                        return;
                    }
                };

                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

                    let mut act_params = AUDIOCLIENT_ACTIVATION_PARAMS {
                        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
                        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                                TargetProcessId: pid,
                                ProcessLoopbackMode:
                                    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                            },
                        },
                    };

                    let mut prop = PROPVARIANT {
                        Anonymous: PROPVARIANT_0 {
                            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                                vt: VT_BLOB,
                                wReserved1: 0,
                                wReserved2: 0,
                                wReserved3: 0,
                                Anonymous: windows::Win32::System::Com::StructuredStorage::PROPVARIANT_0_0_0 {
                                    blob: BLOB {
                                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>()
                                            as u32,
                                        pBlobData: &mut act_params as *mut _ as *mut u8,
                                    },
                                },
                            }),
                        },
                    };

                    let done = Arc::new((Mutex::new(false), Condvar::new()));
                    let handler: IActivateAudioInterfaceCompletionHandler =
                        AudioActivationHandler {
                            done: Arc::clone(&done),
                        }
                        .into();

                    let op = match ActivateAudioInterfaceAsync(
                        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                        &IAudioClient::IID,
                        Some(&prop as *const _),
                        &handler,
                    ) {
                        Ok(o) => o,
                        Err(err) => {
                            warn!(pid, error = %err, "ActivateAudioInterfaceAsync failed");
                            let _ = &mut prop;
                            CoUninitialize();
                            return;
                        }
                    };

                    {
                        let (lock, cvar) = &*done;
                        if let Ok(mut ready) = lock.lock() {
                            while !*ready {
                                ready = match cvar.wait_timeout(ready, Duration::from_secs(5)) {
                                    Ok((guard, res)) if !res.timed_out() => guard,
                                    _ => break,
                                };
                            }
                        }
                    }

                    let mut activate_hr = windows::core::HRESULT(0);
                    let mut activated_unk = None;
                    if let Err(err) = op.GetActivateResult(&mut activate_hr, &mut activated_unk) {
                        warn!(pid, error = %err, "GetActivateResult failed");
                        CoUninitialize();
                        return;
                    }
                    if activate_hr.is_err() {
                        warn!(pid, ?activate_hr, "Process loopback activation HRESULT failed");
                        CoUninitialize();
                        return;
                    }

                    let audio_client: IAudioClient = match activated_unk.and_then(|u| u.cast().ok())
                    {
                        Some(c) => c,
                        None => {
                            warn!(pid, "Activated interface is not IAudioClient");
                            CoUninitialize();
                            return;
                        }
                    };

                    // Process loopback supports 48kHz stereo 32-bit IEEE float directly
                    let wfx = WAVEFORMATEX {
                        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                        nChannels: 2,
                        nSamplesPerSec: 48000,
                        nAvgBytesPerSec: 48000 * 2 * 4,
                        nBlockAlign: 8,
                        wBitsPerSample: 32,
                        cbSize: 0,
                    };

                    if let Err(err) = audio_client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        1_000_000,
                        0,
                        &wfx,
                        None,
                    ) {
                        warn!(pid, error = %err, "IAudioClient::Initialize process loopback failed");
                        CoUninitialize();
                        return;
                    }

                    let capture_client: IAudioCaptureClient = match audio_client.GetService() {
                        Ok(c) => c,
                        Err(err) => {
                            warn!(pid, error = %err, "GetService<IAudioCaptureClient> failed");
                            CoUninitialize();
                            return;
                        }
                    };

                    if let Err(err) = audio_client.Start() {
                        warn!(pid, error = %err, "IAudioClient::Start failed");
                        CoUninitialize();
                        return;
                    }

                    info!(
                        pid,
                        "WindowsAudioCapturer started (Process Audio Loopback + Opus)"
                    );

                    const OPUS_FRAME_SAMPLES: usize = 960 * 2;
                    let mut pcm_accum: Vec<f32> = Vec::with_capacity(OPUS_FRAME_SAMPLES * 2);
                    let mut opus_out = vec![0u8; 4000];

                    while running.load(Ordering::SeqCst) {
                        let mut packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
                        if packet_len == 0 {
                            thread::sleep(Duration::from_millis(5));
                            continue;
                        }

                        while packet_len > 0 && running.load(Ordering::SeqCst) {
                            let mut data_ptr: *mut u8 = std::ptr::null_mut();
                            let mut num_frames: u32 = 0;
                            let mut flags: u32 = 0;

                            if capture_client
                                .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                                .is_err()
                            {
                                break;
                            }

                            let frames = num_frames as usize;
                            if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0
                                || data_ptr.is_null()
                            {
                                pcm_accum.extend(std::iter::repeat_n(0.0f32, frames * 2));
                            } else {
                                let slice = std::slice::from_raw_parts(
                                    data_ptr as *const f32,
                                    frames * 2,
                                );
                                pcm_accum.extend_from_slice(slice);
                            }

                            let _ = capture_client.ReleaseBuffer(num_frames);

                            while pcm_accum.len() >= OPUS_FRAME_SAMPLES {
                                let chunk: Vec<f32> =
                                    pcm_accum.drain(..OPUS_FRAME_SAMPLES).collect();
                                if let Ok(len) = opus.encode_float(&chunk, &mut opus_out) {
                                    let frame = EncodedAudioFrame {
                                        data: Bytes::copy_from_slice(&opus_out[..len]),
                                        duration_ms: 20,
                                    };
                                    if tx.blocking_send(frame).is_err() {
                                        running.store(false, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }

                            packet_len = capture_client.GetNextPacketSize().unwrap_or(0);
                        }
                    }

                    let _ = audio_client.Stop();
                    CoUninitialize();
                }
                info!(pid, "WindowsAudioCapturer stopped");
            })?;

        Ok(())
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
