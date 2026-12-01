//! Parola (Argon2id) ve oturum yonetimi.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::RngCore;
use sha2::{Digest, Sha256};

pub const MIN_PASSWORD_LEN: usize = 12;
const SESSION_SECS: u64 = 30 * 24 * 3600;
const MIN_ATTEMPT_GAP: Duration = Duration::from_secs(2);
const MAX_FAILS: u32 = 10;
const LOCK_TIME: Duration = Duration::from_secs(600);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn hash_password(pw: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

pub fn save_password(data: &Path, pw: &str) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    let hash = hash_password(pw)?;
    std::fs::write(data.join("parola.hash"), hash).map_err(|e| e.to_string())?;
    // Parola degisince eski oturumlarin hepsi gecersiz olsun.
    let _ = std::fs::remove_file(data.join("oturumlar.json"));
    Ok(())
}

#[derive(Default)]
struct Limiter {
    last: Option<Instant>,
    fails: u32,
    locked_until: Option<Instant>,
}

pub struct Auth {
    hash: String,
    sessions: Mutex<HashMap<String, u64>>,
    sessions_path: PathBuf,
    limiter: Mutex<Limiter>,
}

pub enum LoginError {
    /// Cok sik deneme; saniye cinsinden bekleme.
    Throttled(u64),
    Wrong,
}

impl Auth {
    pub fn load(data: &Path) -> Option<Auth> {
        let hash = std::fs::read_to_string(data.join("parola.hash")).ok()?;
        let hash = hash.trim().to_string();
        PasswordHash::new(&hash).ok()?;
        let sessions_path = data.join("oturumlar.json");
        let mut sessions: HashMap<String, u64> = std::fs::read(&sessions_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let t = now();
        sessions.retain(|_, exp| *exp > t);
        Some(Auth {
            hash,
            sessions: Mutex::new(sessions),
            sessions_path,
            limiter: Mutex::new(Limiter::default()),
        })
    }

    fn persist(&self, sessions: &HashMap<String, u64>) {
        if let Ok(b) = serde_json::to_vec(sessions) {
            let _ = std::fs::write(&self.sessions_path, b);
        }
    }

    /// Parolayi dogrular; basariliysa yeni oturum anahtari dondurur.
    /// Argon2 kasitli olarak yavastir, bu yuzden engelleyen is parcaciginda cagirin.
    pub fn login(&self, pw: &str) -> Result<String, LoginError> {
        {
            let mut l = self.limiter.lock().unwrap();
            let t = Instant::now();
            if let Some(until) = l.locked_until {
                if t < until {
                    return Err(LoginError::Throttled((until - t).as_secs() + 1));
                }
                l.locked_until = None;
            }
            if let Some(last) = l.last {
                if t.duration_since(last) < MIN_ATTEMPT_GAP {
                    return Err(LoginError::Throttled(MIN_ATTEMPT_GAP.as_secs()));
                }
            }
            l.last = Some(t);
        }
        let ok = PasswordHash::new(&self.hash)
            .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
            .unwrap_or(false);
        let mut l = self.limiter.lock().unwrap();
        if !ok {
            l.fails += 1;
            if l.fails >= MAX_FAILS {
                l.fails = 0;
                l.locked_until = Some(Instant::now() + LOCK_TIME);
            }
            return Err(LoginError::Wrong);
        }
        l.fails = 0;
        drop(l);

        let mut raw = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut raw);
        let token = hex::encode(raw);
        let mut s = self.sessions.lock().unwrap();
        let t = now();
        s.retain(|_, exp| *exp > t);
        s.insert(digest(&token), t + SESSION_SECS);
        self.persist(&s);
        Ok(token)
    }

    pub fn check(&self, token: Option<&str>) -> bool {
        let Some(token) = token else { return false };
        if token.len() != 64 {
            return false;
        }
        let s = self.sessions.lock().unwrap();
        s.get(&digest(token)).is_some_and(|exp| *exp > now())
    }

    pub fn logout(&self, token: Option<&str>, all: bool) {
        let mut s = self.sessions.lock().unwrap();
        if all {
            s.clear();
        } else if let Some(t) = token {
            s.remove(&digest(t));
        }
        self.persist(&s);
    }

    pub fn session_max_age() -> u64 {
        SESSION_SECS
    }
}
