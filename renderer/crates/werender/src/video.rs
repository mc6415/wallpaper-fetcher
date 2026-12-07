//! Video textures: a `.tex` whose image is an MP4 file (`tex::Encoding::Mp4`).
//!
//! The video plays from the scene's start and loops, like Wallpaper Engine's.
//! It's H.264, demuxed with `mp4` and decoded with OpenH264, which is
//! compiled into the renderer, so nothing on the system is needed. Frames
//! come out of the decoder in display order (it reorders B-frames), so the
//! `n`th frame out is the one shown from `n / fps` seconds.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex};

use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::OpenH264API;
use openh264::formats::YUVSource;

pub struct Video {
    reader: mp4::Mp4Reader<Cursor<Vec<u8>>>,
    track: u32,
    samples: u32,
    /// How long each frame shows, and the whole video.
    frame_seconds: f64,
    duration: f64,
    /// Bytes in each NAL unit's length prefix (`avcC`).
    length_size: usize,
    /// SPS and PPS, Annex B, given to the decoder before the first frame.
    headers: Vec<u8>,
    decoder: Decoder,
    /// The next sample to decode (the first is 1).
    next_sample: u32,
    /// Frames the decoder has put out since it started, and whether it has
    /// been flushed at the end.
    decoded: u64,
    flushed: bool,
    /// The frame in `rgba`.
    shown: Option<u64>,
    /// Stopped by an error, on the last frame it reached.
    broken: bool,
    pub width: u32,
    pub height: u32,
    rgba: Vec<u8>,
}

fn decoder() -> Result<Decoder, String> {
    let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
    Decoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| format!("H.264 decoder: {e}"))
}

impl Video {
    /// The video in an MP4 file, at its first frame.
    pub fn open(bytes: Vec<u8>) -> Result<Video, String> {
        let size = bytes.len() as u64;
        let reader = mp4::Mp4Reader::read_header(Cursor::new(bytes), size).map_err(|e| format!("MP4: {e}"))?;
        let (track, t) = reader
            .tracks()
            .iter()
            .filter(|(_, t)| t.track_type().is_ok_and(|k| k == mp4::TrackType::Video))
            .min_by_key(|(id, _)| **id)
            .ok_or("MP4 without a video track")?;
        let track = *track;
        match t.media_type() {
            Ok(mp4::MediaType::H264) => {}
            Ok(other) => return Err(format!("{other} video isn't supported (only H.264)")),
            Err(e) => return Err(format!("MP4 video track: {e}")),
        }
        let avcc = &t.trak.mdia.minf.stbl.stsd.avc1.as_ref().ok_or("MP4 video without avcC")?.avcc;
        let mut headers = Vec::new();
        for nal in avcc.sequence_parameter_sets.iter().chain(&avcc.picture_parameter_sets) {
            headers.extend_from_slice(&[0, 0, 0, 1]);
            headers.extend_from_slice(&nal.bytes);
        }
        let samples = t.sample_count();
        if samples == 0 {
            return Err("MP4 video without frames".into());
        }
        let duration = t.duration().as_secs_f64();
        let frame_seconds = if duration > 0.0 { duration / samples as f64 } else { 1.0 / 30.0 };
        let mut video = Video {
            track,
            samples,
            frame_seconds,
            duration: if duration > 0.0 { duration } else { samples as f64 * frame_seconds },
            length_size: avcc.length_size_minus_one as usize + 1,
            headers,
            decoder: decoder()?,
            next_sample: 1,
            decoded: 0,
            flushed: false,
            shown: None,
            broken: false,
            width: t.width() as u32,
            height: t.height() as u32,
            rgba: Vec::new(),
            reader,
        };
        video.restart()?;
        video.seek(0.0)?;
        if video.shown.is_none() {
            return Err("no frame could be decoded".into());
        }
        Ok(video)
    }

    /// The frame shown now, RGBA, `width`×`height`, top row first.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// How many frames the video has.
    pub fn frames(&self) -> u64 {
        self.samples as u64
    }

    /// Moves to the frame shown `time` seconds in (looping). True if the
    /// frame changed.
    pub fn seek(&mut self, time: f64) -> Result<bool, String> {
        let at = time.rem_euclid(self.duration);
        self.show((at / self.frame_seconds) as u64)
    }

    /// Moves to frame `frame` (from 0; past the end is the last). True if
    /// the frame changed. After an error (given once) the video stays where
    /// it got to.
    pub fn show(&mut self, frame: u64) -> Result<bool, String> {
        if self.broken {
            return Ok(false);
        }
        let result = self.decode_to(frame.min(self.samples as u64 - 1));
        self.broken = result.is_err();
        result
    }

