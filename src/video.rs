//! Oyun akisi: DXGI Desktop Duplication -> GPU'da BGRA->NV12 + olcekleme ->
//! donanim H.264 kodlayici (Media Foundation). Goruntu kodlanana kadar GPU
//! belleginden hic cikmaz; CPU'ya yalnizca sikistirilmis veri iner.

use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Once;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::Sender;
use windows::core::{Interface, GUID, VARIANT};
use windows::Win32::Foundation::{BOOL, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::capture::{outputs, Mon, Out, Shared};

type WinResult<T> = windows::core::Result<T>;

pub enum Fail {
    /// Donanim kodlayici kurulamadi: JPEG moduna donulmeli.
    Encoder(String),
    /// Ekran yakalama gecici olarak koptu (kilit ekrani, mod degisimi): yeniden dene.
    Capture(String),
}

static MF_INIT: Once = Once::new();

const RING: usize = 8;

struct Encoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    need_input: u32,
    provides_samples: bool,
    out_buf_size: u32,
    seq_header: Vec<u8>,
    name: String,
}

unsafe fn set_codec(codec: &ICodecAPI, key: &GUID, v: VARIANT) -> bool {
    codec.SetValue(key, &v).is_ok()
}

unsafe fn media_type(subtype: &GUID, w: u32, h: u32, fps: u32) -> WinResult<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
    t.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    // BT.709, sinirli aralik (16-235): cozucu renkleri dogru yorumlasin.
    let _ = t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
    let _ = t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
    let _ = t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
    let _ = t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
    Ok(t)
}

