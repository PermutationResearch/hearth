//! The renderer for `html_render` pages
//! (docs/plans/html-render-static-snapshots.md, section 1).
//!
//! The control plane sends a page; `hearth-render-page`, run by the
//! socket-activated `hearth-render@.service` with no network, draws it in
//! headless Chromium and returns the DOM the page's scripts left, with its
//! height, for each colour scheme asked for. What comes back is the page's
//! own output and is untrusted: the control plane sanitizes it
//! (`hearth-render-sanitize`) before anyone sees it.
//!
//! One request and one reply per connection, each a frame: a 4-byte
//! big-endian length, then that many bytes of JSON.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

mod draw;

pub use draw::{Chromium, draw};

/// The largest page the renderer accepts (the control plane's
/// `MAX_HTML_BYTES` plus Hearth's theme and d3, which it adds).
pub const MAX_HTML_BYTES: usize = 1024 * 1024;

/// The largest DOM read back from Chromium for one scheme.
pub const MAX_DOM_BYTES: usize = 4 * 1024 * 1024;

/// The narrowest page drawn, in CSS pixels.
pub const MIN_WIDTH: u32 = 200;
/// The widest page drawn, in CSS pixels.
pub const MAX_WIDTH: u32 = 2000;

/// The largest frame either side reads: a request, or a reply with both
/// schemes' DOMs. A one-byte control character can expand to six JSON bytes
/// (for example, `\u0001`), so budget for the worst case for each DOM.
const MAX_FRAME_BYTES: usize = 2 * MAX_DOM_BYTES * 6 + 64 * 1024;

/// The reader's colour scheme the page is drawn for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    /// Render with the light color scheme.
    Light,
    /// Render with the dark color scheme.
    Dark,
}

/// A page to draw. Built only through [`Request::new`], so a request the
/// renderer reads off the socket is as valid as one the control plane made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawRequest")]
pub struct Request {
    html: String,
    width: u32,
    schemes: Vec<Scheme>,
}

#[derive(Deserialize)]
struct RawRequest {
    html: String,
    width: u32,
    schemes: Vec<Scheme>,
}

impl TryFrom<RawRequest> for Request {
    type Error = String;

    fn try_from(raw: RawRequest) -> Result<Self, String> {
        Request::new(raw.html, raw.width, raw.schemes)
    }
}

impl Request {
    /// A page, the width to draw it at, and the schemes to draw it in (one
    /// or both, each once).
    pub fn new(html: String, width: u32, schemes: Vec<Scheme>) -> Result<Self, String> {
        if html.is_empty() || html.len() > MAX_HTML_BYTES {
            return Err(format!("a page must be 1 to {MAX_HTML_BYTES} bytes"));
        }
        if !(MIN_WIDTH..=MAX_WIDTH).contains(&width) {
            return Err(format!(
                "the width must be {MIN_WIDTH} to {MAX_WIDTH} pixels"
            ));
        }
        let twice = schemes.len() == 2 && schemes[0] == schemes[1];
        if schemes.is_empty() || schemes.len() > 2 || twice {
            return Err("ask for each scheme at most once, and for at least one".into());
        }
        Ok(Self {
            html,
            width,
            schemes,
        })
    }

    /// The HTML supplied for rendering.
    pub fn html(&self) -> &str {
        &self.html
    }

    /// The requested viewport width in CSS pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The requested schemes, in rendering order.
    pub fn schemes(&self) -> &[Scheme] {
        &self.schemes
    }
}

/// The page as drawn in one scheme: the DOM after its scripts ran, and the
/// height of its content in CSS pixels, as the page measured it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drawn {
    /// The scheme used for this rendering.
    pub scheme: Scheme,
    /// DOM returned by Chromium after scripts ran; sanitize before serving.
    pub dom: String,
    /// Measured content height in CSS pixels.
    pub height: u32,
}

/// The renderer's answer: every scheme asked for, in order, or why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reply {
    /// One result for each requested scheme, in request order.
    Drawn(Vec<Drawn>),
    /// The rendering failed; the string describes the failure.
    Error(String),
}

/// Write a JSON frame with a four-byte big-endian length prefix, then flush.
///
/// Returns an error if serialization fails, the encoded body exceeds the
/// protocol limit, or writing or flushing fails.
pub fn write_frame<T: Serialize>(w: &mut impl Write, value: &T) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    let len = u32::try_from(body.len()).map_err(io::Error::other)?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

/// Read one length-prefixed JSON frame, refusing an oversized body before
/// reading it. Invalid JSON and oversized frames return invalid-data errors.
pub fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Ask the renderer listening on `socket` to draw a page. `timeout` bounds
/// each read and write on the connection; the unit bounds the whole run.
pub fn request(socket: &Path, page: &Request, timeout: Duration) -> io::Result<Reply> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write_frame(&mut stream, page)?;
    read_frame(&mut stream)
}
