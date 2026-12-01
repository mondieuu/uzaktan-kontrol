//! Fare ve klavye girdisi (SendInput).

use std::mem::size_of;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

#[inline]
fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, size_of::<INPUT>() as i32);
    }
}

#[inline]
fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[inline]
fn kbd(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Sanal masaustu (tum monitorler) piksel koordinatina git.
pub fn move_abs(x: i32, y: i32) {
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    let x = x.clamp(vx, vx + vw - 1);
    let y = y.clamp(vy, vy + vh - 1);
    let nx = ((x - vx) as i64 * 65535 / (vw - 1) as i64) as i32;
    let ny = ((y - vy) as i64 * 65535 / (vh - 1) as i64) as i32;
    send(&[mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        nx,
        ny,
        0,
    )]);
}

/// Ham goreli hareket: oyunlar kamerayi bununla cevirir (imlec konumuna bakmazlar).
pub fn move_raw(dx: i32, dy: i32) {
    if dx != 0 || dy != 0 {
        send(&[mouse(MOUSEEVENTF_MOVE, dx, dy, 0)]);
    }
}

pub fn move_rel(dx: i32, dy: i32) {
    let (x, y) = cursor_pos();
    move_abs(x + dx, y + dy);
}

/// b: 0 sol, 1 sag, 2 orta.
pub fn button(b: u8, down: bool) {
    let f = match (b, down) {
        (0, true) => MOUSEEVENTF_LEFTDOWN,
        (0, false) => MOUSEEVENTF_LEFTUP,
        (1, true) => MOUSEEVENTF_RIGHTDOWN,
        (1, false) => MOUSEEVENTF_RIGHTUP,
        (2, true) => MOUSEEVENTF_MIDDLEDOWN,
        (2, false) => MOUSEEVENTF_MIDDLEUP,
        _ => return,
    };
    send(&[mouse(f, 0, 0, 0)]);
}

pub fn click(b: u8, n: u8) {
    for _ in 0..n.clamp(1, 3) {
        button(b, true);
        button(b, false);
    }
}

pub fn scroll(dx: i32, dy: i32) {
    if dy != 0 {
        send(&[mouse(MOUSEEVENTF_WHEEL, 0, 0, dy)]);
    }
    if dx != 0 {
        send(&[mouse(MOUSEEVENTF_HWHEEL, 0, 0, dx)]);
    }
}

fn named_vk(name: &str) -> Option<(u16, bool)> {
    // (sanal tus kodu, genisletilmis tus mu)
    Some(match name {
        "enter" => (0x0D, false),
        "esc" => (0x1B, false),
        "tab" => (0x09, false),
        "backspace" => (0x08, false),
        "space" => (0x20, false),
        "delete" => (0x2E, true),
        "insert" => (0x2D, true),
        "home" => (0x24, true),
        "end" => (0x23, true),
        "pgup" => (0x21, true),
        "pgdn" => (0x22, true),
        "left" => (0x25, true),
        "up" => (0x26, true),
        "right" => (0x27, true),
        "down" => (0x28, true),
        "ctrl" => (0x11, false),
        "alt" => (0x12, false),
        "shift" => (0x10, false),
        "win" => (0x5B, true),
        "printscreen" => (0x2C, true),
        "capslock" => (0x14, false),
        "volup" => (0xAF, true),
        "voldown" => (0xAE, true),
        "mute" => (0xAD, true),
        "playpause" => (0xB3, true),
        "next" => (0xB0, true),
        "prev" => (0xB1, true),
        _ => {
            let n = name.strip_prefix('f')?.parse::<u16>().ok()?;
            if !(1..=24).contains(&n) {
                return None;
            }
            (0x70 + n - 1, false)
        }
    })
}

fn vk_event(vk: u16, ext: bool, down: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut f = KEYBD_EVENT_FLAGS(0);
    if ext {
        f |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        f |= KEYEVENTF_KEYUP;
    }
    kbd(vk, scan, f)
}

/// Bir tusa (istege bagli ctrl/alt/shift/win ile) bas ve birak.
pub fn key(name: &str, mods: &[String]) {
    let mut mod_vks: Vec<(u16, bool)> = Vec::with_capacity(4);
    for m in mods {
        if let Some(v) = named_vk(m) {
            if matches!(v.0, 0x10 | 0x11 | 0x12 | 0x5B) && !mod_vks.contains(&v) {
                mod_vks.push(v);
            }
        }
    }
    let lower = name.to_lowercase();
    let target = if let Some(v) = named_vk(&lower) {
        v
    } else {
        let mut chars = name.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return;
        };
        let mut buf = [0u16; 2];
        let units = c.encode_utf16(&mut buf);
        if units.len() != 1 {
            return;
        }
        let r = unsafe { VkKeyScanW(units[0]) };
        if r == -1 {
            if mod_vks.is_empty() {
                text(name);
            }
            return;
        }
        let state = (r as u16 >> 8) as u8;
        for (bit, vk) in [(1u8, 0x10u16), (2, 0x11), (4, 0x12)] {
            if state & bit != 0 && !mod_vks.contains(&(vk, false)) {
                mod_vks.push((vk, false));
            }
        }
        ((r as u16) & 0xFF, false)
    };

    let mut seq: Vec<INPUT> = Vec::with_capacity(mod_vks.len() * 2 + 2);
    for &(vk, ext) in &mod_vks {
        seq.push(vk_event(vk, ext, true));
    }
    seq.push(vk_event(target.0, target.1, true));
    seq.push(vk_event(target.0, target.1, false));
    for &(vk, ext) in mod_vks.iter().rev() {
        seq.push(vk_event(vk, ext, false));
    }
    send(&seq);
}

/// Klavye duzeninden bagimsiz, Unicode metin yaz.
pub fn text(s: &str) {
    let mut seq: Vec<INPUT> = Vec::with_capacity(s.len() * 2);
    for c in s.chars() {
        match c {
            '\r' => {}
            '\n' => {
                seq.push(vk_event(0x0D, false, true));
                seq.push(vk_event(0x0D, false, false));
            }
            '\t' => {
                seq.push(vk_event(0x09, false, true));
                seq.push(vk_event(0x09, false, false));
            }
            _ => {
                let mut buf = [0u16; 2];
                for &u in c.encode_utf16(&mut buf).iter() {
                    seq.push(kbd(0, u, KEYEVENTF_UNICODE));
                    seq.push(kbd(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
    }
    for chunk in seq.chunks(64) {
        send(chunk);
    }
}

pub fn backspace(n: u32) {
    let mut seq: Vec<INPUT> = Vec::with_capacity(n as usize * 2);
    for _ in 0..n.min(500) {
        seq.push(vk_event(0x08, false, true));
        seq.push(vk_event(0x08, false, false));
    }
    send(&seq);
}
