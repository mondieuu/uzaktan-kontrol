//! Ekran yakalama: DXGI Desktop Duplication (GPU) + SIMD JPEG.
//!
//! Ekran degismedigi surece Windows yeni kare vermez; bu yuzden bosta CPU
//! kullanimi sifira yakindir. Kareler yalnizca istemci bir oncekini isleyip
//! "ack" gonderdiginde kodlanir (geri basinc), boylece yavas baglantida
//! gecikme birikmez.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use tokio::sync::mpsc::Sender;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;

pub enum Out {
    Bin(Vec<u8>),
    Text(String),
}

/// WebSocket gorevi ile yakalama is parcacigi arasinda paylasilan ayarlar.
pub struct Shared {
    pub on: AtomicBool,
    pub ready: AtomicBool,
    pub stop: AtomicBool,
    pub mon: AtomicUsize,
    pub quality: AtomicU8,
    pub maxw: AtomicU32,
    /// 0 = JPEG (her tarayicida calisir), 1 = donanim H.264 (oyun akisi).
    pub codec: AtomicU8,
    pub fps: AtomicU32,
    pub kbps: AtomicU32,
    pub maxh: AtomicU32,
    /// Istemci anahtar kare istedi.
    pub keyreq: AtomicBool,
    /// Gonderilen / istemcinin cozdugu H.264 kare sayisi (geri basinc icin).
    pub sent: AtomicU32,
    pub acked: AtomicU32,
}

impl Shared {
    pub fn new() -> Self {
        Shared {
            on: AtomicBool::new(false),
            ready: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            mon: AtomicUsize::new(0),
            quality: AtomicU8::new(60),
            maxw: AtomicU32::new(1600),
            codec: AtomicU8::new(0),
            fps: AtomicU32::new(60),
            kbps: AtomicU32::new(20_000),
            maxh: AtomicU32::new(1080),
            keyreq: AtomicBool::new(false),
            sent: AtomicU32::new(0),
            acked: AtomicU32::new(0),
        }
    }
}

#[derive(Clone, serde::Serialize)]
pub struct Mon {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

type WinResult<T> = windows::core::Result<T>;

pub(crate) fn outputs() -> WinResult<Vec<(IDXGIAdapter1, IDXGIOutput, Mon)>> {
    let mut v = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(output) = adapter.EnumOutputs(j) {
                j += 1;
                let Ok(d) = output.GetDesc() else { continue };
                if !d.AttachedToDesktop.as_bool() {
                    continue;
                }
                let r = d.DesktopCoordinates;
                let len = d.DeviceName.iter().position(|&c| c == 0).unwrap_or(32);
                let name = String::from_utf16_lossy(&d.DeviceName[..len])
                    .trim_start_matches("\\\\.\\")
                    .to_string();
                v.push((
                    adapter.clone(),
                    output,
                    Mon {
                        name,
                        x: r.left,
                        y: r.top,
                        w: r.right - r.left,
                        h: r.bottom - r.top,
                    },
                ));
            }
        }
    }
    Ok(v)
}

pub fn monitors() -> Vec<Mon> {
    outputs()
        .map(|v| v.into_iter().map(|(_, _, m)| m).collect())
        .unwrap_or_default()
}

struct Capturer {
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    dup: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    w: usize,
    h: usize,
    mon: Mon,
    dirty: bool,
    /// Gercek bir goruntu guncellemesi alindi mi (ilk kare bos gelebilir).
    presented: bool,
    created: Instant,
    pixels: Vec<u8>,
}

