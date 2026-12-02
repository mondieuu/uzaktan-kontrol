//! Uzaktan Kontrol: telefondan bu bilgisayari yonetmek icin tek dosyalik sunucu.

mod audio;
mod auth;
mod capture;
mod input;
mod update;
mod video;

use std::io::{IsTerminal, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Multipart, Query, Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use auth::{Auth, LoginError};
use capture::{Out, Shared};

const INDEX_HTML: &str = include_str!("../web/index.html");
const ICON_SVG: &str = include_str!("../web/icon.svg");
const MANIFEST: &str = r##"{"name":"Uzaktan Kontrol","short_name":"Uzaktan","start_url":"/","display":"standalone","background_color":"#0e1116","theme_color":"#0e1116","icons":[{"src":"/icon.svg","sizes":"any","type":"image/svg+xml","purpose":"any"}]}"##;
const COOKIE: &str = "uk_oturum";
const CWD_MARK: &str = "__UK_CWD__";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct App {
    auth: Auth,
    cwd: Mutex<PathBuf>,
}

type St = State<Arc<App>>;

fn fail(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({ "error": msg.into() }))).into_response()
}

fn bad(msg: impl Into<String>) -> Response {
    fail(StatusCode::BAD_REQUEST, msg)
}

fn cookie_token(h: &HeaderMap) -> Option<&str> {
    h.get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
}

fn is_https(h: &HeaderMap) -> bool {
    h.get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

// ───────────────────────── guvenlik katmani ─────────────────────────

async fn guard(State(app): St, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let h = req.headers();

    // Baska sitelerden gelen istekleri (CSRF / capraz-site WebSocket) reddet.
    if req.method() != Method::GET || path == "/ws" {
        if let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            let ohost = origin.split_once("://").map(|x| x.1).unwrap_or("");
            let host = h.get(header::HOST).and_then(|v| v.to_str().ok());
            let xfh = h.get("x-forwarded-host").and_then(|v| v.to_str().ok());
            if Some(ohost) != host && Some(ohost) != xfh {
                return fail(StatusCode::FORBIDDEN, "Gecersiz kaynak");
            }
        }
    }

    let open = matches!(
        path,
        "/" | "/manifest.json" | "/icon.svg" | "/api/login" | "/api/session"
    );
    if !open && !app.auth.check(cookie_token(h)) {
        return fail(StatusCode::UNAUTHORIZED, "Oturum gerekli");
    }

    let mut resp = next.run(req).await;
    let rh = resp.headers_mut();
    rh.insert("x-frame-options", HeaderValue::from_static("DENY"));
    rh.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    rh.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    rh.insert("cache-control", HeaderValue::from_static("no-store"));
    rh.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; frame-ancestors 'none'",
        ),
    );
    resp
}

// ───────────────────────── oturum ─────────────────────────

#[derive(Deserialize)]
struct LoginReq {
    password: String,
}

async fn api_login(State(app): St, h: HeaderMap, Json(b): Json<LoginReq>) -> Response {
    let app2 = app.clone();
    let res = tokio::task::spawn_blocking(move || app2.auth.login(&b.password)).await;
    let who = h
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("yerel");
    match res {
        Ok(Ok(token)) => {
            println!("[giris] basarili ({who})");
            let secure = if is_https(&h) { "; Secure" } else { "" };
            let cookie = format!(
                "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{secure}",
                Auth::session_max_age()
            );
            let mut r = Json(json!({"ok": true})).into_response();
            r.headers_mut()
                .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
            r
        }
        Ok(Err(LoginError::Throttled(s))) => fail(
            StatusCode::TOO_MANY_REQUESTS,
            format!("Cok fazla deneme. {s} sn sonra tekrar deneyin."),
        ),
        Ok(Err(LoginError::Wrong)) => {
            println!("[giris] HATALI parola denemesi ({who})");
            fail(StatusCode::UNAUTHORIZED, "Parola hatali")
        }
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "Sunucu hatasi"),
    }
}

async fn api_session(State(app): St, h: HeaderMap) -> Json<Value> {
    Json(json!({ "ok": app.auth.check(cookie_token(&h)) }))
}

#[derive(Deserialize)]
struct LogoutReq {
    #[serde(default)]
    all: bool,
}

async fn api_logout(State(app): St, h: HeaderMap, Json(b): Json<LogoutReq>) -> Response {
    app.auth.logout(cookie_token(&h), b.all);
    let mut r = Json(json!({"ok": true})).into_response();
    r.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"))
            .unwrap(),
    );
    r
}

