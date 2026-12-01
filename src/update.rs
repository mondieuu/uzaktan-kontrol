//! Acilista GitHub'daki son surumu denetler; yenisi varsa indirir, SHA-256
//! ozetini dogrular ve calisan exe'nin yerine koyar.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// Surumlerin yayinlandigi GitHub deposu (sahip/ad).
pub const REPO: &str = "mondieuu/uzaktan-kontrol";
const EXE_ASSET: &str = "uzaktan-kontrol.exe";
const SUMS_ASSET: &str = "SHA256SUMS.txt";
const MAX_EXE: u64 = 200 * 1024 * 1024;

pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches(['v', 'V']).split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().unwrap_or("0").parse().ok()?;
    let c = it.next().unwrap_or("0").parse().ok()?;
    Some((a, b, c))
}

fn old_path(exe: &std::path::Path) -> PathBuf {
    exe.with_extension("eski.exe")
}

/// Onceki guncellemeden kalan eski exe'yi siler.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_path(&exe));
        let _ = std::fs::remove_file(exe.with_extension("yeni.exe"));
    }
}

fn get(agent: &ureq::Agent, url: &str) -> Result<ureq::Response, String> {
    agent
        .get(url)
        .set("User-Agent", "uzaktan-kontrol-guncelleyici")
        .set("Accept", "application/vnd.github+json, application/octet-stream;q=0.9, */*;q=0.5")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("HTTP {code}"),
            other => other.to_string(),
        })
}

/// Yeni surum kurulduysa surum adini dondurur. Guncel ise ya da hic surum yoksa None.
pub fn check_and_update() -> Result<Option<String>, String> {
    let current = parse_version(env!("CARGO_PKG_VERSION")).ok_or("gecersiz surum")?;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(30))
        .build();

    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = match get(&agent, &api) {
        Ok(r) => r,
        Err(e) if e == "HTTP 404" => return Ok(None), // henuz surum yayinlanmamis
        Err(e) => return Err(e),
    };
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().unwrap_or("");
    let latest = parse_version(tag).ok_or("surum etiketi okunamadi")?;
    if latest <= current {
        return Ok(None);
    }
    let asset_url = |name: &str| -> Option<String> {
        json["assets"].as_array()?.iter().find_map(|a| {
            (a["name"].as_str()? == name).then(|| a["browser_download_url"].as_str().map(str::to_string))?
        })
    };
    let exe_url = asset_url(EXE_ASSET).ok_or("surumde exe dosyasi yok")?;
    let sums_url = asset_url(SUMS_ASSET).ok_or("surumde SHA256SUMS dosyasi yok")?;
    for u in [&exe_url, &sums_url] {
        if !u.starts_with("https://github.com/") {
            return Err("beklenmeyen indirme adresi".into());
        }
    }

    let sums = get(&agent, &sums_url)?.into_string().map_err(|e| e.to_string())?;
    let expected = sums
        .lines()
        .find_map(|l| {
            let mut p = l.split_whitespace();
            let hash = p.next()?;
            let name = p.next()?.trim_start_matches('*');
            (name == EXE_ASSET).then(|| hash.to_lowercase())
        })
        .ok_or("SHA256SUMS icinde exe ozeti yok")?;

    println!("Yeni surum bulundu: {tag}. Indiriliyor...");
    let mut bytes = Vec::new();
    get(&agent, &exe_url)?
        .into_reader()
        .take(MAX_EXE)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() < 100_000 || &bytes[..2] != b"MZ" {
        return Err("indirilen dosya gecerli bir program degil".into());
    }
    if hex::encode(Sha256::digest(&bytes)) != expected {
        return Err("indirilen dosyanin ozeti uyusmuyor, guncelleme iptal edildi".into());
    }

    // Calisan exe silinemez ama yeniden adlandirilabilir.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = exe.with_extension("yeni.exe");
    let old = old_path(&exe);
    std::fs::write(&new, &bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(e.to_string());
    }
    Ok(Some(tag.to_string()))
}
