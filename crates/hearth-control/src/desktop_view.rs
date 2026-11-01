//! Watching a machine's desktop (docs/plans/in-machine-desktop.md, phase 3):
//! the person's browser speaks VNC (RFB 3.8) to the desktop through the
//! control plane, which relays the bytes over the starter's SSH path.
//!
//! The view is view-only, and that is enforced here, not in the browser: the
//! relay parses what the browser sends and passes only the handshake and the
//! messages that ask for pictures (pixel format, encodings, update requests).
//! Keys, pointer moves and clipboard text never reach the desktop. Anything
//! it does not recognise closes the view.

/// The protocol the relay accepts from browsers.
const VERSION: &[u8; 12] = b"RFB 003.008\n";
/// RFB security type `None`: the VNC socket is the person's own (0600), so
/// the SSH identity is the authentication.
const SECURITY_NONE: u8 = 1;
/// The most a browser may have buffered in the relay, and the longest
/// clipboard text it may announce (which is then dropped).
const MAX_BUFFERED: usize = 2 << 20;
const MAX_CUT_TEXT: usize = 1 << 20;

/// Why a view was closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not RFB 3.8.
    Version,
    /// A security type other than `None`.
    Security(u8),
    /// A client message type the view does not know.
    Message(u8),
    /// More than the relay will buffer or drop.
    TooLong,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Version => write!(f, "the viewer must speak RFB 3.8"),
            Refused::Security(t) => write!(f, "security type {t} is not offered"),
            Refused::Message(t) => write!(f, "client message {t} is not allowed in a view"),
            Refused::TooLong => write!(f, "the viewer sent more than the relay holds"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Version,
    Security,
    ClientInit,
    Messages,
}

/// The browser-to-desktop half of a view: feed it what the browser sent and
/// forward what it returns.
#[derive(Debug, Default)]
pub struct ViewOnly {
    stage: Stage,
    buffered: Vec<u8>,
}

impl ViewOnly {
    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<u8>, Refused> {
        self.buffered.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            match self.stage {
                Stage::Version => {
                    if self.buffered.len() < VERSION.len() {
                        break;
                    }
                    if &self.buffered[..VERSION.len()] != VERSION {
                        return Err(Refused::Version);
                    }
                    out.extend(self.buffered.drain(..VERSION.len()));
                    self.stage = Stage::Security;
                }
                Stage::Security => {
                    let Some(&chosen) = self.buffered.first() else {
                        break;
                    };
                    if chosen != SECURITY_NONE {
                        return Err(Refused::Security(chosen));
                    }
                    out.push(self.buffered.remove(0));
                    self.stage = Stage::ClientInit;
                }
                Stage::ClientInit => {
                    if self.buffered.is_empty() {
                        break;
                    }
                    // The shared flag: a view never asks for the desktop alone.
                    self.buffered.remove(0);
                    out.push(1);
                    self.stage = Stage::Messages;
                }
                Stage::Messages => {
                    let Some(&kind) = self.buffered.first() else {
                        break;
                    };
                    let length = match kind {
                        // SetPixelFormat, FramebufferUpdateRequest.
                        0 => 20,
                        3 => 10,
                        // SetEncodings: four bytes per encoding.
                        2 => {
                            if self.buffered.len() < 4 {
                                break;
                            }
                            4 + 4 * usize::from(u16::from_be_bytes([
                                self.buffered[2],
                                self.buffered[3],
                            ]))
                        }
                        // KeyEvent, PointerEvent: dropped.
                        4 => 8,
                        5 => 6,
                        // ClientCutText: dropped.
                        6 => {
                            if self.buffered.len() < 8 {
                                break;
                            }
                            let n = u32::from_be_bytes([
                                self.buffered[4],
                                self.buffered[5],
                                self.buffered[6],
                                self.buffered[7],
                            ]) as usize;
                            if n > MAX_CUT_TEXT {
                                return Err(Refused::TooLong);
                            }
                            8 + n
                        }
                        other => return Err(Refused::Message(other)),
                    };
                    if self.buffered.len() < length {
                        break;
                    }
                    let message: Vec<u8> = self.buffered.drain(..length).collect();
                    if !matches!(kind, 4..=6) {
                        out.extend(message);
                    }
                }
            }
        }
        if self.buffered.len() > MAX_BUFFERED {
            return Err(Refused::TooLong);
        }
        Ok(out)
    }
}
