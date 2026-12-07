//! Audio response: what the system is playing, as Wallpaper Engine's
//! spectrum (`g_AudioSpectrum16Left` ... `g_AudioSpectrum64Right` in
//! shaders, `engine.registerAudioBuffers` in scripts).
//!
//! Two parts:
//! - [`Listener`] records the default output's monitor through
//!   `libpulse-simple`, loaded at run time (PipeWire serves it through
//!   pipewire-pulse). Without the library there's no sound to respond to,
//!   and scenes stay as they are in silence. Only the latest fraction of a
//!   second is kept, in memory, and the recording stops by itself when no
//!   frame has asked for it for a couple of seconds (a paused or hidden
//!   scene).
//! - [`Analyzer`] turns the latest samples into 64 bands per channel: a
//!   Hann-windowed 2048-point FFT (23 Hz bins at 48 kHz), bands spaced
//!   evenly in pitch up to 16 kHz except where that would be narrower than
//!   a bin: below about 800 Hz each band is one bin, so bass and middle get
//!   the first half of the bands, as in most visualisers. Loudness in
//!   decibels, with a 3 dB per octave lift above 1 kHz (music has less
//!   energy in the highs), from −70 dBFS reading 0 to −20 dBFS reading 1,
//!   and up to 1.5 for louder: Wallpaper Engine's own effects expect ordinary
//!   music to reach around 1 (the stock pulse maps bass through
//!   `smoothstep(0.5, 1.0)` by default, shake through 0–1.2). Rising quickly
//!   and falling slowly. The 32 and 16 band versions take the loudest of
//!   their bands, so one strong band isn't diluted.
//!
//! Wallpaper Engine doesn't document its maths. linux-wallpaperengine's
//! (mono, the lowest 128 FFT bins only, a hand-tuned curve) is no closer to
//! it than this, so this aims for bars that look right: silent at silence,
//! near the top on loud music, each band moving with its own part of the
//! music.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Samples the analysis looks at, per channel.
pub const WINDOW: usize = 2048;
pub const RATE: u32 = 48000;
/// Bands at the finest resolution.
pub const BANDS: usize = 64;
const LOWEST: f32 = 30.0;
const HIGHEST: f32 = 16000.0;
/// Decibels (full scale) that read as 0 and 1, and the most a band reads.
const FLOOR_DB: f32 = -70.0;
const CEILING_DB: f32 = -20.0;
const MOST: f32 = 1.5;

/// Loudness per band, 0–1, left and right.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    pub bands: [[f32; BANDS]; 2],
}

impl Default for Spectrum {
    fn default() -> Self {
        Spectrum { bands: [[0.0; BANDS]; 2] }
    }
}

impl Spectrum {
    /// One channel (0 left, 1 right) at 16, 32 or 64 bands.
    pub fn channel(&self, channel: usize, resolution: usize) -> Vec<f32> {
        let bands = &self.bands[channel.min(1)];
        let resolution = match resolution {
            16 | 32 => resolution,
            _ => BANDS,
        };
        let per = BANDS / resolution;
        bands.chunks(per).map(|c| c.iter().copied().fold(0.0, f32::max)).collect()
    }
}

