//! Physical input and pixels, on the session's X display: XTEST for the
//! pointer and keys, the core keyboard map to find each key, and a capture
//! of the root window. Used only when a call asks for physical input, for
//! key presses, and for screenshots.

use crate::envelope::{Code, Failure};
use crate::keys::{Combo, keysym_for_char};
use crate::session::Session;
use std::path::Path;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, ImageFormat, ImageOrder,
    KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

pub struct Display {
    conn: RustConnection,
    root: Window,
    width: u16,
    height: u16,
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
}

fn x_failure(what: &str, e: impl std::fmt::Display) -> Failure {
    Failure::refused(Code::BusUnavailable, format!("X display: {what}: {e}"))
}

/// A failure after input may already have reached the display.
fn sent_failure(what: &str, e: impl std::fmt::Display) -> Failure {
    Failure::uncertain(Code::ActionFailed, format!("X display: {what}: {e}"))
}

impl Display {
    pub fn connect(session: &Session) -> Result<Display, Failure> {
        let (conn, screen) =
            x11rb::connect(Some(&session.display)).map_err(|e| x_failure("connect", e))?;
        let setup = conn.setup();
        let screen = &setup.roots[screen];
        let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
        let (min_keycode, max_keycode) = (setup.min_keycode, setup.max_keycode);
        conn.xtest_get_version(2, 2)
            .map_err(|e| x_failure("XTEST", e))?
            .reply()
            .map_err(|e| x_failure("XTEST", e))?;
        let map = conn
            .get_keyboard_mapping(min_keycode, max_keycode - min_keycode + 1)
            .map_err(|e| x_failure("keyboard map", e))?
            .reply()
            .map_err(|e| x_failure("keyboard map", e))?;
        Ok(Display {
            conn,
            root,
            width,
            height,
            min_keycode,
            keysyms_per_keycode: usize::from(map.keysyms_per_keycode),
            keysyms: map.keysyms,
        })
    }