impl Capturer {
    fn new(index: usize) -> WinResult<(Capturer, Vec<Mon>, usize)> {
        let outs = outputs()?;
        let mons: Vec<Mon> = outs.iter().map(|o| o.2.clone()).collect();
        if outs.is_empty() {
            return Err(windows::core::Error::from(DXGI_ERROR_NOT_FOUND));
        }
        let index = index.min(outs.len() - 1);
        let (adapter, output, mon) = outs.into_iter().nth(index).unwrap();
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device: ID3D11Device = device.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let output1: IDXGIOutput1 = output.cast()?;
            let dup = output1.DuplicateOutput(&device)?;
            Ok((
                Capturer {
                    ctx,
                    device,
                    dup,
                    staging: None,
                    w: 0,
                    h: 0,
                    mon,
                    dirty: false,
                    presented: false,
                    created: Instant::now(),
                    pixels: Vec::new(),
                },
                mons,
                index,
            ))
        }
    }

    /// Yeni kare icin en fazla `ms` bekler. Goruntu degistiyse `dirty` olur.
    fn poll(&mut self, ms: u32) -> WinResult<()> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dup.AcquireNextFrame(ms, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
                Err(e) => return Err(e),
            }
            let result = (|| -> WinResult<()> {
                {
                    if let Some(r) = res.as_ref() {
                        let tex: ID3D11Texture2D = r.cast()?;
                        if self.staging.is_none() {
                            let mut desc = D3D11_TEXTURE2D_DESC::default();
                            tex.GetDesc(&mut desc);
                            self.w = desc.Width as usize;
                            self.h = desc.Height as usize;
                            desc.Usage = D3D11_USAGE_STAGING;
                            desc.BindFlags = 0;
                            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                            desc.MiscFlags = 0;
                            desc.MipLevels = 1;
                            desc.ArraySize = 1;
                            desc.SampleDesc.Count = 1;
                            desc.SampleDesc.Quality = 0;
                            let mut st = None;
                            self.device.CreateTexture2D(&desc, None, Some(&mut st))?;
                            self.staging = st;
                        }
                        if let Some(st) = self.staging.as_ref() {
                            // GPU icinde kopya; CPU'ya yalnizca kodlama aninda inilir.
                            // Yalnizca fare oynadiysa (LastPresentTime == 0) goruntu
                            // degismemistir; yeniden kodlamaya gerek yok.
                            self.ctx.CopyResource(st, &tex);
                            if info.LastPresentTime != 0 {
                                self.dirty = true;
                                self.presented = true;
                            }
                        }
                    }
                }
                Ok(())
            })();
            drop(res);
            let _ = self.dup.ReleaseFrame();
            result
        }
    }

    /// Son kareyi kucultup JPEG olarak `out` icine yazar (ilk bayt = 1).
    fn encode(&mut self, quality: u8, maxw: u32, out: &mut Vec<u8>) -> Result<(), String> {
        let Some(st) = self.staging.as_ref() else {
            return Err("kare yok".into());
        };
        let (w, h) = (self.w, self.h);
        let f = w.div_ceil(maxw.max(320) as usize).clamp(1, 6);
        let (ow, oh) = (w / f, h / f);
        if ow == 0 || oh == 0 || ow > 65535 || oh > 65535 {
            return Err("gecersiz boyut".into());
        }
        unsafe {
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(st, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .map_err(|e| e.to_string())?;
            let src = std::slice::from_raw_parts(
                map.pData as *const u8,
                map.RowPitch as usize * (h - 1) + w * 4,
            );
            downscale(src, map.RowPitch as usize, w, f, ow, oh, &mut self.pixels);
            self.ctx.Unmap(st, 0);
        }
        out.clear();
        out.push(1);
        let mut enc = Encoder::new(&mut *out, quality.clamp(20, 95));
        enc.set_sampling_factor(SamplingFactor::F_2_2);
        enc.encode(&self.pixels, ow as u16, oh as u16, ColorType::Bgra)
            .map_err(|e| e.to_string())?;
        self.dirty = false;
        Ok(())
    }
}

/// Tam sayi oranli kutu filtresiyle kucultme (BGRA -> BGRA).
fn downscale(src: &[u8], pitch: usize, w: usize, f: usize, ow: usize, oh: usize, dst: &mut Vec<u8>) {
    dst.resize(ow * oh * 4, 255);
    match f {
        1 => {
            for (y, drow) in dst.chunks_exact_mut(ow * 4).enumerate() {
                drow.copy_from_slice(&src[y * pitch..y * pitch + w * 4]);
            }
        }
        2 => {
            for (y, drow) in dst.chunks_exact_mut(ow * 4).enumerate() {
                let r0 = &src[(2 * y) * pitch..][..ow * 8];
                let r1 = &src[(2 * y + 1) * pitch..][..ow * 8];
                for ((d, a), b) in drow
                    .chunks_exact_mut(4)
                    .zip(r0.chunks_exact(8))
                    .zip(r1.chunks_exact(8))
                {
                    d[0] = ((a[0] as u16 + a[4] as u16 + b[0] as u16 + b[4] as u16 + 2) >> 2) as u8;
                    d[1] = ((a[1] as u16 + a[5] as u16 + b[1] as u16 + b[5] as u16 + 2) >> 2) as u8;
                    d[2] = ((a[2] as u16 + a[6] as u16 + b[2] as u16 + b[6] as u16 + 2) >> 2) as u8;
                }
            }
        }
        _ => {
            let area = (f * f) as u32;
            let half = area / 2;
            let mut acc = vec![0u32; ow * 3];
            for (y, drow) in dst.chunks_exact_mut(ow * 4).enumerate() {
                acc.fill(0);
                for sy in 0..f {
                    let row = &src[(y * f + sy) * pitch..][..ow * f * 4];
                    for (a, block) in acc.chunks_exact_mut(3).zip(row.chunks_exact(f * 4)) {
                        for px in block.chunks_exact(4) {
                            a[0] += px[0] as u32;
                            a[1] += px[1] as u32;
                            a[2] += px[2] as u32;
                        }
                    }
                }
                for (d, a) in drow.chunks_exact_mut(4).zip(acc.chunks_exact(3)) {
                    d[0] = ((a[0] + half) / area) as u8;
                    d[1] = ((a[1] + half) / area) as u8;
                    d[2] = ((a[2] + half) / area) as u8;
                }
            }
        }
    }
}

