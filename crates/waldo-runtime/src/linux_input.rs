//! Mouse and keyboard events on Linux, injected directly through `/dev/uinput`.
//!
//! Pure Rust ioctls with zero extra dependencies. Every function that injects
//! input takes a [`Ticket`] that only [`crate::gate::admit`] can mint, so code
//! that skips the gate does not compile.

use crate::gate::Ticket;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::raw::{c_int, c_long, c_ulong};
use std::thread::sleep;
use std::time::Duration;

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

// Verified against /usr/include/linux/uinput.h and input-event-codes.h
const UI_SET_EVBIT: c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: c_ulong = 0x4004_5565;
const UI_SET_RELBIT: c_ulong = 0x4004_5566;
const UI_SET_ABSBIT: c_ulong = 0x4004_5567;
const UI_SET_PROPBIT: c_ulong = 0x4004_556e;
const UI_DEV_CREATE: c_ulong = 0x5501;
const UI_DEV_DESTROY: c_ulong = 0x5502;
const UI_DEV_SETUP: c_ulong = 0x405c_5503;
const UI_ABS_SETUP: c_ulong = 0x401c_5504;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0x00;

const INPUT_PROP_DIRECT: c_int = 0x01;
const BUS_USB: u16 = 0x03;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MAX: i32 = 32767;

const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;

const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_LEFTALT: u16 = 56;
const KEY_LEFTMETA: u16 = 125;

pub const MOD_CTRL: u64 = 1 << 0;
pub const MOD_ALT: u64 = 1 << 1;
pub const MOD_SHIFT: u64 = 1 << 2;
pub const MOD_CMD: u64 = 1 << 3;
pub const MOD_FN: u64 = 1 << 4;

#[repr(C)]
struct InputEvent {
    tv_sec: c_long,
    tv_usec: c_long,
    kind: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsinfo,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// One key press with its modifiers.
#[derive(Clone, Debug, PartialEq)]
pub struct Chord {
    pub flags: u64,
    pub code: u16,
    /// Canonical spelling, such as `ctrl+shift+d` or `cmd+s`. Gate rules match on this.
    pub name: String,
    /// The key alone, such as `d` or `return`.
    pub key: String,
}

/// True when this process can open `/dev/uinput` to inject real HID input.
pub fn can_post() -> bool {
    OpenOptions::new().write(true).open("/dev/uinput").is_ok()
}

fn ms(n: u64) {
    sleep(Duration::from_millis(n));
}

fn write_ev(file: &mut File, kind: u16, code: u16, value: i32) {
    let ev = InputEvent { tv_sec: 0, tv_usec: 0, kind, code, value };
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (&ev as *const InputEvent) as *const u8,
            std::mem::size_of::<InputEvent>(),
        )
    };
    let _ = file.write_all(bytes);
}

fn syn(file: &mut File) {
    write_ev(file, EV_SYN, SYN_REPORT, 0);
}

fn make_setup(name: &str, product: u16) -> UinputSetup {
    let mut buf = [0u8; 80];
    let bytes = name.as_bytes();
    let n = bytes.len().min(79);
    buf[..n].copy_from_slice(&bytes[..n]);
    UinputSetup {
        id: InputId { bustype: BUS_USB, vendor: 0x1a6e, product, version: 1 },
        name: buf,
        ff_effects_max: 0,
    }
}

