//! The messages between the renderer process and a wallpaper plugin.
//!
//! One SOCK_SEQPACKET Unix socket connection per screen, so every message
//! arrives whole. Numbers are little-endian. The plugin speaks first:
//!
//! ```text
//! plugin → renderer   Hello    { version, width, height, fps, flags,
//!                                project dir length, project dir,
//!                                user properties }
//!                                bit 0 of flags ([`HELLO_AUDIO`]): scenes
//!                                that respond to sound may listen to
//!                                what the system plays; user properties
//!                                are a JSON object of values that replace
//!                                project.json's (empty for none)
//! renderer → plugin   Buffers  { count, width, height, fourcc, modifier,
//!                                (stride, offset) × count }  + count dmabuf fds
//! renderer → plugin   Frame    { buffer }      draw this buffer now
//! plugin → renderer   Release  { buffer }      done showing it; reuse it
//! renderer → plugin   Error    { message }
//! renderer → plugin   Sounds   { JSON text }   the scene's sounds to play
//! plugin → renderer   Pointer  { x: f32, y: f32, buttons }
//!                                where the pointer is, 0–1 across the
//!                                screen from the top left; bit 0 of
//!                                buttons is the left button
//! ```
//!
//! `Sounds` comes after `Buffers`, to one screen per scene (the same scene
//! on two screens shouldn't play twice), and only if the scene has sounds
//! (see [`crate::sounds`]).
//!
//! `Pointer` comes whenever the pointer moves over the desktop or the left
//! button changes, and not before the first move: until then the renderer
//! doesn't know where the pointer is.
//!
//! The renderer only draws into buffers the plugin has released (all of
//! them at first), so it never draws into the one on screen. With three
//! buffers there's one on screen, one waiting and one being drawn.
//!
//! The plugin side is `plasma/module/` (C++); keep the two in step and bump
//! [`VERSION`] on any change.

pub const VERSION: u32 = 4;

/// In `Hello`'s flags: the scene may listen to what the system plays.
pub const HELLO_AUDIO: u32 = 1;

const HELLO: u32 = 1;
const BUFFERS: u32 = 2;
const RELEASE: u32 = 3;
const FRAME: u32 = 4;
const ERROR: u32 = 5;
const SOUNDS: u32 = 6;
const POINTER: u32 = 7;