pub struct Analyzer {
    window: Vec<f32>,
    /// Band edges in FFT bins: band k covers bins edges[k]..edges[k + 1].
    edges: Vec<usize>,
    /// Each band's tilt, in decibels.
    tilt: Vec<f32>,
    spectrum: Spectrum,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Analyzer {
        let window = (0..WINDOW).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (WINDOW - 1) as f32).cos()).collect();
        let bin = RATE as f32 / WINDOW as f32;
        let ratio = HIGHEST / LOWEST;
        let frequency = |k: usize| LOWEST * ratio.powf(k as f32 / BANDS as f32);
        let mut edges = Vec::with_capacity(BANDS + 1);
        for k in 0..=BANDS {
            let b = (frequency(k) / bin).round() as usize;
            // At least a bin each, so low bands (narrower than a bin) still
            // read something; neighbours may then share one.
            let b = edges.last().map_or(b, |&last: &usize| b.max(last + 1));
            edges.push(b.min(WINDOW / 2));
        }
        let tilt = (0..BANDS)
            .map(|k| {
                let centre = (frequency(k) * frequency(k + 1)).sqrt();
                3.0 * (centre / 1000.0).log2().max(0.0)
            })
            .collect();
        Analyzer { window, edges, tilt, spectrum: Spectrum::default() }
    }

    /// Moves the spectrum on by `dt` seconds, from the latest `WINDOW`
    /// stereo frames (fewer are padded with silence).
    pub fn update(&mut self, frames: &[[f32; 2]], dt: f32) -> &Spectrum {
        let frames = &frames[frames.len().saturating_sub(WINDOW)..];
        let gain = 2.0 / self.window.iter().sum::<f32>();
        for channel in 0..2 {
            let mut re = vec![0.0f32; WINDOW];
            let mut im = vec![0.0f32; WINDOW];
            let start = WINDOW - frames.len();
            for (i, f) in frames.iter().enumerate() {
                re[start + i] = f[channel] * self.window[start + i];
            }
            fft(&mut re, &mut im);
            for k in 0..BANDS {
                let (lo, hi) = (self.edges[k], self.edges[k + 1].max(self.edges[k] + 1).min(WINDOW / 2));
                let peak = (lo..hi).map(|b| (re[b] * re[b] + im[b] * im[b]).sqrt()).fold(0.0f32, f32::max);
                let db = 20.0 * (peak * gain).max(1e-9).log10() + self.tilt[k];
                let goal = ((db - FLOOR_DB) / (CEILING_DB - FLOOR_DB)).clamp(0.0, MOST);
                let v = &mut self.spectrum.bands[channel][k];
                // Up in about 20 ms, down in about 150 ms.
                let time = if goal > *v { 0.02 } else { 0.15 };
                *v += (goal - *v) * (1.0 - (-dt.max(0.0) / time).exp());
            }
        }
        &self.spectrum
    }
}

/// In-place radix-2 FFT; `re.len()` must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -std::f32::consts::TAU / len as f32;
        let (wr, wi) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        len <<= 1;
    }
}

/// Stops recording when no frame has asked for samples for this long.
const IDLE: Duration = Duration::from_secs(2);

struct Shared {
    /// The latest frames, oldest first, at most `WINDOW`.
    frames: Mutex<Vec<[f32; 2]>>,
    asked: Mutex<Instant>,
    running: AtomicBool,
}

/// Records what the system plays, while asked to.
pub struct Listener {
    shared: Arc<Shared>,
    /// Why recording can't start, once found out: not tried again.
    failed: Option<String>,
}

impl Default for Listener {
    fn default() -> Self {
        Self::new()
    }
}

impl Listener {
    pub fn new() -> Listener {
        Listener {
            shared: Arc::new(Shared { frames: Mutex::new(Vec::new()), asked: Mutex::new(Instant::now()), running: AtomicBool::new(false) }),
            failed: None,
        }
    }

    /// The latest frames, starting the recording if it isn't running.
    pub fn frames(&mut self) -> Vec<[f32; 2]> {
        *self.shared.asked.lock().unwrap() = Instant::now();
        if self.failed.is_none() && !self.shared.running.swap(true, Ordering::SeqCst) {
            let shared = self.shared.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new().name("audio".into()).spawn(move || {
                let result = record(&shared, &tx);
                shared.running.store(false, Ordering::SeqCst);
                shared.frames.lock().unwrap().clear();
                if let Err(e) = result {
                    let _ = tx.send(Err(e));
                }
            });
            match spawned {
                // Wait for the stream to open (or not), briefly.
                Ok(_) => {
                    if let Ok(Err(e)) = rx.recv_timeout(Duration::from_secs(2)) {
                        eprintln!("audio response off: {e}");
                        self.failed = Some(e);
                    }
                }
                Err(e) => {
                    self.shared.running.store(false, Ordering::SeqCst);
                    self.failed = Some(e.to_string());
                }
            }
        }
        self.shared.frames.lock().unwrap().clone()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // The thread stops at its next read.
        *self.shared.asked.lock().unwrap() = Instant::now() - IDLE * 2;
    }
}