async fn api_info(State(app): St) -> Json<Value> {
    Json(json!({
        "host": std::env::var("COMPUTERNAME").unwrap_or_default(),
        "user": std::env::var("USERNAME").unwrap_or_default(),
        "cwd": app.cwd.lock().unwrap().to_string_lossy(),
        "mons": capture::monitors(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

// ───────────────────────── terminal ─────────────────────────

#[derive(Deserialize)]
struct ExecReq {
    cmd: String,
}

async fn api_exec(State(app): St, Json(b): Json<ExecReq>) -> Response {
    let cwd = app.cwd.lock().unwrap().clone();
    // Komut base64 ile tasinir ve betik blogu olarak calisir: boylece yazim
    // hatalari dahil tum hatalar duz metin olarak ciktiya karisir.
    let cmd_b64 = base64::engine::general_purpose::STANDARD.encode(b.cmd.as_bytes());
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8;$ProgressPreference='SilentlyContinue';$Error.Clear()\n\
         $__c=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{cmd_b64}'))\n\
         try{{. ([scriptblock]::Create($__c)) 2>&1 | ForEach-Object{{if($_ -is [Management.Automation.ErrorRecord]){{'HATA: '+$_.ToString()}}else{{$_}}}} | Out-String -Stream -Width 220}}catch{{'HATA: '+$_.ToString()}}\n\
         ''\n'{CWD_MARK}'+$Error.Count+'|'+(Get-Location).Path\n"
    );
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let child = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-OutputFormat",
            "Text",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let out = match tokio::time::timeout(Duration::from_secs(120), child.wait_with_output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(_) => {
            return Json(json!({
                "out": "[Zaman asimi: komut 120 saniyede bitmedi ve sonlandirildi]",
                "cwd": cwd.to_string_lossy(), "code": -1
            }))
            .into_response()
        }
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut new_cwd = cwd.clone();
    let mut code = out.status.code().unwrap_or(-1);
    if let Some(pos) = text.rfind(CWD_MARK) {
        let tail = text[pos + CWD_MARK.len()..].trim();
        if let Some((errs, dir)) = tail.split_once('|') {
            if code == 0 && errs.parse::<u32>().unwrap_or(0) > 0 {
                code = 1;
            }
            let p = PathBuf::from(dir);
            if p.is_dir() {
                new_cwd = p;
            }
        }
        text.truncate(pos);
    }
    let mut text = text.trim_end().to_string();
    let errs = String::from_utf8_lossy(&out.stderr);
    let errs = errs.trim_end();
    if !errs.is_empty() && !errs.starts_with("#< CLIXML") {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(errs);
    }
    const LIMIT: usize = 300_000;
    if text.len() > LIMIT {
        let mut cut = LIMIT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n[... cikti kisaltildi ...]");
    }
    *app.cwd.lock().unwrap() = new_cwd.clone();
    Json(json!({
        "out": text,
        "cwd": new_cwd.to_string_lossy(),
        "code": code
    }))
    .into_response()
}

// ───────────────────────── dosyalar ─────────────────────────

#[derive(Deserialize)]
struct PathReq {
    #[serde(default)]
    path: String,
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

fn list_roots() -> Value {
    let mut entries = Vec::new();
    let home = home_dir();
    for (label, sub) in [
        ("Kullanici klasoru", ""),
        ("Masaustu", "Desktop"),
        ("Indirilenler", "Downloads"),
        ("Belgeler", "Documents"),
    ] {
        let p = if sub.is_empty() { home.clone() } else { home.join(sub) };
        if p.is_dir() {
            entries.push(json!({"name": label, "path": p.to_string_lossy(), "dir": true, "size": 0, "mtime": 0}));
        }
    }
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) != 0 {
            let d = format!("{}:\\", (b'A' + i as u8) as char);
            entries.push(json!({"name": d, "path": d, "dir": true, "size": 0, "mtime": 0}));
        }
    }
    json!({"path": "", "parent": null, "entries": entries})
}

fn list_dir(path: &str) -> Result<Value, String> {
    if path.is_empty() {
        return Ok(list_roots());
    }
    let dir = PathBuf::from(path);
    let mut entries: Vec<(bool, String, u64, u64)> = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let (is_dir, size, mtime) = match e.metadata() {
            Ok(m) => (
                m.is_dir(),
                m.len(),
                m.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            ),
            Err(_) => (false, 0, 0),
        };
        entries.push((is_dir, name, size, mtime));
    }
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let parent = dir
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let list: Vec<Value> = entries
        .into_iter()
        .map(|(d, n, s, m)| {
            let p = dir.join(&n);
            json!({"name": n, "path": p.to_string_lossy(), "dir": d, "size": s, "mtime": m})
        })
        .collect();
    Ok(json!({"path": dir.to_string_lossy(), "parent": parent, "entries": list}))
}

async fn fs_list(Json(b): Json<PathReq>) -> Response {
    match tokio::task::spawn_blocking(move || list_dir(&b.path)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "Sunucu hatasi"),
    }
}

async fn fs_download(Query(q): Query<PathReq>) -> Response {
    let path = PathBuf::from(&q.path);
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        return fail(StatusCode::NOT_FOUND, "Dosya bulunamadi");
    };
    if !meta.is_file() {
        return bad("Bu bir dosya degil");
    }
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => return bad(e.to_string()),
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dosya".into());
    let enc = percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC);
    let stream = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024);
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, meta.len())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{enc}"),
        )
        .body(Body::from_stream(stream))
        .unwrap()
}

fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..10_000)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|c| !c.exists())
        .unwrap_or(first)
}

/// multipart: once "path" alani (hedef klasor), sonra dosyalar.
async fn fs_upload(mut mp: Multipart) -> Response {
    let mut dir: Option<PathBuf> = None;
    let mut saved: Vec<String> = Vec::new();
    loop {
        let mut field = match mp.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return bad(e.to_string()),
        };
        if field.name() == Some("path") {
            match field.text().await {
                Ok(t) => dir = Some(PathBuf::from(t)),
                Err(e) => return bad(e.to_string()),
            }
            continue;
        }
        let Some(dir) = dir.as_ref().filter(|d| d.is_dir()) else {
            return bad("Hedef klasor gecersiz");
        };
        // Yalnizca dosya adini al; yol parcalarini at.
        let raw = field.file_name().unwrap_or("dosya").replace('\\', "/");
        let name = raw.rsplit('/').next().unwrap_or("dosya").to_string();
        if name.is_empty() || name == "." || name == ".." {
            return bad("Gecersiz dosya adi");
        }
        let dest = unique_dest(dir, &name);
        let mut file = match tokio::fs::File::create(&dest).await {
            Ok(f) => f,
            Err(e) => return bad(e.to_string()),
        };
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if let Err(e) = file.write_all(&chunk).await {
                        return bad(e.to_string());
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&dest).await;
                    return bad(e.to_string());
                }
            }
        }
        let _ = file.flush().await;
        saved.push(dest.to_string_lossy().into_owned());
    }
    Json(json!({"ok": true, "saved": saved})).into_response()
}

/// Kalici silmek yerine Geri Donusum Kutusu'na tasir.
fn recycle(path: &Path) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHFileOperationW, SHFILEOPSTRUCTW};
    if !path.is_absolute() || !path.exists() {
        return Err("Yol bulunamadi".into());
    }
    let mut from: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    from.extend_from_slice(&[0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: 3, // FO_DELETE
        pFrom: PCWSTR(from.as_ptr()),
        // FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI
        fFlags: 0x0040 | 0x0010 | 0x0004 | 0x0400,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(format!("Silinemedi (kod {rc})"));
    }
    Ok(())
}

async fn fs_delete(Json(b): Json<PathReq>) -> Response {
    match tokio::task::spawn_blocking(move || recycle(Path::new(&b.path))).await {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(e)) => bad(e),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "Sunucu hatasi"),
    }
}

async fn fs_mkdir(Json(b): Json<PathReq>) -> Response {
    let p = PathBuf::from(&b.path);
    if !p.is_absolute() {
        return bad("Gecersiz yol");
    }
    match tokio::fs::create_dir(&p).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e.to_string()),
    }
}

// ───────────────────────── guc / pano ─────────────────────────

#[derive(Deserialize)]
struct PowerReq {
    action: String,
}