impl Encoder {
    unsafe fn new(device: &ID3D11Device, w: u32, h: u32, fps: u32, kbps: u32) -> Result<Encoder, String> {
        let in_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&in_info),
            Some(&out_info),
            &mut acts,
            &mut n,
        )
        .map_err(|e| e.message().to_string())?;
        let mut candidates: Vec<IMFActivate> = Vec::new();
        if !acts.is_null() {
            for i in 0..n as usize {
                if let Some(a) = (*acts.add(i)).take() {
                    candidates.push(a);
                }
            }
            CoTaskMemFree(Some(acts as *const _));
        }
        if candidates.is_empty() {
            return Err("Bu bilgisayarda donanim H.264 kodlayicisi bulunamadi".into());
        }
        let mut last = String::new();
        for act in candidates {
            match Self::setup(&act, device, w, h, fps, kbps) {
                Ok(e) => return Ok(e),
                Err(e) => {
                    last = e.message().to_string();
                    let _ = act.ShutdownObject();
                }
            }
        }
        Err(format!("Donanim kodlayici baslatilamadi: {last}"))
    }

    unsafe fn setup(act: &IMFActivate, device: &ID3D11Device, w: u32, h: u32, fps: u32, kbps: u32) -> WinResult<Encoder> {
        let mut name = String::new();
        let mut pw = windows::core::PWSTR::null();
        let mut len = 0u32;
        if act.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len).is_ok() && !pw.is_null() {
            name = pw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pw.0 as *const _));
        }

        let transform: IMFTransform = act.ActivateObject()?;
        let attrs = transform.GetAttributes()?;
        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

        // Kodlayiciya ayni D3D11 aygitini ver: dokular kopyalanmadan kodlanir.
        let mut token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.unwrap();
        mgr.ResetDevice(device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;

        let codec: Option<ICodecAPI> = transform.cast().ok();
        let bitrate = kbps.saturating_mul(1000);
        let apply = |c: &ICodecAPI| {
            // Dusuk gecikme: B-kare yok, tampon yok, kare geldigi an cikar.
            set_codec(c, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            if !set_codec(c, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_LowDelayVBR.0 as u32)) {
                set_codec(c, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
            }
            set_codec(c, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate));
            set_codec(c, &CODECAPI_AVEncCommonMaxBitRate, VARIANT::from(bitrate + bitrate / 4));
            set_codec(c, &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            // TCP uzerinde kayip olmaz; seyrek anahtar kare = daha az bit rate sicramasi.
            set_codec(c, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(fps * 20));
            set_codec(c, &CODECAPI_AVEncH264CABACEnable, VARIANT::from(true));
        };
        if let Some(c) = codec.as_ref() {
            apply(c);
        }

        let out_type = media_type(&MFVideoFormat_H264, w, h, fps)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        transform.SetOutputType(0, &out_type, 0)?;
        let in_type = media_type(&MFVideoFormat_NV12, w, h, fps)?;
        transform.SetInputType(0, &in_type, 0)?;
        if let Some(c) = codec.as_ref() {
            apply(c);
        }

        let info = transform.GetOutputStreamInfo(0)?;
        let provides_samples = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
            != 0;

        let events: IMFMediaEventGenerator = transform.cast()?;
        transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

        Ok(Encoder {
            transform,
            events,
            codec,
            need_input: 0,
            provides_samples,
            out_buf_size: info.cbSize.max(2 * 1024 * 1024),
            seq_header: Vec::new(),
            name,
        })
    }

    /// Kodlayici olaylarini bekletmeden bosaltir; hazir paketleri `out` icine koyar.
    unsafe fn pump(&mut self, out: &mut Vec<Vec<u8>>) -> WinResult<()> {
        loop {
            let ev = match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e),
            };
            let ty = ev.GetType()?;
            if ty == METransformNeedInput.0 as u32 {
                self.need_input += 1;
            } else if ty == METransformHaveOutput.0 as u32 {
                self.output(out)?;
            }
        }
    }

    unsafe fn output(&mut self, out: &mut Vec<Vec<u8>>) -> WinResult<()> {
        let mut buf = MFT_OUTPUT_DATA_BUFFER::default();
        if !self.provides_samples {
            let s = MFCreateSample()?;
            let b = MFCreateMemoryBuffer(self.out_buf_size)?;
            s.AddBuffer(&b)?;
            buf.pSample = ManuallyDrop::new(Some(s));
        }
        let mut status = 0u32;
        let r = self.transform.ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status);
        let sample = ManuallyDrop::take(&mut buf.pSample);
        let _events = ManuallyDrop::take(&mut buf.pEvents);
        match r {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                let t = self.transform.GetOutputAvailableType(0, 0)?;
                self.transform.SetOutputType(0, &t, 0)?;
                self.seq_header.clear();
                return Ok(());
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
            Err(e) => return Err(e),
        }
        if let Some(s) = sample {
            let b = s.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            b.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize);
            let (key, has_sps) = scan_nals(data);
            let mut pkt = Vec::with_capacity(data.len() + 2 + 64);
            pkt.push(4u8);
            pkt.push(key as u8);
            if key && !has_sps {
                if self.seq_header.is_empty() {
                    if let Ok(t) = self.transform.GetOutputCurrentType(0) {
                        if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                            let mut h = vec![0u8; n as usize];
                            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut h, None).is_ok() {
                                self.seq_header = h;
                            }
                        }
                    }
                }
                pkt.extend_from_slice(&self.seq_header);
            }
            pkt.extend_from_slice(data);
            let _ = b.Unlock();
            out.push(pkt);
        }
        Ok(())
    }

    unsafe fn input(&mut self, tex: &ID3D11Texture2D, time: i64, dur: i64, force_key: bool) -> WinResult<()> {
        if force_key {
            if let Some(c) = self.codec.as_ref() {
                set_codec(c, &CODECAPI_AVEncVideoForceKeyFrame, VARIANT::from(1u32));
            }
        }
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, BOOL(0))?;
        if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
            if let Ok(len) = b2.GetContiguousLength() {
                let _ = buffer.SetCurrentLength(len);
            }
        }
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(dur)?;
        self.transform.ProcessInput(0, &sample, 0)?;
        self.need_input = self.need_input.saturating_sub(1);
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