#[derive(Debug, Clone, PartialEq)]
pub struct BufferLayout {
    pub stride: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Hello { version: u32, width: u32, height: u32, fps: u32, flags: u32, project: String, properties: String },
    /// Sent with one dmabuf fd per buffer, in order.
    Buffers { width: u32, height: u32, fourcc: u32, modifier: u64, buffers: Vec<BufferLayout> },
    Release { buffer: u32 },
    Frame { buffer: u32 },
    Error { message: String },
    /// `{"sounds": [{"id": n, "files": [path, ...], "volume": 0–1, "mode": "loop" | "random" | "single",
    /// "state": "playing" | "paused" | "stopped", "starts": n}]}`: every sound in the scene. Sent
    /// again, same length and order, when scripts play, pause or stop one; `starts` grows each
    /// time one is started from the beginning.
    Sounds { json: String },
    Pointer { x: f32, y: f32, buttons: u32 },
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let u32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        match self {
            Message::Hello { version, width, height, fps, flags, project, properties } => {
                for v in [HELLO, *version, *width, *height, *fps, *flags, project.len() as u32] {
                    u32(&mut out, v);
                }
                out.extend_from_slice(project.as_bytes());
                out.extend_from_slice(properties.as_bytes());
            }
            Message::Buffers { width, height, fourcc, modifier, buffers } => {
                for v in [BUFFERS, buffers.len() as u32, *width, *height, *fourcc] {
                    u32(&mut out, v);
                }
                out.extend_from_slice(&modifier.to_le_bytes());
                for b in buffers {
                    u32(&mut out, b.stride);
                    u32(&mut out, b.offset);
                }
            }
            Message::Release { buffer } => {
                u32(&mut out, RELEASE);
                u32(&mut out, *buffer);
            }
            Message::Frame { buffer } => {
                u32(&mut out, FRAME);
                u32(&mut out, *buffer);
            }
            Message::Error { message } => {
                u32(&mut out, ERROR);
                out.extend_from_slice(message.as_bytes());
            }
            Message::Sounds { json } => {
                u32(&mut out, SOUNDS);
                out.extend_from_slice(json.as_bytes());
            }
            Message::Pointer { x, y, buttons } => {
                for v in [POINTER, x.to_bits(), y.to_bits(), *buttons] {
                    u32(&mut out, v);
                }
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Message, String> {
        let mut r = Reader { bytes, at: 0 };
        let tag = r.u32()?;
        let m = match tag {
            HELLO => {
                let version = r.u32()?;
                // Older plugins' hellos are shorter: say which version this
                // is rather than misread them.
                if version != VERSION {
                    return Ok(Message::Hello { version, width: 0, height: 0, fps: 0, flags: 0, project: String::new(), properties: String::new() });
                }
                let (width, height, fps, flags) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                let length = r.u32()? as usize;
                let project = String::from_utf8(r.take(length)?.to_vec()).map_err(|_| "text isn't UTF-8")?;
                Message::Hello { version, width, height, fps, flags, project, properties: r.rest()? }
            }
            BUFFERS => {
                let count = r.u32()?;
                if count > 16 {
                    return Err(format!("{count} buffers"));
                }
                let (width, height, fourcc, modifier) = (r.u32()?, r.u32()?, r.u32()?, r.u64()?);
                let buffers = (0..count).map(|_| Ok(BufferLayout { stride: r.u32()?, offset: r.u32()? })).collect::<Result<_, String>>()?;
                Message::Buffers { width, height, fourcc, modifier, buffers }
            }
            RELEASE => Message::Release { buffer: r.u32()? },
            FRAME => Message::Frame { buffer: r.u32()? },
            ERROR => Message::Error { message: r.rest()? },
            SOUNDS => Message::Sounds { json: r.rest()? },
            POINTER => Message::Pointer { x: f32::from_bits(r.u32()?), y: f32::from_bits(r.u32()?), buttons: r.u32()? },
            other => return Err(format!("unknown message {other}")),
        };
        Ok(m)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self.bytes.get(self.at..self.at + n).ok_or("message too short")?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn rest(&mut self) -> Result<String, String> {
        let s = String::from_utf8(self.bytes[self.at..].to_vec()).map_err(|_| "text isn't UTF-8")?;
        self.at = self.bytes.len();
        Ok(s)
    }
}

/// Where the renderer listens: `$XDG_RUNTIME_DIR/wallpaper-fetcher/renderer.sock`.
pub fn socket_path() -> std::path::PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    runtime.join("wallpaper-fetcher").join("renderer.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_versions_hellos_give_their_version() {
        // Version 3's hello: no flags, the project right after fps.
        let mut old = Vec::new();
        for v in [HELLO, 3, 1920, 1080, 30] {
            old.extend_from_slice(&u32::to_le_bytes(v));
        }
        old.extend_from_slice(b"/x");
        assert!(matches!(Message::decode(&old), Ok(Message::Hello { version: 3, .. })));
    }

    #[test]
    fn round_trips() {
        let messages = [
            Message::Hello {
                version: VERSION,
                width: 3840,
                height: 2160,
                fps: 30,
                flags: HELLO_AUDIO,
                project: "/home/u/scenes/1234 é".into(),
                properties: r#"{"schemecolor":"1 0 0","clock":"1"}"#.into(),
            },
            Message::Hello { version: VERSION, width: 1, height: 1, fps: 1, flags: 0, project: "/p".into(), properties: String::new() },
            Message::Buffers {
                width: 3840,
                height: 2160,
                fourcc: 0x3432_4241,
                modifier: 0x00ff_ffff_ffff_ffff,
                buffers: vec![BufferLayout { stride: 15360, offset: 0 }; 3],
            },
            Message::Release { buffer: 2 },
            Message::Frame { buffer: 1 },
            Message::Error { message: "no such scene".into() },
            Message::Sounds { json: r#"{"sounds":[]}"#.into() },
            Message::Pointer { x: 0.25, y: 0.75, buttons: 1 },
        ];
        for m in messages {
            assert_eq!(Message::decode(&m.encode()).unwrap(), m);
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Message::decode(&[]).is_err());
        assert!(Message::decode(&[9, 0, 0, 0]).is_err());
        assert!(Message::decode(&[4, 0, 0]).is_err());
        let hello = Message::Hello { version: VERSION, width: 1, height: 1, fps: 1, flags: 0, project: String::new(), properties: String::new() }.encode();
        assert!(Message::decode(&hello[..10]).is_err());
        // A project longer than the message.
        let mut long = Message::Hello { version: VERSION, width: 1, height: 1, fps: 1, flags: 0, project: "/p".into(), properties: String::new() }.encode();
        long[24] = 200;
        assert!(Message::decode(&long).is_err());
    }

    #[test]
    fn layout_is_stable() {
        // The C++ side reads these offsets; don't change them silently.
        let b = Message::Frame { buffer: 7 }.encode();
        assert_eq!(b, [4, 0, 0, 0, 7, 0, 0, 0]);
        let b = Message::Buffers { width: 2, height: 3, fourcc: 4, modifier: 5, buffers: vec![BufferLayout { stride: 6, offset: 7 }] }.encode();
        assert_eq!(b.len(), 4 * 5 + 8 + 8);
        assert_eq!(&b[20..28], &5u64.to_le_bytes());
    }
}