async fn api_power(Json(b): Json<PowerReq>) -> Response {
    let run = |prog: &str, args: &[&str]| {
        std::process::Command::new(prog)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let r = match b.action.as_str() {
        "lock" => unsafe { windows::Win32::System::Shutdown::LockWorkStation() }
            .map_err(|e| e.message().to_string()),
        "sleep" => run("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"]),
        "shutdown" => run("shutdown.exe", &["/s", "/t", "5"]),
        "restart" => run("shutdown.exe", &["/r", "/t", "5"]),
        "logoff" => run("shutdown.exe", &["/l"]),
        "cancel" => run("shutdown.exe", &["/a"]),
        _ => Err("Bilinmeyen islem".into()),
    };
    match r {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => bad(e),
    }
}

async fn clip_get() -> Response {
    let r = tokio::task::spawn_blocking(|| clipboard_win::get_clipboard_string()).await;
    let text = r.ok().and_then(|x| x.ok()).unwrap_or_default();
    Json(json!({ "text": text })).into_response()
}

#[derive(Deserialize)]
struct ClipReq {
    text: String,
}

async fn clip_set(Json(b): Json<ClipReq>) -> Response {
    let r = tokio::task::spawn_blocking(move || clipboard_win::set_clipboard_string(&b.text)).await;
    match r {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        _ => bad("Pano yazilamadi"),
    }
}