    /// The keycode that produces `keysym`, and whether Shift is needed.
    fn keycode(&self, keysym: u32) -> Option<(u8, bool)> {
        let per = self.keysyms_per_keycode.max(1);
        for level in 0..per.min(2) {
            for (i, chunk) in self.keysyms.chunks(per).enumerate() {
                if chunk.get(level) == Some(&keysym) {
                    let code = u8::try_from(i).ok()?.checked_add(self.min_keycode)?;
                    return Some((code, level == 1));
                }
            }
        }
        None
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), Failure> {
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)
            .map_err(|e| sent_failure("input", e))?;
        Ok(())
    }

    /// Waits until the display has processed everything sent so far.
    fn sync(&self) -> Result<(), Failure> {
        self.conn
            .get_input_focus()
            .map_err(|e| sent_failure("sync", e))?
            .reply()
            .map_err(|e| sent_failure("sync", e))?;
        Ok(())
    }

    pub fn click(&self, x: i32, y: i32, button: u8) -> Result<(), Failure> {
        let inside = |v: i32, max: u16| {
            i16::try_from(v)
                .ok()
                .filter(|v| *v >= 0 && (*v as i32) < i32::from(max))
        };
        let (Some(x), Some(y)) = (inside(x, self.width), inside(y, self.height)) else {
            return Err(Failure::refused(
                Code::ActionNotSupported,
                format!("({x}, {y}) is off the screen"),
            ));
        };
        self.fake(MOTION_NOTIFY_EVENT, 0, x, y)?;
        self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
        self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
        self.sync()
    }

    /// Presses a combination: modifiers down, the key, everything up.
    /// Checks the policy and finds every key before sending anything.
    pub fn press(&self, combo: &Combo) -> Result<(), Failure> {
        combo.check_policy()?;
        let missing = |what: &str| {
            Failure::refused(
                Code::ActionNotSupported,
                format!("the keyboard map has no key for {what}"),
            )
        };
        let (key, needs_shift) = self
            .keycode(combo.keysym)
            .ok_or_else(|| missing(&combo.key))?;
        let mut held = Vec::new();
        for m in &combo.modifiers {
            held.push(
                self.keycode(m.keysym())
                    .ok_or_else(|| missing(&format!("{m:?}")))?
                    .0,
            );
        }
        if needs_shift && !combo.modifiers.contains(&crate::keys::Modifier::Shift) {
            held.push(
                self.keycode(crate::keys::Modifier::Shift.keysym())
                    .ok_or_else(|| missing("Shift"))?
                    .0,
            );
        }
        for &code in &held {
            self.fake(KEY_PRESS_EVENT, code, 0, 0)?;
        }
        self.fake(KEY_PRESS_EVENT, key, 0, 0)?;
        self.fake(KEY_RELEASE_EVENT, key, 0, 0)?;
        for &code in held.iter().rev() {
            self.fake(KEY_RELEASE_EVENT, code, 0, 0)?;
        }
        self.sync()
    }

    /// Types text into whatever has the keyboard focus. Every character is
    /// looked up first: one the keyboard map can't type refuses the whole
    /// call before any key is sent.
    pub fn type_text(&self, text: &str) -> Result<(), Failure> {
        let shift = self.keycode(crate::keys::Modifier::Shift.keysym());
        let mut keys = Vec::new();
        for c in text.chars() {
            let sym = keysym_for_char(c).ok_or_else(|| {
                Failure::refused(
                    Code::ActionNotSupported,
                    format!("cannot type {c:?} with physical keys"),
                )
            })?;
            let (code, needs_shift) = self.keycode(sym).ok_or_else(|| {
                Failure::refused(
                    Code::ActionNotSupported,
                    format!("the keyboard map has no key for {c:?}"),
                )
            })?;
            if needs_shift && shift.is_none() {
                return Err(Failure::refused(
                    Code::ActionNotSupported,
                    "the keyboard map has no Shift key",
                ));
            }
            keys.push((code, needs_shift));
        }
        for (code, needs_shift) in keys {
            let shift = shift.map(|(s, _)| s).filter(|_| needs_shift);
            if let Some(s) = shift {
                self.fake(KEY_PRESS_EVENT, s, 0, 0)?;
            }
            self.fake(KEY_PRESS_EVENT, code, 0, 0)?;
            self.fake(KEY_RELEASE_EVENT, code, 0, 0)?;
            if let Some(s) = shift {
                self.fake(KEY_RELEASE_EVENT, s, 0, 0)?;
            }
        }
        self.sync()
    }

    /// Writes the whole screen to `out` as a PNG; returns its size.
    pub fn screenshot(&self, out: &Path) -> Result<(u16, u16), Failure> {
        let image = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                self.width,
                self.height,
                !0,
            )
            .map_err(|e| x_failure("capture", e))?
            .reply()
            .map_err(|e| x_failure("capture", e))?;
        let pixels = usize::from(self.width) * usize::from(self.height);
        if image.data.len() < pixels * 4 {
            return Err(Failure::refused(
                Code::ActionNotSupported,
                format!(
                    "capture: depth {} is not a 32-bit-per-pixel display",
                    image.depth
                ),
            ));
        }
        let lsb = self.conn.setup().image_byte_order == ImageOrder::LSB_FIRST;
        let mut rgb = Vec::with_capacity(pixels * 3);
        for px in image.data.as_chunks::<4>().0.iter().take(pixels) {
            if lsb {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            } else {
                rgb.extend_from_slice(&[px[1], px[2], px[3]]);
            }
        }
        let file = std::fs::File::create(out)
            .map_err(|e| Failure::refused(Code::Internal, format!("{}: {e}", out.display())))?;
        let mut encoder = png::Encoder::new(
            std::io::BufWriter::new(file),
            u32::from(self.width),
            u32::from(self.height),
        );
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| Failure::refused(Code::Internal, format!("png: {e}")))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| Failure::refused(Code::Internal, format!("png: {e}")))?;
        Ok((self.width, self.height))
    }
}