    fn decode_to(&mut self, target: u64) -> Result<bool, String> {
        if self.shown == Some(target) {
            return Ok(false);
        }
        if self.decoded > target {
            // Back to the start (it looped).
            self.restart()?;
        }
        let before = self.shown;
        while self.decoded <= target {
            if self.next_sample > self.samples {
                if self.flushed {
                    break;
                }
                self.flushed = true;
                // The last few frames, held back for reordering. Each up to
                // the target is kept, so a target past the end (fewer frames
                // than samples) shows the last one.
                for yuv in self.decoder.flush_remaining().map_err(|e| format!("H.264: {e}"))? {
                    if self.decoded <= target {
                        (self.width, self.height) = to_rgba(&yuv, &mut self.rgba);
                        self.shown = Some(self.decoded);
                    }
                    self.decoded += 1;
                }
                continue;
            }
            let sample = self.reader.read_sample(self.track, self.next_sample).map_err(|e| format!("MP4: {e}"))?;
            self.next_sample += 1;
            let Some(sample) = sample else { continue };
            let packet = annex_b(&sample.bytes, self.length_size);
            if let Some(yuv) = self.decoder.decode(&packet).map_err(|e| format!("H.264: {e}"))? {
                if self.decoded == target {
                    (self.width, self.height) = to_rgba(&yuv, &mut self.rgba);
                    self.shown = Some(self.decoded);
                }
                self.decoded += 1;
            }
        }
        Ok(self.shown != before)
    }

    fn restart(&mut self) -> Result<(), String> {
        self.decoder = decoder()?;
        self.decoder.decode(&self.headers).map_err(|e| format!("H.264 headers: {e}"))?;
        self.next_sample = 1;
        self.decoded = 0;
        self.flushed = false;
        Ok(())
    }
}

/// A [`Video`] decoded on its own thread, a few frames ahead of where it's
/// shown, so a renderer drawing a frame needn't wait for the decoder.
///
/// Time is counted in ticks, a frame's length each, from the scene's start
/// (`time / frame_seconds`). Tick `n` shows frame `n % frames`, so the
/// video loops. Ticks go up as a scene plays; going back works too, at the
/// cost of decoding from the start.
pub struct Player {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    pub width: u32,
    pub height: u32,
    frame_seconds: f64,
    /// The tick last handed out.
    shown: Option<u64>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    /// The tick the renderer is at: the worker decodes from it on.
    want: u64,
    /// Decoded pictures, by tick, oldest first.
    ready: VecDeque<(u64, Vec<u8>)>,
    stop: bool,
    error: Option<String>,
}

/// Pictures decoded ahead of the one shown.
const AHEAD: u64 = 3;