// ───────────────────────── WebSocket: ekran + girdi ─────────────────────────

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Msg {
    Stream { on: bool },
    Ack,
    Ping,
    Cfg {
        mon: Option<usize>,
        q: Option<u8>,
        maxw: Option<u32>,
        codec: Option<String>,
        fps: Option<u32>,
        kbps: Option<u32>,
        maxh: Option<u32>,
    },
    /// Anahtar kare iste (cozucu hatasi / yeniden baglanma).
    Kf,
    /// Istemcinin o ana kadar cozdugu H.264 kare sayisi.
    Va { n: u32 },
    Audio { on: bool },
    /// Ham goreli fare hareketi (oyunlarda kamera kontrolu icin).
    Raw { dx: f32, dy: f32 },
    Rel { dx: f32, dy: f32 },
    Abs { x: f32, y: f32 },
    Down { #[serde(default)] b: u8 },
    Up { #[serde(default)] b: u8 },
    Click { #[serde(default)] b: u8, #[serde(default)] n: u8 },
    Scroll { #[serde(default)] dx: f32, #[serde(default)] dy: f32 },
    Key { k: String, #[serde(default)] mods: Vec<String> },
    Text { s: String },
    Bs { n: u32 },
}

async fn ws_upgrade(ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(256 * 1024).on_upgrade(ws_session)
}

async fn ws_session(socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Out>(32);
    let audio_tx = tx.clone();
    let mut audio_on = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shared = Arc::new(Shared::new());

    let forward = tokio::spawn(async move {
        while let Some(o) = rx.recv().await {
            let m = match o {
                Out::Bin(b) => Message::Binary(b),
                Out::Text(s) => Message::Text(s),
            };
            if sink.send(m).await.is_err() {
                break;
            }
        }
    });

    let mut mons = capture::monitors();
    let mut tx_opt = Some(tx);
    let mut held = [false; 3];

    while let Some(Ok(msg)) = stream.next().await {
        let text = match msg {
            Message::Text(t) => t,
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(m) = serde_json::from_str::<Msg>(&text) else {
            continue;
        };
        match m {
            Msg::Stream { on } => {
                shared.ready.store(true, Relaxed);
                shared.on.store(on, Relaxed);
                if on {
                    if let Some(tx) = tx_opt.take() {
                        let sh = shared.clone();
                        let _ = std::thread::Builder::new()
                            .name("yakalama".into())
                            .spawn(move || capture::run(sh, tx));
                    }
                }
            }
            Msg::Ack => shared.ready.store(true, Relaxed),
            Msg::Ping => {}
            Msg::Kf => shared.keyreq.store(true, Relaxed),
            Msg::Va { n } => shared.acked.store(n, Relaxed),
            Msg::Audio { on } => {
                audio_on.store(false, Relaxed);
                if on {
                    // Her acilista yeni bayrak: eski is parcacigi kendi bayragiyla kapanir.
                    audio_on = Arc::new(std::sync::atomic::AtomicBool::new(true));
                    let (flag, atx) = (audio_on.clone(), audio_tx.clone());
                    let _ = std::thread::Builder::new()
                        .name("ses".into())
                        .spawn(move || audio::run(flag, atx));
                }
            }
            Msg::Raw { dx, dy } => {
                if dx.is_finite() && dy.is_finite() {
                    input::move_raw(dx.round() as i32, dy.round() as i32);
                }
            }
            Msg::Cfg { mon, q, maxw, codec, fps, kbps, maxh } => {
                if let Some(f) = fps {
                    shared.fps.store(f.clamp(15, 240), Relaxed);
                }
                if let Some(k) = kbps {
                    shared.kbps.store(k.clamp(1000, 150_000), Relaxed);
                }
                if let Some(h) = maxh {
                    shared.maxh.store(h.clamp(360, 4320), Relaxed);
                }
                if let Some(c) = codec {
                    shared.codec.store((c == "h264") as u8, Relaxed);
                }
                if let Some(i) = mon {
                    mons = capture::monitors();
                    shared.mon.store(i.min(mons.len().saturating_sub(1)), Relaxed);
                }
                if let Some(q) = q {
                    shared.quality.store(q.clamp(20, 95), Relaxed);
                }
                if let Some(w) = maxw {
                    shared.maxw.store(w.clamp(320, 7680), Relaxed);
                }
            }
            Msg::Rel { dx, dy } => {
                if dx.is_finite() && dy.is_finite() {
                    input::move_rel(dx.round() as i32, dy.round() as i32);
                }
            }
            Msg::Abs { x, y } => {
                if let Some(m) = mons.get(shared.mon.load(Relaxed)).or(mons.first()) {
                    if x.is_finite() && y.is_finite() {
                        let px = m.x + (x.clamp(0.0, 1.0) * (m.w - 1) as f32).round() as i32;
                        let py = m.y + (y.clamp(0.0, 1.0) * (m.h - 1) as f32).round() as i32;
                        input::move_abs(px, py);
                    }
                }
            }
            Msg::Down { b } => {
                if let Some(h) = held.get_mut(b as usize) {
                    *h = true;
                    input::button(b, true);
                }
            }
            Msg::Up { b } => {
                if let Some(h) = held.get_mut(b as usize) {
                    *h = false;
                    input::button(b, false);
                }
            }
            Msg::Click { b, n } => input::click(b, n.max(1)),
            Msg::Scroll { dx, dy } => {
                if dx.is_finite() && dy.is_finite() {
                    input::scroll(
                        dx.clamp(-4800.0, 4800.0) as i32,
                        dy.clamp(-4800.0, 4800.0) as i32,
                    );
                }
            }
            Msg::Key { k, mods } => input::key(&k, &mods),
            Msg::Text { s } => input::text(&s),
            Msg::Bs { n } => input::backspace(n),
        }
    }

    // Baglanti koparsa basili kalmis fare tuslarini birak.
    for (b, h) in held.iter().enumerate() {
        if *h {
            input::button(b as u8, false);
        }
    }
    shared.stop.store(true, Relaxed);
    audio_on.store(false, Relaxed);
    forward.abort();
}

// ───────────────────────── tunel (istege bagli) ─────────────────────────

fn print_qr(url: &str) {
    use qrcode::render::unicode::Dense1x2;
    if let Ok(code) = qrcode::QrCode::new(url.as_bytes()) {
        let s = code
            .render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .quiet_zone(true)
            .build();
        println!("{s}");
    }
}

fn find_cloudflared() -> Option<PathBuf> {
    let local = std::env::current_exe().ok()?.parent()?.join("cloudflared.exe");
    if local.is_file() {
        return Some(local);
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join("cloudflared.exe"))
        .find(|p| p.is_file())
}

async fn run_tunnel(port: u16) {
    let Some(exe) = find_cloudflared() else {
        println!("\n[tunel] cloudflared bulunamadi. Kurmak icin:\n        winget install Cloudflare.cloudflared\n        (kurduktan sonra bu pencereyi kapatip yeniden baslatin)\n");
        return;
    };
    let child = tokio::process::Command::new(exe)
        .args(["tunnel", "--no-autoupdate", "--url", &format!("http://127.0.0.1:{port}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            println!("[tunel] baslatilamadi: {e}");
            return;
        }
    };
    println!("[tunel] baglanti kuruluyor...");
    let stderr = child.stderr.take().unwrap();
    let mut lines = tokio::io::BufReader::new(stderr).lines();
    let mut shown = false;
    while let Ok(Some(line)) = lines.next_line().await {
        if shown {
            continue;
        }
        if let Some(start) = line.find("https://") {
            let url: String = line[start..]
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '|')
                .collect();
            if url.ends_with(".trycloudflare.com") {
                shown = true;
                println!("\n==================================================================");
                println!("  TELEFONDAN ACILACAK ADRES (her yerden, HTTPS):\n\n  {url}\n");
                print_qr(&url);
                println!("  Bu adres program her yeniden basladiginda degisir.");
                println!("==================================================================\n");
            }
        }
    }
    let _ = child.wait().await;
    println!("[tunel] kapandi.");
}

// ───────────────────────── tailscale ─────────────────────────

fn tailscale_cmd(args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let candidates = [
        PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"),
        PathBuf::from("tailscale.exe"),
    ];
    for exe in candidates {
        let out = std::process::Command::new(&exe)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                return Some(String::from_utf8_lossy(&o.stdout).into_owned());
            }
            return None;
        }
    }
    None
}

/// Bu bilgisayarin Tailscale IPv4 adresi ve (varsa) MagicDNS adi.
fn tailscale_info() -> Option<(std::net::Ipv4Addr, Option<String>)> {
    let ip = tailscale_cmd(&["ip", "-4"])?
        .lines()
        .find_map(|l| l.trim().parse::<std::net::Ipv4Addr>().ok())?;
    let name = tailscale_cmd(&["status", "--json"])
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["Self"]["DNSName"].as_str().map(|s| s.trim_end_matches('.').to_string()))
        .filter(|s| !s.is_empty());
    Some((ip, name))
}

/// `tailscale cert` ile bu bilgisayarin ts.net adi icin gecerli bir TLS sertifikasi alir.
fn tailscale_cert(name: &str, data: &Path) -> Result<(PathBuf, PathBuf), String> {
    use std::os::windows::process::CommandExt;
    let cert = data.join("ts.crt");
    let key = data.join("ts.key");
    let out = std::process::Command::new(r"C:\Program Files\Tailscale\tailscale.exe")
        .arg("cert")
        .arg("--cert-file")
        .arg(&cert)
        .arg("--key-file")
        .arg(&key)
        .arg(name)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() && cert.is_file() && key.is_file() {
        return Ok((cert, key));
    }
    let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if msg.is_empty() { "bilinmeyen hata".into() } else { msg })
}

/// HTTPS dinleyicisinden gelen istekleri isaretler (cerez "Secure" olsun diye).
async fn mark_https(mut req: Request, next: Next) -> Response {
    req.headers_mut()
        .insert("x-forwarded-proto", HeaderValue::from_static("https"));
    next.run(req).await
}

// ───────────────────────── baslangic ─────────────────────────

fn setup(data: &Path) -> Result<(), String> {
    let pw = if std::io::stdin().is_terminal() {
        println!(
            "Yeni parola belirleyin (en az {} karakter). Yazarken ekranda gorunmez.",
            auth::MIN_PASSWORD_LEN
        );
        let a = rpassword::prompt_password("Parola: ").map_err(|e| e.to_string())?;
        let b = rpassword::prompt_password("Parola (tekrar): ").map_err(|e| e.to_string())?;
        if a != b {
            return Err("Parolalar ayni degil.".into());
        }
        a
    } else {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).map_err(|e| e.to_string())?;
        // Bazi kabuklar boruya gorunmez bir BOM ekler; parolaya karismasin.
        s.trim_start_matches('\u{feff}')
            .trim_end_matches(['\r', '\n'])
            .to_string()
    };
    if pw.chars().count() < auth::MIN_PASSWORD_LEN {
        return Err(format!(
            "Parola en az {} karakter olmali.",
            auth::MIN_PASSWORD_LEN
        ));
    }
    auth::save_password(data, &pw)?;
    println!("Parola kaydedildi.");
    Ok(())
}

fn usage() {
    println!(
        "Uzaktan Kontrol {}\n\nKullanim: uzaktan-kontrol.exe [secenekler]\n\n  --setup        Parolayi belirle / degistir\n  --tunnel       Cloudflare tuneli ac (internetten erisim, HTTPS)\n  (secenek yok)  Tailscale varsa onun uzerinden uzaktan erisime acilir (varsayilan)\n  --tailscale    Tailscale'i zorunlu tut (baglanana kadar bekle)\n  --local        Yalnizca bu bilgisayardan erisim (uzaktan erisim kapali)\n  --lan          Tum ag arayuzlerinde dinle (yerel ag)\n  --port <no>    Port (varsayilan 8765)\n  --data <yol>   Ayar klasoru (varsayilan: exe yanindaki 'veri')\n  --no-update    Acilista guncelleme denetimi yapma\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let mut port: u16 = 8765;
    let mut lan = false;
    let mut tailscale = false;
    let mut local_only = false;
    let mut tunnel = false;
    let mut do_setup = false;
    let mut no_update = false;
    let mut data: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--setup" => do_setup = true,
            "--lan" => lan = true,
            "--tailscale" => tailscale = true,
            "--local" => local_only = true,
            "--tunnel" => tunnel = true,
            "--no-update" => no_update = true,
            "--port" => port = args.next().and_then(|v| v.parse().ok()).unwrap_or(port),
            "--data" => data = args.next().map(PathBuf::from),
            "-h" | "--help" => return usage(),
            other => {
                eprintln!("Bilinmeyen secenek: {other}\n");
                return usage();
            }
        }
    }
    let data = data.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("veri")))
            .unwrap_or_else(|| PathBuf::from("veri"))
    });

    if do_setup {
        if let Err(e) = setup(&data) {
            eprintln!("Hata: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Acilista guncelleme denetimi. Guncelleme sonrasi yeni exe alt surec olarak
    // baslatilir ve beklenir; boylece konsol penceresi ve .bat dosyalari ayni kalir.
    update::cleanup();
    if !no_update && std::env::var_os("UK_GUNCELLENDI").is_none() {
        println!("Guncelleme denetleniyor ({})...", update::REPO);
        match update::check_and_update() {
            Ok(Some(tag)) => {
                println!("{tag} kuruldu, yeniden baslatiliyor.\n");
                if let Ok(exe) = std::env::current_exe() {
                    let status = std::process::Command::new(exe)
                        .args(std::env::args_os().skip(1))
                        .env("UK_GUNCELLENDI", "1")
                        .status();
                    std::process::exit(status.ok().and_then(|s| s.code()).unwrap_or(1));
                }
            }
            Ok(None) => println!("Surum guncel (v{}).\n", env!("CARGO_PKG_VERSION")),
            Err(e) => println!("Guncelleme denetlenemedi ({e}); mevcut surumle devam ediliyor.\n"),
        }
    }

    let auth = match Auth::load(&data) {
        Some(a) => a,
        None => {
            println!("Henuz parola belirlenmemis.\n");
            if let Err(e) = setup(&data) {
                eprintln!("Hata: {e}");
                std::process::exit(1);
            }
            Auth::load(&data).expect("parola okunamadi")
        }
    };

    // Fare koordinatlari ile yakalanan pikseller birebir ortussun.
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Uyku/bekleme surelerinin 1 ms hassasiyetle calismasi icin (akista titremeyi onler).
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }

    let app = Arc::new(App {
        auth,
        cwd: Mutex::new(home_dir()),
    });

    let router = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route(
            "/manifest.json",
            get(|| async { ([(header::CONTENT_TYPE, "application/manifest+json")], MANIFEST) }),
        )
        .route(
            "/icon.svg",
            get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], ICON_SVG) }),
        )
        .route("/api/login", post(api_login))
        .route("/api/logout", post(api_logout))
        .route("/api/session", get(api_session))
        .route("/api/info", get(api_info))
        .route("/api/exec", post(api_exec))
        .route("/api/fs/list", post(fs_list))
        .route("/api/fs/download", get(fs_download))
        .route("/api/fs/upload", post(fs_upload).layer(DefaultBodyLimit::disable()))
        .route("/api/fs/delete", post(fs_delete))
        .route("/api/fs/mkdir", post(fs_mkdir))
        .route("/api/power", post(api_power))
        .route("/api/clipboard", get(clip_get).post(clip_set))
        .route("/ws", get(ws_upgrade))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);

    let _ = rustls::crypto::ring::default_provider().install_default();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("calisma zamani baslatilamadi");

    rt.block_on(async move {
        let mut ts: Option<(std::net::Ipv4Addr, Option<String>)> = None;
        // Hicbir mod secilmediyse (exe'ye cift tiklandiysa) Tailscale'i kendin bul:
        // programin amaci uzaktan erisim, yalnizca bu bilgisayardan degil.
        let auto = !tailscale && !lan && !tunnel && !local_only;
        if tailscale || auto {
            // Bilgisayar acilisinda Tailscale'in baglanmasi biraz surebilir.
            for i in 0..(if tailscale { 30 } else { 8 }) {
                ts = tokio::task::spawn_blocking(tailscale_info).await.ok().flatten();
                if ts.is_some() {
                    break;
                }
                if i == 0 {
                    println!("Tailscale baglantisi bekleniyor...");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            if ts.is_none() && tailscale {
                eprintln!("Tailscale adresi alinamadi. Tailscale kurulu ve giris yapilmis mi?");
                std::process::exit(1);
            }
            if ts.is_none() {
                println!(
                    "\n!! UYARI: Tailscale bulunamadi ya da baglanmamis.\n   Program su an YALNIZCA BU BILGISAYARDAN acilabilir; telefondan erisilemez.\n   Tailscale'i acip giris yaptiktan sonra programi yeniden baslatin.\n"
                );
            }
        }
        let ip = match &ts {
            Some((ip, _)) => ip.octets(),
            None if lan => [0, 0, 0, 0],
            None => [127, 0, 0, 1],
        };
        let addr = SocketAddr::from((ip, port));
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Port {port} acilamadi: {e}");
                std::process::exit(1);
            }
        };
        // Tailscale sertifikasi varsa ayni arayuzu HTTPS ile de sun (port + 1).
        // Telefon tarayicisi donanim video cozucusune yalnizca HTTPS'te izin verir.
        let mut https_url: Option<String> = None;
        if let Some((ts_ip, Some(name))) = &ts {
            let (name, dir) = (name.clone(), data.clone());
            let got = tokio::task::spawn_blocking(move || tailscale_cert(&name, &dir)).await;
            match got {
                Ok(Ok((cert, key))) => {
                    match axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await {
                        Ok(cfg) => {
                            let tls_addr = SocketAddr::from((ts_ip.octets(), port + 1));
                            let app_tls = router.clone().layer(middleware::from_fn(mark_https));
                            let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(cfg)
                                .acceptor(axum_server::accept::NoDelayAcceptor::new());
                            https_url = Some(format!("https://{}:{}", ts.as_ref().unwrap().1.as_ref().unwrap(), port + 1));
                            tokio::spawn(async move {
                                let srv = axum_server::bind(tls_addr)
                                    .acceptor(acceptor)
                                    .serve(app_tls.into_make_service());
                                if let Err(e) = srv.await {
                                    eprintln!("HTTPS sunucusu durdu: {e}");
                                }
                            });
                        }
                        Err(e) => println!("[https] sertifika okunamadi: {e}"),
                    }
                }
                Ok(Err(e)) => println!(
                    "[https] Tailscale sertifikasi alinamadi: {e}\n        Oyun akisi (donanim H.264) icin Tailscale yonetim panelinde DNS > \"HTTPS Certificates\" ayarini acin:\n        https://login.tailscale.com/admin/dns\n"
                ),
                Err(_) => {}
            }
        }

        println!("Uzaktan Kontrol v{} calisiyor.", env!("CARGO_PKG_VERSION"));
        if let Some((ip, name)) = &ts {
            let url = format!("http://{}:{port}", name.clone().unwrap_or_else(|| ip.to_string()));
            match &https_url {
                Some(h) => {
                    println!("  Telefondan (Tailscale acikken), oyun akisi icin:\n\n  {h}\n\n  Yedek (yalnizca uyumlu mod): {url}\n");
                    print_qr(h);
                }
                None => {
                    println!("  Telefondan (Tailscale acikken):\n\n  {url}\n  http://{ip}:{port}\n");
                    print_qr(&url);
                }
            }
        } else {
            println!("  Bu bilgisayardan : http://localhost:{port}");
        }
        if lan && ts.is_none() {
            println!("  Ag / Tailscale   : http://<bu-bilgisayarin-IP-adresi>:{port}");
        }
        println!("  Kapatmak icin    : Ctrl+C\n");
        let _ = std::io::stdout().flush();

        if ts.is_some() {
            if let Ok(l) = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await {
                let local_router = router.clone();
                tokio::spawn(async move {
                    let _ = axum::serve(l, local_router).tcp_nodelay(true).await;
                });
            }
        }
        if tunnel {
            tokio::spawn(run_tunnel(port));
        }
        let serve = axum::serve(listener, router).tcp_nodelay(true).with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        if let Err(e) = serve.await {
            eprintln!("Sunucu hatasi: {e}");
        }
    });
}