const MIN_FRAME_GAP: Duration = Duration::from_millis(16);
const ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// Yakalama is parcacigi govdesi. `stop` olana ya da kanal kapanana kadar calisir.
pub fn run(shared: Arc<Shared>, tx: Sender<Out>) {
    let mut cap: Option<Capturer> = None;
    let mut cur_mon = usize::MAX;
    let mut last_cfg = (0u8, 0u32);
    let mut last_sent = Instant::now() - ACK_TIMEOUT;
    let mut last_cursor = (i32::MIN, i32::MIN);
    let mut last_err = String::new();
    let mut buf: Vec<u8> = Vec::with_capacity(512 * 1024);
    let debug = std::env::var_os("UK_DEBUG").is_some();

    while !shared.stop.load(Relaxed) {
        if !shared.on.load(Relaxed) {
            cap = None;
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if shared.codec.load(Relaxed) == 1 {
            cap = None;
            cur_mon = usize::MAX;
            match crate::video::session(&shared, &tx) {
                Ok(()) => {}
                Err(crate::video::Fail::Encoder(msg)) => {
                    // Donanim kodlayici yok/calismadi: JPEG'e don ve istemciye bildir.
                    shared.codec.store(0, Relaxed);
                    let j = serde_json::json!({"t": "fallback", "msg": msg});
                    if tx.blocking_send(Out::Text(j.to_string())).is_err() {
                        return;
                    }
                }
                Err(crate::video::Fail::Capture(msg)) => {
                    let msg = format!("Ekran yakalanamiyor: {msg}");
                    if msg != last_err {
                        last_err = msg.clone();
                        let j = serde_json::json!({"t": "err", "msg": msg});
                        if tx.blocking_send(Out::Text(j.to_string())).is_err() {
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
            continue;
        }
        let want = shared.mon.load(Relaxed);
        if cap.is_none() || want != cur_mon {
            cap = None;
            match Capturer::new(want) {
                Ok((c, mons, index)) => {
                    let meta = serde_json::json!({
                        "t": "meta", "codec": "jpeg", "mon": index, "w": c.mon.w, "h": c.mon.h, "mons": mons
                    });
                    if tx.blocking_send(Out::Text(meta.to_string())).is_err() {
                        return;
                    }
                    cur_mon = want;
                    last_cursor = (i32::MIN, i32::MIN);
                    last_err.clear();
                    cap = Some(c);
                }
                Err(e) => {
                    // Kilit ekrani / UAC onayi sirasinda yakalama mumkun degil.
                    let msg = format!("Ekran yakalanamiyor: {}", e.message());
                    if msg != last_err {
                        last_err = msg.clone();
                        let j = serde_json::json!({"t": "err", "msg": msg});
                        if tx.blocking_send(Out::Text(j.to_string())).is_err() {
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(700));
                    continue;
                }
            }
        }
        let c = cap.as_mut().unwrap();
        // Gonderilmeyi bekleyen kare varsa "ack" gelir gelmez yollamak icin kisa bekle.
        if c.poll(if c.dirty { 4 } else { 50 }).is_err() {
            cap = None;
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }

        // Ekran tamamen duraganse Windows "guncellendi" isareti vermeyebilir;
        // kisa bir sure bekledikten sonra eldeki goruntuyu yine de gonder.
        if !c.presented && c.staging.is_some() && c.created.elapsed() > Duration::from_millis(300) {
            c.presented = true;
            c.dirty = true;
        }

        let cfg = (shared.quality.load(Relaxed), shared.maxw.load(Relaxed));
        if cfg != last_cfg {
            last_cfg = cfg;
            c.dirty = c.dirty || (c.presented && c.staging.is_some());
        }

        let ready = shared.ready.load(Relaxed) || last_sent.elapsed() > ACK_TIMEOUT;
        if c.dirty && ready && last_sent.elapsed() >= MIN_FRAME_GAP {
            let t0 = Instant::now();
            match c.encode(cfg.0, cfg.1, &mut buf) {
                Ok(()) => {
                    if debug {
                        eprintln!(
                            "[kare] kodlama {:.1} ms, {} KB, onceki kareden beri {:.0} ms",
                            t0.elapsed().as_secs_f64() * 1000.0,
                            buf.len() / 1024,
                            last_sent.elapsed().as_secs_f64() * 1000.0
                        );
                    }
                    shared.ready.store(false, Relaxed);
                    last_sent = Instant::now();
                    if tx.blocking_send(Out::Bin(buf.clone())).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    cap = None;
                    continue;
                }
            }
        }

        let p = crate::input::cursor_pos();
        if p != last_cursor {
            last_cursor = p;
            let m = &c.mon;
            let inside = p.0 >= m.x && p.0 < m.x + m.w && p.1 >= m.y && p.1 < m.y + m.h;
            let nx = (((p.0 - m.x).clamp(0, m.w - 1) as i64) * 65535 / (m.w.max(2) - 1) as i64) as u16;
            let ny = (((p.1 - m.y).clamp(0, m.h - 1) as i64) * 65535 / (m.h.max(2) - 1) as i64) as u16;
            let mut msg = Vec::with_capacity(6);
            msg.push(2u8);
            msg.extend_from_slice(&nx.to_le_bytes());
            msg.extend_from_slice(&ny.to_le_bytes());
            msg.push(inside as u8);
            if tx.blocking_send(Out::Bin(msg)).is_err() {
                return;
            }
        }
    }
}