fn create_pointer() -> Result<File, String> {
    let f = OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .map_err(|e| format!("Could not open /dev/uinput: {e}. Make sure your user is in the `input` group."))?;
    let fd = f.as_raw_fd();
    unsafe {
        ioctl(fd, UI_SET_EVBIT, EV_KEY as c_int);
        ioctl(fd, UI_SET_EVBIT, EV_ABS as c_int);
        ioctl(fd, UI_SET_EVBIT, EV_REL as c_int);
        ioctl(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT);
        ioctl(fd, UI_SET_KEYBIT, BTN_LEFT as c_int);
        ioctl(fd, UI_SET_KEYBIT, BTN_RIGHT as c_int);
        ioctl(fd, UI_SET_KEYBIT, BTN_MIDDLE as c_int);
        ioctl(fd, UI_SET_RELBIT, REL_WHEEL as c_int);
        ioctl(fd, UI_SET_RELBIT, REL_HWHEEL as c_int);
        ioctl(fd, UI_SET_ABSBIT, ABS_X as c_int);
        ioctl(fd, UI_SET_ABSBIT, ABS_Y as c_int);
        for code in [ABS_X, ABS_Y] {
            let abs = UinputAbsSetup {
                code,
                _pad: 0,
                absinfo: InputAbsinfo {
                    value: 0,
                    minimum: 0,
                    maximum: ABS_MAX,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                },
            };
            if ioctl(fd, UI_ABS_SETUP, &abs as *const UinputAbsSetup) != 0 {
                return Err("uinput UI_ABS_SETUP failed for pointer".into());
            }
        }
        let setup = make_setup("waldo-virtual-pointer", 0x0001);
        if ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) != 0 {
            return Err("uinput UI_DEV_SETUP failed for pointer".into());
        }
        if ioctl(fd, UI_DEV_CREATE) != 0 {
            return Err("uinput UI_DEV_CREATE failed for pointer".into());
        }
    }
    Ok(f)
}

fn create_keyboard() -> Result<File, String> {
    let f = OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .map_err(|e| format!("Could not open /dev/uinput: {e}. Make sure your user is in the `input` group."))?;
    let fd = f.as_raw_fd();
    unsafe {
        ioctl(fd, UI_SET_EVBIT, EV_KEY as c_int);
        for code in 1..=248 {
            ioctl(fd, UI_SET_KEYBIT, code as c_int);
        }
        let setup = make_setup("waldo-virtual-keyboard", 0x0002);
        if ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) != 0 {
            return Err("uinput UI_DEV_SETUP failed for keyboard".into());
        }
        if ioctl(fd, UI_DEV_CREATE) != 0 {
            return Err("uinput UI_DEV_CREATE failed for keyboard".into());
        }
    }
    Ok(f)
}

/// Persistent virtual HID pointer + keyboard backed by Linux `/dev/uinput`.
/// Kept alive for the lifetime of an `Executor` so libinput discovers it once.
pub struct VirtualHid {
    pointer: File,
    keyboard: File,
}

impl VirtualHid {
    pub fn open() -> Result<VirtualHid, String> {
        let pointer = create_pointer()?;
        let keyboard = create_keyboard()?;
        // Give udev + libinput a moment to attach both virtual devices once.
        ms(220);
        Ok(VirtualHid { pointer, keyboard })
    }