impl Player {
    /// Plays `video`, which is at its first frame (tick 0).
    pub fn new(video: Video) -> Player {
        let shared = Arc::new(Shared { state: Mutex::new(State { want: 0, ready: VecDeque::new(), stop: false, error: None }), changed: Condvar::new() });
        let (width, height, frame_seconds) = (video.width, video.height, video.frame_seconds);
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new().name("video".into()).spawn(move || decode(video, &shared)).ok()
        };
        Player { shared, worker, width, height, frame_seconds, shown: Some(0) }
    }

    /// The picture for `time` seconds in, if it isn't the one handed out
    /// last; RGBA, `width`×`height`. Without `wait`, a picture not decoded
    /// yet is None (keep showing the last); with it, this waits for it.
    pub fn frame(&mut self, time: f64, wait: bool) -> Result<Option<Vec<u8>>, String> {
        let tick = (time.max(0.0) / self.frame_seconds) as u64;
        if self.shown == Some(tick) {
            return Ok(None);
        }
        let mut state = self.shared.state.lock().map_err(|_| "video decoder stopped")?;
        state.want = tick;
        self.shared.changed.notify_all();
        loop {
            while state.ready.front().is_some_and(|(t, _)| *t < tick) {
                state.ready.pop_front();
            }
            if state.ready.front().is_some_and(|(t, _)| *t > tick) {
                // Time went back: what's decoded is all ahead of it.
                state.ready.clear();
                self.shared.changed.notify_all();
            }
            if state.ready.front().is_some_and(|(t, _)| *t == tick) {
                let (_, rgba) = state.ready.pop_front().expect("checked");
                self.shown = Some(tick);
                self.shared.changed.notify_all();
                return Ok(Some(rgba));
            }
            if let Some(e) = state.error.take() {
                // Once; it stays on the last picture after.
                self.shown = Some(tick);
                return Err(e);
            }
            if !wait || self.worker.is_none() {
                return Ok(None);
            }
            state = self.shared.changed.wait(state).map_err(|_| "video decoder stopped")?;
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.stop = true;
        }
        self.shared.changed.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The worker: decodes ticks from the one wanted on, up to [`AHEAD`].
fn decode(mut video: Video, shared: &Shared) {
    let frames = video.frames();
    loop {
        let tick = {
            let Ok(mut state) = shared.state.lock() else { return };
            loop {
                if state.stop || state.error.is_some() {
                    return;
                }
                let want = state.want;
                while state.ready.front().is_some_and(|(t, _)| *t < want) {
                    state.ready.pop_front();
                }
                let next = state.ready.back().map_or(want, |(t, _)| t + 1).max(want);
                if next <= want + AHEAD {
                    break next;
                }
                let Ok(s) = shared.changed.wait(state) else { return };
                state = s;
            }
        };
        let result = video.show(tick % frames).map(|_| video.rgba().to_vec());
        let Ok(mut state) = shared.state.lock() else { return };
        match result {
            Ok(rgba) => {
                // Unless the renderer has moved past it, or back, meanwhile.
                let wanted = state.want..=state.want + AHEAD;
                if wanted.contains(&tick) && state.ready.back().is_none_or(|(t, _)| *t < tick) {
                    state.ready.push_back((tick, rgba));
                }
            }
            Err(e) => state.error = Some(e),
        }
        shared.changed.notify_all();
    }
}

/// A decoded picture as RGBA (opaque), into `out`; gives its size.
///
/// Limited-range YCbCr, with BT.709's matrix for HD (720 lines and up) and
/// BT.601's below, as players do for video that doesn't say. Wallpaper
/// Engine plays through Windows, which uses BT.709 for HD; OpenH264's own
/// conversion (`write_rgba8`) is BT.601 only.
fn to_rgba(yuv: &impl YUVSource, out: &mut Vec<u8>) -> (u32, u32) {
    let (w, h) = yuv.dimensions();
    let (ys, us, vs) = yuv.strides();
    let (y_plane, u_plane, v_plane) = (yuv.y(), yuv.u(), yuv.v());
    let (kr, kb) = if h >= 720 { (0.2126f32, 0.0722f32) } else { (0.299, 0.114) };
    let kg = 1.0 - kr - kb;
    // Fixed point, 16 fractional bits.
    let fixed = |f: f32| (f * 65536.0).round() as i32;
    let luma = fixed(255.0 / 219.0);
    let chroma = 255.0 / 224.0;
    let rv = fixed(chroma * 2.0 * (1.0 - kr));
    let gu = fixed(chroma * 2.0 * (1.0 - kb) * kb / kg);
    let gv = fixed(chroma * 2.0 * (1.0 - kr) * kr / kg);
    let bu = fixed(chroma * 2.0 * (1.0 - kb));
    out.resize(w * h * 4, 0);
    for (row, line) in out.chunks_exact_mut(w * 4).enumerate() {
        let y_row = &y_plane[row * ys..];
        let u_row = &u_plane[row / 2 * us..];
        let v_row = &v_plane[row / 2 * vs..];
        for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let y = (y_row[x] as i32 - 16) * luma;
            let u = u_row[x / 2] as i32 - 128;
            let v = v_row[x / 2] as i32 - 128;
            let channel = |c: i32| ((c + 32768) >> 16).clamp(0, 255) as u8;
            px[0] = channel(y + rv * v);
            px[1] = channel(y - gu * u - gv * v);
            px[2] = channel(y + bu * u);
            px[3] = 255;
        }
    }
    (w as u32, h as u32)
}