/// Paketin basindaki NAL birimlerine bakar: (anahtar kare mi, SPS var mi).
fn scan_nals(data: &[u8]) -> (bool, bool) {
    let lim = data.len().min(4096);
    let (mut key, mut sps) = (false, false);
    let mut i = 0;
    while i + 3 < lim {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            match data[i + 3] & 0x1F {
                5 => {
                    key = true;
                    break;
                }
                7 => sps = true,
                1 => break,
                _ => {}
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    (key, sps)
}

struct Pipeline {
    ctx: ID3D11DeviceContext,
    vctx: ID3D11VideoContext,
    dup: IDXGIOutputDuplication,
    latest: ID3D11Texture2D,
    processor: ID3D11VideoProcessor,
    input_view: ID3D11VideoProcessorInputView,
    ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    ring_pos: usize,
    enc: Encoder,
    mon: Mon,
    out_w: u32,
    out_h: u32,
}

unsafe fn build(mon_index: usize, fps: u32, kbps: u32, max_h: u32) -> Result<(Pipeline, Vec<Mon>, usize), Fail> {
    let cap = |e: windows::core::Error| Fail::Capture(e.message().to_string());
    let enc_err = |e: windows::core::Error| Fail::Encoder(e.message().to_string());

    let outs = outputs().map_err(cap)?;
    if outs.is_empty() {
        return Err(Fail::Capture("Monitor bulunamadi".into()));
    }
    let mons: Vec<Mon> = outs.iter().map(|o| o.2.clone()).collect();
    let index = mon_index.min(outs.len() - 1);
    let (adapter, output, mon) = outs.into_iter().nth(index).unwrap();

    let mut device = None;
    let mut ctx = None;
    D3D11CreateDevice(
        &adapter,
        D3D_DRIVER_TYPE_UNKNOWN,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut ctx),
    )
    .map_err(enc_err)?;
    let device: ID3D11Device = device.unwrap();
    let ctx: ID3D11DeviceContext = ctx.unwrap();
    if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(BOOL(1));
    }

    let output1: IDXGIOutput1 = output.cast().map_err(cap)?;
    let dup = output1.DuplicateOutput(&device).map_err(cap)?;
    let dd = dup.GetDesc();
    let (sw, sh) = (dd.ModeDesc.Width, dd.ModeDesc.Height);
    if sw == 0 || sh == 0 {
        return Err(Fail::Capture("Gecersiz ekran boyutu".into()));
    }
    // Hedef yukseklige sigdir (en-boy orani korunur, boyutlar cift sayi olmali).
    let scale = (max_h as f64 / sh as f64).min(1.0);
    let out_w = (((sw as f64 * scale).round() as u32) & !1).max(2);
    let out_h = (((sh as f64 * scale).round() as u32) & !1).max(2);

    let mut tdesc = D3D11_TEXTURE2D_DESC {
        Width: sw,
        Height: sh,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut latest = None;
    device.CreateTexture2D(&tdesc, None, Some(&mut latest)).map_err(enc_err)?;
    let latest: ID3D11Texture2D = latest.unwrap();

    let vdev: ID3D11VideoDevice = device.cast().map_err(enc_err)?;
    let vctx: ID3D11VideoContext = ctx.cast().map_err(enc_err)?;
    let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
    let cdesc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: rate,
        InputWidth: sw,
        InputHeight: sh,
        OutputFrameRate: rate,
        OutputWidth: out_w,
        OutputHeight: out_h,
        Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
    };
    let en = vdev.CreateVideoProcessorEnumerator(&cdesc).map_err(enc_err)?;
    let processor = vdev.CreateVideoProcessor(&en, 0).map_err(enc_err)?;
    // Giris: tam aralik RGB. Cikis: BT.709 sinirli aralik YCbCr.
    let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) };
    vctx.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
    vctx.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
    vctx.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    // Surucunun "goruntu iyilestirme" islemlerini kapat: kare birebir kalsin.
    vctx.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, BOOL(0));

    let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
        },
    };
    let mut iv = None;
    vdev.CreateVideoProcessorInputView(&latest, &en, &ivd, Some(&mut iv)).map_err(enc_err)?;
    let input_view = iv.unwrap();

    tdesc.Width = out_w;
    tdesc.Height = out_h;
    tdesc.Format = DXGI_FORMAT_NV12;
    tdesc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
    let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    let mut ring = Vec::with_capacity(RING);
    for _ in 0..RING {
        let mut t = None;
        device.CreateTexture2D(&tdesc, None, Some(&mut t)).map_err(enc_err)?;
        let t: ID3D11Texture2D = t.unwrap();
        let mut ov = None;
        vdev.CreateVideoProcessorOutputView(&t, &en, &ovd, Some(&mut ov)).map_err(enc_err)?;
        ring.push((t, ov.unwrap()));
    }

    let enc = Encoder::new(&device, out_w, out_h, fps, kbps).map_err(Fail::Encoder)?;

    Ok((
        Pipeline { ctx, vctx, dup, latest, processor, input_view, ring, ring_pos: 0, enc, mon, out_w, out_h },
        mons,
        index,
    ))
}