    fn abs_pos(norm: f64) -> i32 {
        (norm.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32
    }

    fn move_raw(&mut self, norm_x: f64, norm_y: f64) {
        let ax = Self::abs_pos(norm_x);
        let ay = Self::abs_pos(norm_y);
        write_ev(&mut self.pointer, EV_ABS, ABS_X, ax);
        write_ev(&mut self.pointer, EV_ABS, ABS_Y, ay);
        syn(&mut self.pointer);
    }

    fn hold_mods(&mut self, flags: u64, down: bool) {
        let v = if down { 1 } else { 0 };
        let list = [
            (MOD_CTRL, KEY_LEFTCTRL),
            (MOD_ALT, KEY_LEFTALT),
            (MOD_SHIFT, KEY_LEFTSHIFT),
            (MOD_CMD, KEY_LEFTMETA),
        ];
        let mut any = false;
        if down {
            for (bit, code) in list {
                if flags & bit != 0 {
                    write_ev(&mut self.keyboard, EV_KEY, code, v);
                    any = true;
                }
            }
        } else {
            for (bit, code) in list.into_iter().rev() {
                if flags & bit != 0 {
                    write_ev(&mut self.keyboard, EV_KEY, code, v);
                    any = true;
                }
            }
        }
        if any {
            syn(&mut self.keyboard);
            ms(10);
        }
    }

    fn tap_key(&mut self, code: u16, flags: u64) {
        self.hold_mods(flags, true);
        write_ev(&mut self.keyboard, EV_KEY, code, 1);
        syn(&mut self.keyboard);
        ms(10);
        write_ev(&mut self.keyboard, EV_KEY, code, 0);
        syn(&mut self.keyboard);
        ms(10);
        self.hold_mods(flags, false);
    }

    pub fn move_to(&mut self, _t: &Ticket, norm_x: f64, norm_y: f64) {
        self.move_raw(norm_x, norm_y);
    }

    pub fn click(
        &mut self,
        _t: &Ticket,
        norm_x: f64,
        norm_y: f64,
        button: Button,
        count: u32,
        flags: u64,
    ) {
        let btn = match button {
            Button::Left => BTN_LEFT,
            Button::Right => BTN_RIGHT,
            Button::Middle => BTN_MIDDLE,
        };
        self.move_raw(norm_x, norm_y);
        ms(35);
        self.hold_mods(flags, true);
        for _ in 0..count.clamp(1, 3) {
            write_ev(&mut self.pointer, EV_KEY, btn, 1);
            syn(&mut self.pointer);
            ms(25);
            write_ev(&mut self.pointer, EV_KEY, btn, 0);
            syn(&mut self.pointer);
            ms(45);
        }
        self.hold_mods(flags, false);
    }

    pub fn drag(&mut self, _t: &Ticket, from: (f64, f64), to: (f64, f64)) {
        self.move_raw(from.0, from.1);
        ms(50);
        write_ev(&mut self.pointer, EV_KEY, BTN_LEFT, 1);
        syn(&mut self.pointer);
        ms(90);
        let steps = 16;
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            self.move_raw(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            ms(14);
        }
        ms(90);
        write_ev(&mut self.pointer, EV_KEY, BTN_LEFT, 0);
        syn(&mut self.pointer);
    }

    /// Positive `dy` scrolls down (shows what is further down the page).
    pub fn scroll(&mut self, _t: &Ticket, dx: i32, dy: i32) {
        let (mut rx, mut ry) = (dx, dy);
        while rx != 0 || ry != 0 {
            let sx = rx.clamp(-3, 3);
            let sy = ry.clamp(-3, 3);
            if sy != 0 {
                write_ev(&mut self.pointer, EV_REL, REL_WHEEL, -sy);
            }
            if sx != 0 {
                write_ev(&mut self.pointer, EV_REL, REL_HWHEEL, sx);
            }
            syn(&mut self.pointer);
            rx -= sx;
            ry -= sy;
            ms(20);
        }
    }

    pub fn press(&mut self, _t: &Ticket, chord: &Chord) {
        self.tap_key(chord.code, chord.flags);
    }

    /// Types plain text. ASCII characters use US layout keycodes directly;
    /// non-ASCII characters fall back to GTK/IBus Ctrl+Shift+U Unicode entry.
    pub fn type_text(&mut self, _t: &Ticket, text: &str) {
        for ch in text.chars() {
            match us_key(ch) {
                Some((code, shift)) => {
                    let flags = if shift { MOD_SHIFT } else { 0 };
                    self.tap_key(code, flags);
                    ms(4);
                }
                None => {
                    // Standard Linux/GTK/IBus Unicode input: Ctrl+Shift+U <hex> Space
                    let u_code = key_code("u").map(|(c, _)| c).unwrap_or(22);
                    let space_code = key_code("space").map(|(c, _)| c).unwrap_or(57);
                    self.tap_key(u_code, MOD_CTRL | MOD_SHIFT);
                    ms(12);
                    let hex = format!("{:x}", ch as u32);
                    for h in hex.chars() {
                        if let Some((c, _)) = us_key(h) {
                            self.tap_key(c, 0);
                            ms(4);
                        }
                    }
                    self.tap_key(space_code, 0);
                    ms(16);
                }
            }
        }
    }
}

impl Drop for VirtualHid {
    fn drop(&mut self) {
        unsafe {
            ioctl(self.pointer.as_raw_fd(), UI_DEV_DESTROY);
            ioctl(self.keyboard.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

pub fn modifier_flags(names: &[String]) -> Result<u64, String> {
    let mut flags = 0;
    for n in names {
        flags |= modifier(n).ok_or_else(|| format!("unknown modifier \"{n}\""))?;
    }
    Ok(flags)
}

fn modifier(name: &str) -> Option<u64> {
    Some(match name.trim().to_lowercase().as_str() {
        "cmd" | "command" | "meta" | "super" | "⌘" => MOD_CMD,
        "shift" | "⇧" => MOD_SHIFT,
        "alt" | "option" | "opt" | "⌥" => MOD_ALT,
        "ctrl" | "control" | "⌃" => MOD_CTRL,
        "fn" => MOD_FN,
        _ => return None,
    })
}

/// Linux evdev key codes for the US layout, by canonical key name.
fn key_code(name: &str) -> Option<(u16, &'static str)> {
    const NAMED: &[(&[&str], u16)] = &[
        (&["return", "enter"], 28),
        (&["tab"], 15),
        (&["space", "spacebar"], 57),
        (&["delete", "backspace"], 14),
        (&["forwarddelete", "del"], 111),
        (&["escape", "esc"], 1),
        (&["left"], 105),
        (&["right"], 106),
        (&["down"], 108),
        (&["up"], 103),
        (&["home"], 102),
        (&["end"], 107),
        (&["pageup"], 104),
        (&["pagedown"], 109),
        (&["f1"], 59),
        (&["f2"], 60),
        (&["f3"], 61),
        (&["f4"], 62),
        (&["f5"], 63),
        (&["f6"], 64),
        (&["f7"], 65),
        (&["f8"], 66),
        (&["f9"], 67),
        (&["f10"], 68),
        (&["f11"], 87),
        (&["f12"], 88),
        (&["1"], 2),
        (&["2"], 3),
        (&["3"], 4),
        (&["4"], 5),
        (&["5"], 6),
        (&["6"], 7),
        (&["7"], 8),
        (&["8"], 9),
        (&["9"], 10),
        (&["0"], 11),
        (&["-", "minus"], 12),
        (&["=", "equals"], 13),
        (&["q"], 16),
        (&["w"], 17),
        (&["e"], 18),
        (&["r"], 19),
        (&["t"], 20),
        (&["y"], 21),
        (&["u"], 22),
        (&["i"], 23),
        (&["o"], 24),
        (&["p"], 25),
        (&["["], 26),
        (&["]"], 27),
        (&["a"], 30),
        (&["s"], 31),
        (&["d"], 32),
        (&["f"], 33),
        (&["g"], 34),
        (&["h"], 35),
        (&["j"], 36),
        (&["k"], 37),
        (&["l"], 38),
        (&[";", "semicolon"], 39),
        (&["'", "quote"], 40),
        (&["`", "grave", "backtick"], 41),
        (&["\\", "backslash"], 43),
        (&["z"], 44),
        (&["x"], 45),
        (&["c"], 46),
        (&["v"], 47),
        (&["b"], 48),
        (&["n"], 49),
        (&["m"], 50),
        (&[",", "comma"], 51),
        (&[".", "period"], 52),
        (&["/", "slash"], 53),
    ];
    for (names, code) in NAMED {
        if names.contains(&name) {
            return Some((*code, names[0]));
        }
    }
    None
}

fn us_key(ch: char) -> Option<(u16, bool)> {
    const SHIFTED: &[(char, char)] = &[
        ('!', '1'), ('@', '2'), ('#', '3'), ('$', '4'), ('%', '5'), ('^', '6'), ('&', '7'),
        ('*', '8'), ('(', '9'), (')', '0'), ('_', '-'), ('+', '='), ('{', '['), ('}', ']'),
        ('|', '\\'), (':', ';'), ('"', '\''), ('<', ','), ('>', '.'), ('?', '/'), ('~', '`'),
    ];
    if ch == ' ' {
        return Some((57, false));
    }
    if ch.is_ascii_uppercase() {
        let lower = ch.to_ascii_lowercase().to_string();
        return key_code(&lower).map(|(code, _)| (code, true));
    }
    if let Some((_, base)) = SHIFTED.iter().find(|(s, _)| *s == ch) {
        return key_code(&base.to_string()).map(|(code, _)| (code, true));
    }
    if ch.is_ascii_lowercase() || ch.is_ascii_digit() || "-=[]\\;',./`".contains(ch) {
        return key_code(&ch.to_string()).map(|(code, _)| (code, false));
    }
    None
}

/// Parses `ctrl+shift+d`, `cmd+s`, `escape`, `ctrl+alt+delete`, or `ctrl++`.
pub fn parse_chord(input: &str) -> Result<Chord, String> {
    let s = input.trim().to_lowercase();
    if s.is_empty() {
        return Err("empty key".into());
    }
    let (mods_part, key_part): (&str, &str) = if s == "+" {
        ("", "+")
    } else if let Some(rest) = s.strip_suffix("++") {
        (rest, "+")
    } else {
        match s.rfind('+') {
            Some(i) => (&s[..i], &s[i + 1..]),
            None => ("", s.as_str()),
        }
    };
    let mut flags = 0u64;
    for m in mods_part.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        flags |= modifier(m).ok_or_else(|| format!("unknown modifier \"{m}\" in \"{input}\""))?;
    }
    let key_part = key_part.trim();
    let (code, key) = if key_part == "+" || key_part == "plus" {
        flags |= MOD_SHIFT;
        (13, "=")
    } else {
        key_code(key_part).ok_or_else(|| format!("unknown key \"{key_part}\" in \"{input}\""))?
    };
    let mut name = String::new();
    for (bit, label) in [
        (MOD_CTRL, "ctrl"),
        (MOD_ALT, "alt"),
        (MOD_SHIFT, "shift"),
        (MOD_CMD, "cmd"),
        (MOD_FN, "fn"),
    ] {
        if flags & bit != 0 {
            name.push_str(label);
            name.push('+');
        }
    }
    name.push_str(key);
    Ok(Chord { flags, code, name, key: key.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_chords_parse_canonically() {
        let a = parse_chord("Cmd+Shift+D").unwrap();
        let b = parse_chord("shift + super + d").unwrap();
        assert_eq!(a.name, "shift+cmd+d");
        assert_eq!(a, b);
        assert_eq!(a.code, 32);
        assert_eq!(parse_chord("enter").unwrap().name, "return");
        assert_eq!(parse_chord("esc").unwrap().name, "escape");
        assert_eq!(parse_chord("backspace").unwrap().name, "delete");
        assert_eq!(parse_chord("ctrl++").unwrap().name, "ctrl+shift+=");
    }

    #[test]
    fn linux_us_keys_map_ascii() {
        assert_eq!(us_key('a'), Some((30, false)));
        assert_eq!(us_key('A'), Some((30, true)));
        assert_eq!(us_key('0'), Some((11, false)));
        assert_eq!(us_key('+'), Some((13, true)));
        assert_eq!(us_key(' '), Some((57, false)));
        assert_eq!(us_key('é'), None);
    }

    #[test]
    fn uinput_struct_sizes_match_kernel() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<UinputAbsSetup>(), 28);
    }
}