#[repr(C)]
struct SampleSpec {
    format: i32,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type New = unsafe extern "C" fn(
    server: *const std::ffi::c_char,
    name: *const std::ffi::c_char,
    dir: i32,
    dev: *const std::ffi::c_char,
    stream_name: *const std::ffi::c_char,
    ss: *const SampleSpec,
    map: *const std::ffi::c_void,
    attr: *const BufferAttr,
    error: *mut i32,
) -> *mut std::ffi::c_void;
type Read = unsafe extern "C" fn(s: *mut std::ffi::c_void, data: *mut std::ffi::c_void, bytes: usize, error: *mut i32) -> i32;
type Free = unsafe extern "C" fn(s: *mut std::ffi::c_void);

const PA_STREAM_RECORD: i32 = 2;
const PA_SAMPLE_FLOAT32LE: i32 = 5;
/// Frames per read: about 10 ms.
const CHUNK: usize = 512;

/// Records the default output's monitor into `shared` until no one asks.
/// Tells `opened` once the stream is open.
fn record(shared: &Shared, opened: &std::sync::mpsc::Sender<Result<(), String>>) -> Result<(), String> {
    // SAFETY: a system library with a stable C interface; the symbols'
    // types are those of <pulse/simple.h>.
    let library = unsafe { libloading::Library::new("libpulse-simple.so.0") }.map_err(|e| e.to_string())?;
    let (new, read, free) = unsafe {
        let new: libloading::Symbol<New> = library.get(b"pa_simple_new\0").map_err(|e| e.to_string())?;
        let read: libloading::Symbol<Read> = library.get(b"pa_simple_read\0").map_err(|e| e.to_string())?;
        let free: libloading::Symbol<Free> = library.get(b"pa_simple_free\0").map_err(|e| e.to_string())?;
        (*new, *read, *free)
    };
    let spec = SampleSpec { format: PA_SAMPLE_FLOAT32LE, rate: RATE, channels: 2 };
    let bytes = CHUNK * 2 * 4;
    let attr = BufferAttr { maxlength: u32::MAX, tlength: u32::MAX, prebuf: u32::MAX, minreq: u32::MAX, fragsize: bytes as u32 };
    let mut error = 0;
    let stream = unsafe {
        new(
            std::ptr::null(),
            c"wallpaper-fetcher".as_ptr(),
            PA_STREAM_RECORD,
            c"@DEFAULT_MONITOR@".as_ptr(),
            c"audio response".as_ptr(),
            &spec,
            std::ptr::null(),
            &attr,
            &mut error,
        )
    };
    if stream.is_null() {
        return Err(format!("can't record the output (pulse error {error})"));
    }
    let _ = opened.send(Ok(()));
    let mut buffer = vec![0f32; CHUNK * 2];
    let result = loop {
        if shared.asked.lock().unwrap().elapsed() > IDLE {
            break Ok(());
        }
        if unsafe { read(stream, buffer.as_mut_ptr().cast(), bytes, &mut error) } < 0 {
            break Err(format!("recording stopped (pulse error {error})"));
        }
        let mut frames = shared.frames.lock().unwrap();
        frames.extend(buffer.chunks(2).map(|c| [c[0], c[1]]));
        let extra = frames.len().saturating_sub(WINDOW);
        frames.drain(..extra);
    };
    unsafe { free(stream) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f32, amplitude: f32, left_only: bool) -> Vec<[f32; 2]> {
        (0..WINDOW)
            .map(|i| {
                let v = amplitude * (std::f32::consts::TAU * frequency * i as f32 / RATE as f32).sin();
                [v, if left_only { 0.0 } else { v }]
            })
            .collect()
    }

    fn settle(a: &mut Analyzer, frames: &[[f32; 2]]) -> Spectrum {
        for _ in 0..60 {
            a.update(frames, 1.0 / 30.0);
        }
        a.spectrum.clone()
    }

    /// The band whose bins hold `frequency`.
    fn band_of(frequency: f32) -> usize {
        let bin = (frequency / (RATE as f32 / WINDOW as f32)).round() as usize;
        let edges = Analyzer::new().edges;
        (0..BANDS).find(|&k| edges[k] <= bin && bin < edges[k + 1]).unwrap()
    }

    #[test]
    fn silence_is_zero() {
        let s = settle(&mut Analyzer::new(), &vec![[0.0; 2]; WINDOW]);
        assert!(s.bands.iter().flatten().all(|v| *v == 0.0));
    }

    #[test]
    fn a_tone_lights_its_band() {
        let mut a = Analyzer::new();
        let s = settle(&mut a, &tone(1000.0, 0.5, true));
        let k = band_of(1000.0);
        let left = &s.bands[0];
        assert!(left[k] > 0.8, "{:?}", &left[k.saturating_sub(2)..k + 3]);
        // Far bands stay low; the right channel is silent.
        assert!(left[..k.saturating_sub(8)].iter().chain(&left[k + 8..]).all(|v| *v < 0.3), "{left:?}");
        assert!(s.bands[1].iter().all(|v| *v == 0.0));
        // Loud reads above 1 (at most 1.5); quieter reads lower.
        assert!(left[k] > 1.0 && left[k] <= 1.5);
        let quiet = settle(&mut Analyzer::new(), &tone(1000.0, 0.003, false));
        assert!(quiet.bands[0][k] < 0.7 && quiet.bands[0][k] > 0.1, "{}", quiet.bands[0][k]);
        // A low tone lands low.
        let low = settle(&mut Analyzer::new(), &tone(60.0, 0.5, false));
        let peak = (0..BANDS).max_by(|a, b| low.bands[0][*a].total_cmp(&low.bands[0][*b])).unwrap();
        assert!(peak.abs_diff(band_of(60.0)) <= 2, "{peak}");
    }

    #[test]
    fn rises_fast_and_falls_slowly() {
        let mut a = Analyzer::new();
        let k = band_of(1000.0);
        let up = a.update(&tone(1000.0, 0.5, false), 0.05).bands[0][k];
        assert!(up > 0.8);
        let down = a.update(&vec![[0.0; 2]; WINDOW], 0.05).bands[0][k];
        assert!(down > 0.5 && down < up);
    }

    #[test]
    fn coarser_resolutions_take_the_loudest() {
        let mut s = Spectrum::default();
        s.bands[1][0] = 1.0;
        s.bands[1][1] = 0.5;
        assert_eq!(s.channel(1, 32)[0], 1.0);
        s.bands[1][0] = 0.25;
        assert_eq!(s.channel(1, 16)[0], 0.5);
        assert_eq!(s.channel(1, 64).len(), 64);
        assert_eq!(s.channel(0, 16), vec![0.0; 16]);
    }

    #[test]
    fn fft_matches_a_direct_transform() {
        let n = 16;
        let input: Vec<f32> = (0..n).map(|i| ((i * 7 % 5) as f32) - 2.0).collect();
        let (mut re, mut im) = (input.clone(), vec![0.0; n]);
        fft(&mut re, &mut im);
        for k in 0..n {
            let (mut r, mut i) = (0.0f32, 0.0f32);
            for (t, x) in input.iter().enumerate() {
                let a = -std::f32::consts::TAU * (k * t) as f32 / n as f32;
                r += x * a.cos();
                i += x * a.sin();
            }
            assert!((re[k] - r).abs() < 1e-3 && (im[k] - i).abs() < 1e-3, "{k}");
        }
    }
}
