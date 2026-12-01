//! Bilgisayarin calan sesini yakalar (WASAPI loopback) ve 16 bit stereo PCM
//! olarak istemciye yollar. Sikistirma yok: gecikme ve kalite kaybi sifir.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::Sender;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::capture::Out;

const AUDCLNT_BUFFERFLAGS_SILENT_BIT: u32 = 0x2;
const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

/// Bir yakalama oturumu; aygit degisirse Err ile doner ve yeniden kurulur.
unsafe fn capture(on: &AtomicBool, tx: &Sender<Out>) -> windows::core::Result<bool> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let pwfx = client.GetMixFormat()?;
    let wf = *pwfx;
    let rate = wf.nSamplesPerSec;
    let ch = wf.nChannels as usize;
    let bits = wf.wBitsPerSample;
    let block = wf.nBlockAlign as usize;
    // Karistirici bicimi pratikte hep 32 bit kayan noktadir; yine de PCM'i de destekle.
    let is_float = match wf.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT_TAG => true,
        WAVE_FORMAT_PCM_TAG => false,
        WAVE_FORMAT_EXTENSIBLE_TAG => {
            let ext = &*(pwfx as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            sub.data1 == 3
        }
        _ => bits == 32,
    };
    let init = client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        1_000_000, // 100 ms tampon
        0,
        pwfx,
        None,
    );
    CoTaskMemFree(Some(pwfx as *const _));
    init?;
    if ch == 0 || block == 0 || !(matches!(bits, 16 | 32)) {
        return Ok(false);
    }
    let cap: IAudioCaptureClient = client.GetService()?;
    let info = serde_json::json!({"t": "audio", "rate": rate, "ch": 2});
    if tx.blocking_send(Out::Text(info.to_string())).is_err() {
        return Ok(false);
    }
    client.Start()?;

    let mut pcm: Vec<u8> = Vec::with_capacity(16 * 1024);
    let result = (|| -> windows::core::Result<bool> {
        while on.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            pcm.clear();
            pcm.push(3u8);
            loop {
                if cap.GetNextPacketSize()? == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT_BIT != 0 || data.is_null() {
                    pcm.resize(pcm.len() + n * 4, 0);
                } else {
                    let raw = std::slice::from_raw_parts(data, n * block);
                    for f in raw.chunks_exact(block) {
                        let sample = |c: usize| -> i16 {
                            if bits == 32 && is_float {
                                let v = f32::from_le_bytes([f[c * 4], f[c * 4 + 1], f[c * 4 + 2], f[c * 4 + 3]]);
                                (v.clamp(-1.0, 1.0) * 32767.0) as i16
                            } else if bits == 32 {
                                (i32::from_le_bytes([f[c * 4], f[c * 4 + 1], f[c * 4 + 2], f[c * 4 + 3]]) >> 16) as i16
                            } else {
                                i16::from_le_bytes([f[c * 2], f[c * 2 + 1]])
                            }
                        };
                        let l = sample(0);
                        let r = if ch > 1 { sample(1) } else { l };
                        pcm.extend_from_slice(&l.to_le_bytes());
                        pcm.extend_from_slice(&r.to_le_bytes());
                    }
                }
                cap.ReleaseBuffer(frames)?;
            }
            if pcm.len() > 1 && tx.blocking_send(Out::Bin(pcm.clone())).is_err() {
                return Ok(false);
            }
        }
        Ok(false)
    })();
    let _ = client.Stop();
    result
}

/// Ses is parcacigi: `on` true oldugu surece calisir.
pub fn run(on: Arc<AtomicBool>, tx: Sender<Out>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    while on.load(Relaxed) {
        match unsafe { capture(&on, &tx) } {
            Ok(_) => break,
            Err(_) => {
                // Varsayilan ses aygiti degisti ya da kullanilamiyor: bekle, yeniden dene.
                if tx.is_closed() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        }
    }
}