/// A sample's length-prefixed NAL units as an Annex B stream.
fn annex_b(sample: &[u8], length_size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(sample.len() + 16);
    let mut rest = sample;
    while rest.len() >= length_size {
        let len = rest[..length_size].iter().fold(0usize, |n, &b| n << 8 | b as usize);
        rest = &rest[length_size..];
        let len = len.min(rest.len());
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An MP4 of grey frames, `levels` (0–255), 64×64 at 10 fps.
    fn grey_video(levels: &[u8]) -> Vec<u8> {
        use openh264::encoder::{Encoder, EncoderConfig};
        use openh264::formats::{RgbSliceU8, YUVBuffer};
        let config = EncoderConfig::new().skip_frames(false);
        let mut encoder = Encoder::with_api_config(OpenH264API::from_source(), config).unwrap();
        let (mut sps, mut pps, mut samples) = (Vec::new(), Vec::new(), Vec::new());
        for &level in levels {
            let rgb = vec![level; 64 * 64 * 3];
            let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (64, 64)));
            let stream = encoder.encode(&yuv).unwrap().to_vec();
            let mut sample = Vec::new();
            for nal in openh264::nal_units(&stream) {
                let nal = &nal[nal.iter().position(|&b| b == 1).unwrap() + 1..];
                match nal[0] & 0x1f {
                    7 => sps = nal.to_vec(),
                    8 => pps = nal.to_vec(),
                    _ => {
                        sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        sample.extend_from_slice(nal);
                    }
                }
            }
            samples.push(sample);
        }
        let config = mp4::Mp4Config { major_brand: "isom".parse().unwrap(), minor_version: 512, compatible_brands: vec!["isom".parse().unwrap()], timescale: 1000 };
        let mut writer = mp4::Mp4Writer::write_start(Cursor::new(Vec::new()), &config).unwrap();
        let avc = mp4::AvcConfig { width: 64, height: 64, seq_param_set: sps, pic_param_set: pps };
        writer
            .add_track(&mp4::TrackConfig { track_type: mp4::TrackType::Video, timescale: 1000, language: "und".into(), media_conf: mp4::MediaConfig::AvcConfig(avc) })
            .unwrap();
        for (i, bytes) in samples.into_iter().enumerate() {
            let sample = mp4::Mp4Sample { start_time: i as u64 * 100, duration: 100, rendering_offset: 0, is_sync: i == 0, bytes: bytes.into() };
            writer.write_sample(1, &sample).unwrap();
        }
        writer.write_end().unwrap();
        writer.into_writer().into_inner()
    }

    #[test]
    fn videos_play_their_frames_on_time_and_loop() {
        let levels = [30, 70, 110, 150, 190, 230];
        let mut video = Video::open(grey_video(&levels)).unwrap();
        assert_eq!((video.width, video.height), (64, 64));
        let grey = |v: &Video| v.rgba()[(32 * 64 + 32) * 4] as i32;
        let near = |got: i32, want: u8| (got - want as i32).abs() <= 6;
        assert!(near(grey(&video), 30), "first frame {}", grey(&video));
        // 10 fps: 0.25 s in is the third frame; the same frame again changes nothing.
        assert!(video.seek(0.25).unwrap());
        assert!(near(grey(&video), 110), "{}", grey(&video));
        assert!(!video.seek(0.29).unwrap());
        assert!(video.seek(0.55).unwrap());
        assert!(near(grey(&video), 230), "{}", grey(&video));
        // 0.6 s long: 0.72 s is 0.12 s into the second time round.
        assert!(video.seek(0.72).unwrap());
        assert!(near(grey(&video), 70), "{}", grey(&video));
        // Backwards works too (it starts again).
        assert!(video.seek(0.31).unwrap());
        assert!(near(grey(&video), 150), "{}", grey(&video));
    }

    #[test]
    fn players_decode_ahead_and_loop() {
        let levels = [30, 70, 110, 150, 190, 230];
        let mut player = Player::new(Video::open(grey_video(&levels)).unwrap());
        let grey = |rgba: &[u8]| rgba[(32 * 64 + 32) * 4] as i32;
        let near = |got: i32, want: u8| (got - want as i32).abs() <= 6;
        // Already showing the first; then each tick in turn, waiting.
        assert_eq!(player.frame(0.05, true).unwrap(), None);
        for (tick, want) in [(1, 70), (2, 110), (5, 230), (6, 30), (13, 70)] {
            let rgba = player.frame(tick as f64 * 0.1 + 0.01, true).unwrap().expect("a new picture");
            assert!(near(grey(&rgba), want), "tick {tick}: {}", grey(&rgba));
        }
        // Without waiting, the next one is there soon (decoded ahead).
        let start = std::time::Instant::now();
        let next = loop {
            if let Some(rgba) = player.frame(1.41, false).unwrap() {
                break rgba;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::yield_now();
        };
        assert!(near(grey(&next), 110), "{}", grey(&next));
        // Back in time (a scene starting again).
        let rgba = player.frame(0.31, true).unwrap().expect("a new picture");
        assert!(near(grey(&rgba), 150), "{}", grey(&rgba));
    }

    #[test]
    fn length_prefixes_become_start_codes() {
        let sample = [0, 0, 0, 2, 0x65, 0xaa, 0, 0, 0, 1, 0x41];
        assert_eq!(annex_b(&sample, 4), [0, 0, 0, 1, 0x65, 0xaa, 0, 0, 0, 1, 0x41]);
        assert_eq!(annex_b(&[0, 1, 9], 2), [0, 0, 0, 1, 9]);
    }
}