impl Pipeline {
    /// Yeni kare icin en fazla `ms` bekler; goruntu degistiyse true.
    unsafe fn acquire(&mut self, ms: u32, have_image: bool) -> WinResult<bool> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        match self.dup.AcquireNextFrame(ms, &mut info, &mut res) {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            Err(e) => return Err(e),
        }
        let mut changed = false;
        if info.LastPresentTime != 0 || !have_image {
            if let Some(r) = res.as_ref() {
                if let Ok(tex) = r.cast::<ID3D11Texture2D>() {
                    self.ctx.CopyResource(&self.latest, &tex);
                    changed = info.LastPresentTime != 0;
                }
            }
        }
        drop(res);
        let _ = self.dup.ReleaseFrame();
        Ok(changed)
    }

    /// Son kareyi NV12'ye cevirip kodlayiciya verir.
    unsafe fn submit(&mut self, time: i64, dur: i64, key: bool) -> WinResult<()> {
        let (tex, ov) = &self.ring[self.ring_pos];
        self.ring_pos = (self.ring_pos + 1) % RING;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: BOOL(1),
            pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
            ..Default::default()
        };
        let r = self.vctx.VideoProcessorBlt(&self.processor, ov, 0, std::slice::from_ref(&stream));
        ManuallyDrop::drop(&mut stream.pInputSurface);
        r?;
        self.enc.input(tex, time, dur, key)
    }
}

/// Bir H.264 akis oturumu. Ayar degisince ya da akis kapaninca Ok ile doner.
pub fn session(shared: &Shared, tx: &Sender<Out>) -> Result<(), Fail> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MF_INIT.call_once(|| {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        });
    }
    let mon_index = shared.mon.load(Relaxed);
    let fps = shared.fps.load(Relaxed).clamp(15, 240);
    let kbps = shared.kbps.load(Relaxed).clamp(1000, 150_000);
    let max_h = shared.maxh.load(Relaxed).clamp(360, 4320);
    let cfg = (mon_index, fps, kbps, max_h);

    let (mut p, mons, index) = unsafe { build(mon_index, fps, kbps, max_h)? };
    shared.sent.store(0, Relaxed);
    shared.acked.store(0, Relaxed);
    shared.keyreq.store(false, Relaxed);
    let meta = serde_json::json!({
        "t": "meta", "codec": "h264", "mon": index, "w": p.mon.w, "h": p.mon.h,
        "vw": p.out_w, "vh": p.out_h, "fps": fps, "kbps": kbps, "enc": p.enc.name, "mons": mons
    });
    if tx.blocking_send(Out::Text(meta.to_string())).is_err() {
        return Ok(());
    }

    let debug = std::env::var_os("UK_DEBUG").is_some();
    // Test icin: ekran degismese de her kare araliginda kodla.
    let force = std::env::var_os("UK_FORCE").is_some();
    let interval = Duration::from_nanos(1_000_000_000 / fps as u64);
    let dur100 = 10_000_000i64 / fps as i64;
    // Istemci bu kadar karenin gerisinde kalirsa yeni kare kodlama (gecikme birikmesin).
    let max_inflight = (fps / 6).max(6);
    let start = Instant::now();
    let mut next_slot = start;
    let mut dirty = false;
    let mut have_image = false;
    let mut first = true;
    let mut submitted = 0u64;
    let mut received = 0u64;
    let mut last_cursor = (i32::MIN, i32::MIN);
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let (mut dbg_t, mut dbg_n, mut dbg_b) = (Instant::now(), 0u32, 0usize);
    let cap_err = |e: windows::core::Error| Fail::Capture(e.message().to_string());

    loop {
        if shared.stop.load(Relaxed) || !shared.on.load(Relaxed) || shared.codec.load(Relaxed) != 1 {
            return Ok(());
        }
        let now_cfg = (
            shared.mon.load(Relaxed),
            shared.fps.load(Relaxed).clamp(15, 240),
            shared.kbps.load(Relaxed).clamp(1000, 150_000),
            shared.maxh.load(Relaxed).clamp(360, 4320),
        );
        if now_cfg != cfg {
            return Ok(());
        }

        unsafe { p.enc.pump(&mut packets) }.map_err(|e| Fail::Encoder(e.message().to_string()))?;
        for pkt in packets.drain(..) {
            received += 1;
            if debug {
                dbg_n += 1;
                dbg_b += pkt.len();
            }
            shared.sent.fetch_add(1, Relaxed);
            if tx.blocking_send(Out::Bin(pkt)).is_err() {
                return Ok(());
            }
        }
        if debug && dbg_t.elapsed() >= Duration::from_secs(1) {
            eprintln!(
                "[h264] {} kare/sn, {:.1} Mbit/sn, kodlayicida bekleyen {}, istemcide bekleyen {}",
                dbg_n,
                dbg_b as f64 * 8.0 / 1e6,
                submitted - received,
                shared.sent.load(Relaxed).wrapping_sub(shared.acked.load(Relaxed))
            );
            dbg_t = Instant::now();
            dbg_n = 0;
            dbg_b = 0;
        }

        // Kodlayicida is varken cikisi kacirmamak icin kisa bekle.
        let now = Instant::now();
        let wait = if submitted > received {
            1
        } else if dirty {
            (next_slot.saturating_duration_since(now).as_millis() as u32).clamp(0, 4)
        } else {
            8
        };
        if unsafe { p.acquire(wait, have_image) }.map_err(cap_err)? {
            dirty = true;
            have_image = true;
        } else if !have_image && start.elapsed() > Duration::from_millis(300) {
            // Ekran tamamen duraganken Windows "guncellendi" demeyebilir.
            have_image = true;
            dirty = true;
        }

        let keyreq = shared.keyreq.load(Relaxed);
        if (keyreq || force) && have_image {
            dirty = true;
        }
        let inflight = shared.sent.load(Relaxed).wrapping_sub(shared.acked.load(Relaxed));
        let now = Instant::now();
        if dirty && have_image && p.enc.need_input > 0 && now >= next_slot && inflight < max_inflight {
            let key = first || keyreq;
            if keyreq {
                shared.keyreq.store(false, Relaxed);
            }
            let t = start.elapsed().as_nanos() as i64 / 100;
            unsafe { p.submit(t, dur100, key) }.map_err(|e| Fail::Encoder(e.message().to_string()))?;
            first = false;
            dirty = false;
            submitted += 1;
            // Kare araligini koru ama geride kalindiysa yigilma yapma.
            next_slot = (next_slot + interval).max(now + interval / 2);
        }

        let c = crate::input::cursor_pos();
        if c != last_cursor {
            last_cursor = c;
            let m = &p.mon;
            let inside = c.0 >= m.x && c.0 < m.x + m.w && c.1 >= m.y && c.1 < m.y + m.h;
            let nx = (((c.0 - m.x).clamp(0, m.w - 1) as i64) * 65535 / (m.w.max(2) - 1) as i64) as u16;
            let ny = (((c.1 - m.y).clamp(0, m.h - 1) as i64) * 65535 / (m.h.max(2) - 1) as i64) as u16;
            let mut msg = Vec::with_capacity(6);
            msg.push(2u8);
            msg.extend_from_slice(&nx.to_le_bytes());
            msg.extend_from_slice(&ny.to_le_bytes());
            msg.push(inside as u8);
            if tx.blocking_send(Out::Bin(msg)).is_err() {
                return Ok(());
            }
        }
    }
}
