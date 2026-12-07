//! Particle systems: their definitions (`particles/*.json`) and a CPU
//! simulation of them.
//!
//! A system has emitters (where and how often particles appear),
//! initializers (each particle's starting values), operators (what happens
//! to them every frame), a renderer (how they're drawn) and child systems.
//! Positions are in the particle object's own space, y up, like the scene.
//!
//! Some semantics aren't written down anywhere; the choices made here are
//! listed in docs/SCENE_RENDERER_LOG.md and were checked against Workshop
//! previews.

use std::collections::HashMap;
use std::f32::consts::TAU;

use serde_json::Value;

use crate::scene::{number, plain, vector};

type V3 = [f32; 3];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V3, b: V3) -> V3 {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn length(a: V3) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn normalize(a: V3) -> V3 {
    let l = length(a);
    if l > 1e-6 { scale(a, 1.0 / l) } else { [0.0; 3] }
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn lerp3(a: V3, b: V3, t: V3) -> V3 {
    [lerp(a[0], b[0], t[0]), lerp(a[1], b[1], t[1]), lerp(a[2], b[2], t[2])]
}

fn float(v: &Value, key: &str, default: f32) -> f32 {
    v.get(key).and_then(number).map_or(default, |f| f as f32)
}
fn vec3(v: &Value, key: &str, default: V3) -> V3 {
    vector(v.get(key).map(plain), default)
}

/// A small, fast, seedable generator (SplitMix64): the same seed gives the
/// same particles, which keeps renders reproducible.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        hash(self.0)
    }
    /// Uniform in [0, 1).
    pub fn float(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        lerp(a, b, self.float())
    }
}

fn hash(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A per-particle random number in [0, 1) that stays the same every frame:
/// for oscillators, which pick their frequency once.
fn fixed_random(seed: u64, a: usize, b: usize) -> f32 {
    (hash(seed ^ hash(((a as u64) << 32) | b as u64)) >> 40) as f32 / (1u64 << 24) as f32
}

/// Smooth 3D gradient noise in about [-1, 1].
fn noise(p: V3) -> f32 {
    let cell = p.map(f32::floor);
    let f = [p[0] - cell[0], p[1] - cell[1], p[2] - cell[2]];
    let fade = f.map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let grad = |dx: i32, dy: i32, dz: i32| {
        let key = ((cell[0] as i64 + dx as i64) as u64).wrapping_mul(0x8DA6_B343)
            ^ ((cell[1] as i64 + dy as i64) as u64).wrapping_mul(0xD816_3841)
            ^ ((cell[2] as i64 + dz as i64) as u64).wrapping_mul(0xCB1A_B31F);
        let h = hash(key);
        let g = [((h & 0xFF) as f32 / 127.5) - 1.0, (((h >> 8) & 0xFF) as f32 / 127.5) - 1.0, (((h >> 16) & 0xFF) as f32 / 127.5) - 1.0];
        g[0] * (f[0] - dx as f32) + g[1] * (f[1] - dy as f32) + g[2] * (f[2] - dz as f32)
    };
    let x00 = lerp(grad(0, 0, 0), grad(1, 0, 0), fade[0]);
    let x10 = lerp(grad(0, 1, 0), grad(1, 1, 0), fade[0]);
    let x01 = lerp(grad(0, 0, 1), grad(1, 0, 1), fade[0]);
    let x11 = lerp(grad(0, 1, 1), grad(1, 1, 1), fade[0]);
    let y0 = lerp(x00, x10, fade[1]);
    let y1 = lerp(x01, x11, fade[1]);
    lerp(y0, y1, fade[2]) * 1.5
}

/// A direction field from noise: three decorrelated noise values.
fn noise_direction(p: V3) -> V3 {
    [noise(p), noise(add(p, [31.4, 17.2, 5.9])), noise(add(p, [-11.7, 43.1, 23.3]))]
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmitterShape {
    Sphere,
    Box,
}

#[derive(Debug, Clone)]
pub struct Emitter {
    pub shape: EmitterShape,
    /// Particles a second.
    pub rate: f32,
    pub origin: V3,
    /// Multiplies the spawn offset per axis (0 flattens an axis).
    pub directions: V3,
    pub distance_min: V3,
    pub distance_max: V3,
    /// Per axis: 1 only positive offsets, -1 only negative, 0 both.
    pub sign: V3,
    /// Speed away from the origin, when either is set.
    pub speed_min: f32,
    pub speed_max: f32,
    /// Particles spawned at once at the start, instead of a rate.
    pub instantaneous: u32,
    /// Seconds before the emitter stops; 0 for never.
    pub duration: f32,
    pub delay: f32,
    pub control_point: Option<usize>,
}

impl Emitter {
    fn parse(v: &Value) -> Option<Emitter> {
        let shape = match v["name"].as_str()? {
            "sphererandom" => EmitterShape::Sphere,
            "boxrandom" => EmitterShape::Box,
            _ => return None,
        };
        Some(Emitter {
            shape,
            rate: float(v, "rate", 5.0),
            origin: vec3(v, "origin", [0.0; 3]),
            directions: vec3(v, "directions", [1.0, 1.0, 0.0]),
            distance_min: vec3(v, "distancemin", [0.0; 3]),
            distance_max: vec3(v, "distancemax", [256.0; 3]),
            sign: vec3(v, "sign", [0.0; 3]),
            speed_min: float(v, "speedmin", 0.0),
            speed_max: float(v, "speedmax", 0.0),
            instantaneous: float(v, "instantaneous", 0.0).max(0.0) as u32,
            duration: float(v, "duration", 0.0),
            delay: float(v, "delay", 0.0),
            control_point: v.get("controlpoint").and_then(number).filter(|c| *c >= 0.0).map(|c| c as usize),
        })
    }

    /// A new particle's offset from the emitter origin, and its velocity.
    fn spawn(&self, rng: &mut Rng, three_d: bool) -> (V3, V3) {
        let mut offset = match self.shape {
            EmitterShape::Sphere => {
                let (lo, hi) = (self.distance_min[0].max(0.0), self.distance_max[0].max(0.0));
                if three_d {
                    let z = rng.range(-1.0, 1.0);
                    let a = rng.range(0.0, TAU);
                    let s = (1.0 - z * z).sqrt();
                    let r = rng.range(lo.powi(3), hi.powi(3)).cbrt();
                    [s * a.cos() * r, s * a.sin() * r, z * r]
                } else {
                    let a = rng.range(0.0, TAU);
                    let r = rng.range(lo * lo, hi * hi).sqrt();
                    [a.cos() * r, a.sin() * r, 0.0]
                }
            }
            EmitterShape::Box => std::array::from_fn(|i| {
                let d = rng.range(self.distance_min[i], self.distance_max[i]);
                if rng.float() < 0.5 { -d } else { d }
            }),
        };
        offset = mul(offset, self.directions);
        for (o, sign) in offset.iter_mut().zip(self.sign) {
            if sign > 0.0 {
                *o = o.abs();
            } else if sign < 0.0 {
                *o = -o.abs();
            }
        }
        let velocity = if self.speed_max > 0.0 || self.speed_min != 0.0 {
            scale(normalize(offset), rng.range(self.speed_min, self.speed_max))
        } else {
            [0.0; 3]
        };
        (offset, velocity)
    }
}

/// A random value between `min` and `max`, `t` raised to `exponent` first.
#[derive(Debug, Clone, Copy)]
pub struct Random<T> {
    pub min: T,
    pub max: T,
    pub exponent: f32,
}

#[derive(Debug, Clone)]
pub enum Initializer {
    Lifetime(Random<f32>),
    Size(Random<f32>),
    /// 0–255 per channel.
    Color(Random<V3>),
    Alpha(Random<f32>),
    Velocity(Random<V3>),
    Rotation(Random<V3>),
    AngularVelocity(Random<V3>),
    TurbulentVelocity { speed_min: f32, speed_max: f32, scale: f32, offset: f32, time_scale: f32, phase_min: f32, phase_max: f32, forward: V3 },
    /// Places particles in turn along the line between two control points.
    SequenceBetweenControlPoints { count: u32, from: usize, to: usize },
}

impl Initializer {
    fn parse(v: &Value) -> Option<Initializer> {
        let f = |min: f32, max: f32| Random { min: float(v, "min", min), max: float(v, "max", max), exponent: float(v, "exponent", 1.0) };
        let v3 = |min: V3, max: V3| Random { min: vec3(v, "min", min), max: vec3(v, "max", max), exponent: float(v, "exponent", 1.0) };
        Some(match v["name"].as_str()? {
            "lifetimerandom" => Initializer::Lifetime(f(1.0, 1.0)),
            "sizerandom" => Initializer::Size(f(0.0, 20.0)),
            "colorrandom" => Initializer::Color(v3([0.0; 3], [255.0; 3])),
            "alpharandom" => Initializer::Alpha(f(0.05, 1.0)),
            "velocityrandom" => Initializer::Velocity(v3([-32.0, -32.0, 0.0], [32.0, 32.0, 0.0])),
            "rotationrandom" => Initializer::Rotation(v3([0.0; 3], [0.0, 0.0, TAU])),
            "angularvelocityrandom" => Initializer::AngularVelocity(v3([0.0, 0.0, -5.0], [0.0, 0.0, 5.0])),
            "turbulentvelocityrandom" => Initializer::TurbulentVelocity {
                speed_min: float(v, "speedmin", 100.0),
                speed_max: float(v, "speedmax", 250.0),
                scale: float(v, "scale", 1.0),
                offset: float(v, "offset", 0.0),
                time_scale: float(v, "timescale", 1.0),
                phase_min: float(v, "phasemin", 0.0),
                phase_max: float(v, "phasemax", 0.1),
                forward: vec3(v, "forward", [0.0, 1.0, 0.0]),
            },
            "mapsequencebetweencontrolpoints" => Initializer::SequenceBetweenControlPoints {
                count: float(v, "count", 2.0).max(1.0) as u32,
                from: float(v, "controlpointstart", 0.0) as usize,
                to: float(v, "controlpointend", 1.0) as usize,
            },
            _ => return None,
        })
    }
}

fn pick(rng: &mut Rng, r: &Random<f32>) -> f32 {
    lerp(r.min, r.max, rng.float().powf(r.exponent))
}
fn pick3(rng: &mut Rng, r: &Random<V3>) -> V3 {
    let t = [rng.float(), rng.float(), rng.float()].map(|t| t.powf(r.exponent));
    lerp3(r.min, r.max, t)
}

/// What an oscillator varies: a random frequency, scale and phase per
/// particle, chosen once.
#[derive(Debug, Clone, Copy)]
pub struct Oscillation {
    pub frequency: (f32, f32),
    pub scale: (f32, f32),
    pub phase: (f32, f32),
}

impl Oscillation {
    fn parse(v: &Value, scale: (f32, f32)) -> Oscillation {
        Oscillation {
            frequency: (float(v, "frequencymin", 0.0), float(v, "frequencymax", 10.0)),
            scale: (float(v, "scalemin", scale.0), float(v, "scalemax", scale.1)),
            phase: (float(v, "phasemin", 0.0), float(v, "phasemax", TAU)),
        }
    }

    /// (frequency, scale, phase) for a particle; `op` and `axis` keep
    /// different oscillators and axes independent.
    fn values(&self, seed: u64, op: usize, axis: usize) -> (f32, f32, f32) {
        let r = |k| fixed_random(seed, op, axis * 3 + k);
        (lerp(self.frequency.0, self.frequency.1, r(0)), lerp(self.scale.0, self.scale.1, r(1)), lerp(self.phase.0, self.phase.1, r(2)))
    }
}

/// A value that changes linearly over part of a particle's life.
#[derive(Debug, Clone, Copy)]
pub struct Ramp {
    pub start_time: f32,
    pub end_time: f32,
    pub start: V3,
    pub end: V3,
}

impl Ramp {
    fn parse(v: &Value, start: V3, end: V3) -> Ramp {
        Ramp {
            start_time: float(v, "starttime", 0.0),
            end_time: float(v, "endtime", 1.0),
            start: vec3(v, "startvalue", start),
            end: vec3(v, "endvalue", end),
        }
    }
    fn at(&self, life: f32) -> V3 {
        let span = self.end_time - self.start_time;
        let t = if span.abs() < 1e-6 { if life >= self.end_time { 1.0 } else { 0.0 } } else { ((life - self.start_time) / span).clamp(0.0, 1.0) };
        lerp3(self.start, self.end, [t; 3])
    }
}

#[derive(Debug, Clone)]
pub enum Operator {
    Movement { gravity: V3, drag: f32 },
    AngularMovement { force: V3, drag: f32 },
    /// Fractions of the particle's life.
    AlphaFade { fade_in: f32, fade_out: f32 },
    SizeChange(Ramp),
    AlphaChange(Ramp),
    ColorChange(Ramp),
    OscillateAlpha(Oscillation),
    OscillateSize(Oscillation),
    OscillatePosition { oscillation: Oscillation, mask: V3 },
    Turbulence { speed: (f32, f32), scale: f32, time_scale: f32, mask: V3, phase: (f32, f32) },
    ControlPointAttract { control_point: usize, origin: V3, scale: f32, threshold: f32 },
}

impl Operator {
    fn parse(v: &Value) -> Option<Operator> {
        Some(match v["name"].as_str()? {
            "movement" => Operator::Movement { gravity: vec3(v, "gravity", [0.0; 3]), drag: float(v, "drag", 0.0) },
            "angularmovement" => Operator::AngularMovement { force: vec3(v, "force", [0.0; 3]), drag: float(v, "drag", 0.0) },
            "alphafade" => Operator::AlphaFade { fade_in: float(v, "fadeintime", 0.5), fade_out: float(v, "fadeouttime", 0.5) },
            "sizechange" => Operator::SizeChange(Ramp::parse(v, [1.0; 3], [0.0; 3])),
            "alphachange" => Operator::AlphaChange(Ramp::parse(v, [1.0; 3], [0.0; 3])),
            "colorchange" => Operator::ColorChange(Ramp::parse(v, [1.0; 3], [1.0; 3])),
            "oscillatealpha" => Operator::OscillateAlpha(Oscillation::parse(v, (0.0, 1.0))),
            "oscillatesize" => Operator::OscillateSize(Oscillation::parse(v, (0.8, 1.2))),
            "oscillateposition" => Operator::OscillatePosition { oscillation: Oscillation::parse(v, (0.0, 10.0)), mask: vec3(v, "mask", [1.0, 1.0, 0.0]) },
            "turbulence" => Operator::Turbulence {
                speed: (float(v, "speedmin", 500.0), float(v, "speedmax", 1000.0)),
                scale: float(v, "scale", 0.005),
                time_scale: float(v, "timescale", 1.0),
                mask: vec3(v, "mask", [1.0, 1.0, 0.0]),
                phase: (float(v, "phasemin", 0.0), float(v, "phasemax", 0.1)),
            },
            "controlpointattract" => Operator::ControlPointAttract {
                control_point: float(v, "controlpoint", 0.0).max(0.0) as usize,
                origin: vec3(v, "origin", [0.0; 3]),
                scale: float(v, "scale", 100.0),
                threshold: float(v, "threshold", 512.0),
            },
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Renderer {
    Sprite,
    /// Stretched along the velocity: `length` seconds of it, within
    /// `min_length..max_length`.
    SpriteTrail { length: f32, min_length: f32, max_length: f32 },
    /// All the particles joined in the order they appeared, each segment
    /// split into `subdivision` more.
    Rope { subdivision: u32 },
    /// Each particle drags a rope through where it was in the last
    /// `length` seconds.
    RopeTrail { length: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChildKind {
    /// Another system alongside.
    Static,
    /// Emits from every particle of the parent, following it.
    Follow,
    /// Bursts where the parent's particles appear.
    Spawn,
    /// Bursts where they die.
    Death,
}

#[derive(Debug, Clone)]
pub struct Child {
    pub kind: ChildKind,
    pub file: String,
    pub origin: V3,
    pub max_count: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationMode {
    /// Through the sheet over the particle's life, repeating.
    Sequence,
    /// Through it once.
    Once,
    /// One random frame each.
    Random,
}

#[derive(Debug, Clone)]
pub struct ControlPoint {
    pub offset: V3,
    /// Follows the pointer (flag 1).
    pub pointer: bool,
}

/// A particle system as its JSON describes it.
#[derive(Debug, Clone)]
pub struct Definition {
    pub material: Option<String>,
    pub max_count: u32,
    /// Seconds simulated before the first frame.
    pub start_time: f32,
    pub flags: u32,
    pub emitters: Vec<Emitter>,
    pub initializers: Vec<Initializer>,
    pub operators: Vec<Operator>,
    pub renderer: Renderer,
    pub children: Vec<Child>,
    pub control_points: Vec<ControlPoint>,
    pub animation_mode: AnimationMode,
    pub sequence_multiplier: f32,
    /// Names of parts not simulated, for reports.
    pub unsupported: Vec<String>,
}

impl Definition {
    pub fn parse(v: &Value) -> Definition {
        let mut unsupported = Vec::new();
        let list = |key: &str| v.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let emitters = list("emitter")
            .iter()
            .filter_map(|e| {
                let r = Emitter::parse(e);
                if r.is_none() {
                    unsupported.push(format!("emitter {}", e["name"].as_str().unwrap_or("?")));
                }
                r
            })
            .collect();
        let initializers = list("initializer")
            .iter()
            .filter_map(|e| {
                let r = Initializer::parse(e);
                if r.is_none() {
                    unsupported.push(format!("initializer {}", e["name"].as_str().unwrap_or("?")));
                }
                r
            })
            .collect();
        let operators = list("operator")
            .iter()
            .filter_map(|e| {
                let r = Operator::parse(e);
                if r.is_none() {
                    unsupported.push(format!("operator {}", e["name"].as_str().unwrap_or("?")));
                }
                r
            })
            .collect();
        let renderers = list("renderer");
        let renderer = match renderers.first() {
            None => Renderer::Sprite,
            Some(r) => match r["name"].as_str().unwrap_or("sprite") {
                "spritetrail" => Renderer::SpriteTrail {
                    length: float(r, "length", 0.05),
                    min_length: float(r, "minlength", 0.0),
                    max_length: float(r, "maxlength", 10.0),
                },
                "rope" => Renderer::Rope { subdivision: float(r, "subdivision", 0.0).max(0.0) as u32 },
                "ropetrail" => Renderer::RopeTrail { length: float(r, "length", 0.2).max(0.0) },
                _ => Renderer::Sprite,
            },
        };
        let children = list("children")
            .iter()
            .filter_map(|c| {
                Some(Child {
                    kind: match c["type"].as_str().unwrap_or("static") {
                        "eventfollow" => ChildKind::Follow,
                        "eventspawn" => ChildKind::Spawn,
                        "eventdeath" => ChildKind::Death,
                        _ => ChildKind::Static,
                    },
                    file: c["name"].as_str()?.to_owned(),
                    origin: vec3(c, "origin", [0.0; 3]),
                    max_count: c.get("maxcount").and_then(number).map(|n| n as u32),
                })
            })
            .collect();
        let mut control_points = vec![ControlPoint { offset: [0.0; 3], pointer: false }; 8];
        for cp in list("controlpoint") {
            let id = cp.get("id").and_then(number).unwrap_or(0.0) as usize;
            if id < control_points.len() {
                control_points[id] = ControlPoint {
                    offset: vec3(&cp, "offset", [0.0; 3]),
                    pointer: (float(&cp, "flags", 0.0) as u32) & 1 != 0,
                };
            }
        }
        let animation_mode = match v["animationmode"].as_str() {
            Some("once") => AnimationMode::Once,
            Some("randomframe") => AnimationMode::Random,
            _ => AnimationMode::Sequence,
        };
        Definition {
            material: v["material"].as_str().map(str::to_owned),
            max_count: float(v, "maxcount", 100.0).max(0.0) as u32,
            start_time: float(v, "starttime", 0.0).max(0.0),
            flags: float(v, "flags", 0.0) as u32,
            emitters,
            initializers,
            operators,
            renderer,
            children,
            control_points,
            animation_mode,
            sequence_multiplier: Some(float(v, "sequencemultiplier", 1.0)).filter(|m| *m > 0.0).unwrap_or(1.0),
            unsupported,
        }
    }

    /// Spawns in three dimensions (flag 4) rather than on the plane.
    pub fn three_d(&self) -> bool {
        self.flags & 4 != 0
    }
}

/// The scene object's `instanceoverride`: multipliers on the system's
/// values, except `colorn`, which is a colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Overrides {
    pub count: f32,
    pub rate: f32,
    pub size: f32,
    pub speed: f32,
    pub alpha: f32,
    pub lifetime: f32,
    pub color: V3,
    /// Control point offsets, by index.
    pub control_points: HashMap<usize, V3>,
}

impl Default for Overrides {
    fn default() -> Self {
        Overrides { count: 1.0, rate: 1.0, size: 1.0, speed: 1.0, alpha: 1.0, lifetime: 1.0, color: [1.0; 3], control_points: HashMap::new() }
    }
}

impl Overrides {
    /// Sets one by its scene key (`rate`, `colorn`, ...), as scripts do.
    /// False for a key this doesn't know.
    pub fn set(&mut self, key: &str, v: &[f32]) -> bool {
        let Some(&first) = v.first() else { return false };
        let three = |scale: f32| -> V3 { std::array::from_fn(|i| v.get(i).copied().unwrap_or(first) * scale) };
        match key {
            "count" => self.count = first.max(0.0),
            "rate" => self.rate = first.max(0.0),
            "size" => self.size = first,
            "speed" => self.speed = first,
            "alpha" => self.alpha = first,
            "lifetime" => self.lifetime = first,
            "colorn" => self.color = three(1.0),
            "color" => self.color = three(1.0 / 255.0),
            _ => return false,
        }
        true
    }

    pub fn parse(v: Option<&Value>) -> Overrides {
        let mut o = Overrides::default();
        let Some(v) = v.filter(|v| v.is_object()) else { return o };
        o.count = float(v, "count", 1.0).max(0.0);
        o.rate = float(v, "rate", 1.0).max(0.0);
        o.size = float(v, "size", 1.0);
        o.speed = float(v, "speed", 1.0);
        o.alpha = float(v, "alpha", 1.0);
        o.lifetime = float(v, "lifetime", 1.0);
        o.color = vec3(v, "colorn", vec3(v, "color", [255.0; 3]).map(|c| c / 255.0));
        for i in 0..8 {
            if let Some(p) = v.get(format!("controlpoint{i}")) {
                o.control_points.insert(i, vector(Some(plain(p)), [0.0; 3]));
            }
        }
        o
    }
}

#[derive(Debug, Clone)]
pub struct Particle {
    pub id: u64,
    pub position: V3,
    pub velocity: V3,
    pub rotation: V3,
    pub angular_velocity: V3,
    /// Size, alpha and colour as initialized; operators scale them each frame.
    pub size0: f32,
    pub alpha0: f32,
    pub color0: V3,
    pub size: f32,
    pub alpha: f32,
    pub color: V3,
    pub age: f32,
    pub lifetime: f32,
    /// For random-frame sprite sheets.
    pub frame: f32,
    /// Where it's been, oldest first, with the time it was there, for
    /// rope trails.
    pub history: Vec<(f32, V3)>,
    seed: u64,
}

/// A point on a rope: where, its size (the rope is twice as wide: the
/// stock shader puts the edges at ±size), what colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RopePoint {
    pub position: V3,
    pub size: f32,
    pub color: [f32; 4],
}

/// A running particle system and its children.
pub struct System {
    pub definition: Definition,
    pub overrides: Overrides,
    pub particles: Vec<Particle>,
    pub children: Vec<(Child, System)>,
    /// Scene time, for noise.
    time: f32,
    /// Seconds simulated, start time included, for emitter delays.
    clock: f32,
    started: bool,
    timers: Vec<f32>,
    /// Instantaneous emitters that have fired.
    fired: Vec<bool>,
    /// Emission timers per parent particle, for follow children.
    follow_timers: HashMap<u64, Vec<f32>>,
    sequence: u32,
    next_id: u64,
    rng: Rng,
    /// The origin this system's emitters add (a child's offset).
    pub origin: V3,
    /// Where the pointer is, in the system's own space, once known: control
    /// points that follow the pointer are there.
    pointer: Option<V3>,
}

/// What a step produced that children respond to.
#[derive(Default)]
struct Events {
    spawned: Vec<V3>,
    died: Vec<V3>,
}

impl System {
    /// Replaces the instance overrides, for this system and its children.
    /// Particles already out keep what they were spawned with.
    pub fn set_overrides(&mut self, overrides: &Overrides) {
        self.overrides = overrides.clone();
        for (_, child) in &mut self.children {
            child.set_overrides(overrides);
        }
    }

    /// `load` reads child definitions by file name.
    pub fn new(definition: Definition, overrides: Overrides, seed: u64, load: &mut dyn FnMut(&str) -> Option<Definition>) -> System {
        let mut children = Vec::new();
        for (i, child) in definition.children.iter().enumerate() {
            if let Some(mut d) = load(&child.file) {
                if let Some(n) = child.max_count {
                    d.max_count = n;
                }
                let mut sys = System::new(d, overrides.clone(), hash(seed ^ (i as u64 + 1)), load);
                sys.origin = child.origin;
                children.push((child.clone(), sys));
            }
        }
        let timers = vec![0.0; definition.emitters.len()];
        let fired = vec![false; definition.emitters.len()];
        System {
            definition,
            overrides,
            particles: Vec::new(),
            children,
            time: 0.0,
            clock: 0.0,
            started: false,
            timers,
            fired,
            follow_timers: HashMap::new(),
            sequence: 0,
            next_id: 0,
            rng: Rng::new(seed),
            origin: [0.0; 3],
            pointer: None,
        }
    }

    /// Where the pointer is, in the system's own space; None while unknown.
    pub fn set_pointer(&mut self, pointer: Option<V3>) {
        self.pointer = pointer;
        for (_, c) in &mut self.children {
            c.set_pointer(pointer);
        }
    }

    fn set_time(&mut self, time: f32) {
        self.time = time;
        for (_, c) in &mut self.children {
            c.set_time(time);
        }
    }

    fn max_count(&self) -> usize {
        (self.definition.max_count as f32 * self.overrides.count).floor() as usize
    }

    fn control_point(&self, i: usize) -> V3 {
        if let Some(pointer) = self.pointer
            && self.definition.control_points.get(i).is_some_and(|c| c.pointer)
        {
            return pointer;
        }
        self.overrides
            .control_points
            .get(&i)
            .copied()
            .or_else(|| self.definition.control_points.get(i).map(|c| c.offset))
            .unwrap_or([0.0; 3])
    }

    /// Moves the system on to `time` seconds since the scene started. The
    /// first call runs the system's start time and then the scene's time
    /// so far (at most a minute of it), in 30 fps steps, so a first frame
    /// at any time looks like it would after running that long.
    pub fn update(&mut self, time: f32) {
        if !self.started {
            self.started = true;
            let step: f32 = 1.0 / 30.0;
            let from = (time - 60.0).max(0.0);
            let mut t = from - self.definition.start_time;
            while t + 1e-4 < time {
                let dt = step.min(time - t);
                self.set_time(t.max(0.0));
                self.step(dt, None);
                t += dt;
            }
            self.set_time(time);
            return;
        }
        let dt = (time - self.time).clamp(0.0, 0.1);
        self.set_time(time);
        if dt > 0.0 {
            self.step(dt, None);
        }
    }

    /// One step of `dt` seconds. `sources` are parent particles for follow
    /// children: emitters run once per source, at its position.
    fn step(&mut self, dt: f32, sources: Option<&[(u64, V3)]>) {
        let mut events = Events::default();
        self.clock += dt;
        self.emit(dt, sources, &mut events);
        for p in &mut self.particles {
            p.age += dt;
        }
        self.operate(dt);
        if let Renderer::RopeTrail { length } = self.definition.renderer {
            let now = self.clock;
            for p in &mut self.particles {
                p.history.push((now, p.position));
                let keep = p.history.iter().position(|(t, _)| now - t <= length).unwrap_or(p.history.len());
                // One older point too, so the trail reaches its full length.
                p.history.drain(..keep.saturating_sub(1));
            }
        }
        let mut alive = Vec::with_capacity(self.particles.len());
        for p in self.particles.drain(..) {
            if p.age < p.lifetime {
                alive.push(p);
            } else {
                events.died.push(p.position);
            }
        }
        self.particles = alive;
        self.time_children(dt, &events);
    }

    fn time_children(&mut self, dt: f32, events: &Events) {
        let sources: Vec<(u64, V3)> = self.particles.iter().map(|p| (p.id, p.position)).collect();
        for (child, sys) in &mut self.children {
            match child.kind {
                ChildKind::Static => sys.step(dt, None),
                ChildKind::Follow => sys.step(dt, Some(&sources)),
                ChildKind::Spawn | ChildKind::Death => {
                    let at = if child.kind == ChildKind::Spawn { &events.spawned } else { &events.died };
                    for p in at {
                        sys.burst(*p);
                    }
                    sys.step(dt, Some(&[]));
                }
            }
        }
    }

    /// For event children: each emitter's burst (its `instantaneous` count,
    /// else one particle) at `at`.
    fn burst(&mut self, at: V3) {
        for e in 0..self.definition.emitters.len() {
            let n = self.definition.emitters[e].instantaneous.max(1);
            for _ in 0..n {
                self.spawn(e, at);
            }
        }
    }

    fn emit(&mut self, dt: f32, sources: Option<&[(u64, V3)]>, events: &mut Events) {
        let before = self.particles.len();
        match sources {
            None => {
                for e in 0..self.definition.emitters.len() {
                    let emitter = &self.definition.emitters[e];
                    // Emitters that follow the pointer stay quiet until we
                    // know where it is: at a made-up spot they'd leave a
                    // blob in the middle of the screen.
                    let point = emitter.control_point.unwrap_or(0);
                    if self.pointer.is_none() && self.definition.control_points.get(point).is_some_and(|c| c.pointer) {
                        continue;
                    }
                    let elapsed = self.clock;
                    if elapsed < emitter.delay || (emitter.duration > 0.0 && elapsed > emitter.delay + emitter.duration) {
                        continue;
                    }
                    if emitter.instantaneous > 0 {
                        // Once, at the start.
                        if !self.fired[e] {
                            self.fired[e] = true;
                            for _ in 0..emitter.instantaneous {
                                self.spawn(e, [0.0; 3]);
                            }
                        }
                        continue;
                    }
                    let n = self.count_due(e, dt);
                    for _ in 0..n {
                        self.spawn(e, [0.0; 3]);
                    }
                }
            }
            Some(sources) => {
                // Follow children: each parent particle has its own timers.
                let emitters = self.definition.emitters.len();
                let mut timers = std::mem::take(&mut self.follow_timers);
                timers.retain(|id, _| sources.iter().any(|(s, _)| s == id));
                for (id, at) in sources {
                    let t = timers.entry(*id).or_insert_with(|| vec![0.0; emitters]);
                    for (e, timer) in t.iter_mut().enumerate() {
                        let emitter = &self.definition.emitters[e];
                        *timer += dt * emitter.rate * self.overrides.rate;
                        let n = timer.floor();
                        *timer -= n;
                        for _ in 0..n as u32 {
                            self.spawn(e, *at);
                        }
                    }
                }
                self.follow_timers = timers;
            }
        }
        events.spawned.extend(self.particles[before..].iter().map(|p| p.position));
    }

    fn count_due(&mut self, e: usize, dt: f32) -> u32 {
        let emitter = &self.definition.emitters[e];
        self.timers[e] += dt * emitter.rate * self.overrides.rate;
        let n = self.timers[e].floor();
        self.timers[e] -= n;
        n.max(0.0) as u32
    }

    fn spawn(&mut self, e: usize, at: V3) {
        if self.particles.len() >= self.max_count() {
            return;
        }
        let o = self.overrides.clone();
        let emitter = self.definition.emitters[e].clone();
        let three_d = self.definition.three_d();
        let (offset, velocity) = emitter.spawn(&mut self.rng, three_d);
        let mut origin = add(add(self.origin, emitter.origin), at);
        // An emitter without a control point of its own uses point 0 when
        // that follows the pointer (as the quiet check in `emit` assumes).
        let point = emitter.control_point.or_else(|| self.definition.control_points.first().filter(|c| c.pointer).map(|_| 0));
        if let Some(cp) = point {
            origin = add(origin, self.control_point(cp));
        }
        self.next_id += 1;
        let mut p = Particle {
            id: self.next_id,
            position: add(origin, offset),
            velocity: scale(velocity, o.speed),
            rotation: [0.0; 3],
            angular_velocity: [0.0; 3],
            size0: 20.0 * o.size,
            alpha0: o.alpha,
            color0: o.color,
            size: 0.0,
            alpha: 0.0,
            color: [0.0; 3],
            age: 0.0,
            lifetime: o.lifetime,
            frame: 0.0,
            history: Vec::new(),
            seed: self.rng.next_u64(),
        };
        let initializers = self.definition.initializers.clone();
        for init in &initializers {
            let rng = &mut self.rng;
            match init {
                Initializer::Lifetime(r) => p.lifetime = pick(rng, r) * o.lifetime,
                Initializer::Size(r) => p.size0 = pick(rng, r) * o.size,
                Initializer::Color(r) => {
                    // One random factor for all three channels: min "255 255 255",
                    // max "95 98 100" is white to grey, not every colour.
                    let t = rng.float().powf(r.exponent);
                    p.color0 = mul(lerp3(r.min, r.max, [t; 3]).map(|c| c / 255.0), o.color);
                }
                Initializer::Alpha(r) => p.alpha0 = pick(rng, r) * o.alpha,
                Initializer::Velocity(r) => p.velocity = add(p.velocity, scale(pick3(rng, r), o.speed)),
                Initializer::Rotation(r) => p.rotation = pick3(rng, r),
                Initializer::AngularVelocity(r) => p.angular_velocity = scale(pick3(rng, r), o.speed),
                Initializer::TurbulentVelocity { speed_min, speed_max, scale: cone, offset, time_scale, phase_min, phase_max, forward } => {
                    let speed = rng.range(*speed_min, *speed_max);
                    let phase = rng.range(*phase_min, *phase_max);
                    let at = add(scale(p.position, 0.01), [self.time * time_scale + phase, phase * 0.7, phase * 1.3]);
                    let mut dir = noise_direction(at);
                    if !three_d {
                        dir[2] = 0.0;
                    }
                    let mut dir = normalize(dir);
                    if dir == [0.0; 3] {
                        dir = normalize(*forward);
                    }
                    // `scale` below 2 keeps the direction within a cone of
                    // scale × 90° around forward.
                    let fwd = normalize(*forward);
                    let fa = fwd[1].atan2(fwd[0]);
                    let mut a = dir[1].atan2(dir[0]);
                    if *cone < 2.0 {
                        let limit = cone * std::f32::consts::FRAC_PI_2;
                        let mut d = a - fa;
                        d = (d + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
                        a = fa + d.clamp(-limit, limit);
                    }
                    a += offset;
                    let planar = [a.cos(), a.sin(), if three_d { dir[2] } else { 0.0 }];
                    p.velocity = add(p.velocity, scale(normalize(planar), speed * o.speed));
                }
                Initializer::SequenceBetweenControlPoints { count, from, to } => {
                    let (a, b) = (self.control_point(*from), self.control_point(*to));
                    let i = self.sequence % count;
                    self.sequence = self.sequence.wrapping_add(1);
                    let t = if *count > 1 { i as f32 / (*count - 1) as f32 } else { 0.0 };
                    p.position = add(self.origin, lerp3(a, b, [t; 3]));
                }
            }
        }
        p.size = p.size0;
        p.alpha = p.alpha0;
        p.color = p.color0;
        p.frame = self.rng.float();
        self.particles.push(p);
    }

    fn operate(&mut self, dt: f32) {
        let speed = self.overrides.speed;
        let time = self.time;
        // A point that follows the pointer is nowhere until the pointer is
        // known: nothing attracts to it.
        let unplaced = |i: usize| self.pointer.is_none() && self.definition.control_points.get(i).is_some_and(|c| c.pointer);
        let cps: Vec<Option<V3>> = (0..8).map(|i| (!unplaced(i)).then(|| self.control_point(i))).collect();
        for p in &mut self.particles {
            p.size = p.size0;
            p.alpha = p.alpha0;
            p.color = p.color0;
            let life = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
            for (k, op) in self.definition.operators.iter().enumerate() {
                match op {
                    Operator::Movement { gravity, drag } => {
                        p.position = add(p.position, scale(p.velocity, dt));
                        p.velocity = add(p.velocity, scale(*gravity, dt * speed));
                        p.velocity = scale(p.velocity, (1.0 - drag * dt).max(0.0));
                    }
                    Operator::AngularMovement { force, drag } => {
                        p.rotation = add(p.rotation, scale(p.angular_velocity, dt));
                        p.angular_velocity = add(p.angular_velocity, scale(*force, dt * speed));
                        p.angular_velocity = scale(p.angular_velocity, (1.0 - drag * dt).max(0.0));
                    }
                    Operator::AlphaFade { fade_in, fade_out } => {
                        if *fade_in > 0.0 && life < *fade_in {
                            p.alpha *= life / fade_in;
                        }
                        if life > *fade_out && *fade_out < 1.0 {
                            p.alpha *= 1.0 - (life - fade_out) / (1.0 - fade_out);
                        }
                    }
                    Operator::SizeChange(r) => p.size *= r.at(life)[0],
                    Operator::AlphaChange(r) => p.alpha *= r.at(life)[0],
                    Operator::ColorChange(r) => p.color = mul(p.color, r.at(life)),
                    Operator::OscillateAlpha(osc) => {
                        let (f, _, phase) = osc.values(p.seed, k, 0);
                        p.alpha *= lerp(osc.scale.0, osc.scale.1, ((f * p.age + phase).cos() + 1.0) / 2.0);
                    }
                    Operator::OscillateSize(osc) => {
                        let (f, _, phase) = osc.values(p.seed, k, 0);
                        p.size *= lerp(osc.scale.0, osc.scale.1, ((f * p.age + phase).cos() + 1.0) / 2.0);
                    }
                    Operator::OscillatePosition { oscillation, mask } => {
                        for (axis, m) in mask.iter().enumerate() {
                            if *m == 0.0 {
                                continue;
                            }
                            let (f, s, phase) = oscillation.values(p.seed, k, axis);
                            p.position[axis] += -s * f * (f * p.age + phase).sin() * dt * m * speed;
                        }
                    }
                    Operator::Turbulence { speed: (lo, hi), scale: s, time_scale, mask, phase } => {
                        let sp = lerp(*lo, *hi, fixed_random(p.seed, k, 0));
                        if sp <= 1e-4 {
                            continue;
                        }
                        let ph = lerp(phase.0, phase.1, fixed_random(p.seed, k, 1));
                        let at = add(scale(p.position, s * 2.0), [ph + time * time_scale; 3]);
                        let dir = normalize(mul(noise_direction(at), *mask));
                        p.velocity = add(p.velocity, scale(dir, sp * dt * speed));
                    }
                    Operator::ControlPointAttract { control_point, origin, scale: s, threshold } => {
                        let Some(point) = cps.get(*control_point).copied().unwrap_or(Some([0.0; 3])) else { continue };
                        let target = add(point, *origin);
                        let d = sub(target, p.position);
                        let dist = length(d);
                        if dist > 1e-3 && dist < *threshold {
                            p.velocity = add(p.velocity, scale(normalize(d), s * dt * speed));
                        }
                    }
                }
            }
        }
    }

    /// This system and its children, depth first: how they're drawn, in
    /// order.
    pub fn flatten(&self) -> Vec<&System> {
        let mut out = vec![self];
        for (_, c) in &self.children {
            out.extend(c.flatten());
        }
        out
    }

    /// The ropes to draw, for rope renderers: points in order along each.
    pub fn ropes(&self) -> Vec<Vec<RopePoint>> {
        let point = |p: &Particle, position: V3| RopePoint {
            position,
            size: p.size,
            color: [p.color[0], p.color[1], p.color[2], p.alpha.clamp(0.0, 1.0)],
        };
        match self.definition.renderer {
            Renderer::Rope { subdivision } => {
                let mut ordered: Vec<&Particle> = self.particles.iter().collect();
                ordered.sort_by_key(|p| p.id);
                let points: Vec<RopePoint> = ordered.iter().map(|p| point(p, p.position)).collect();
                vec![subdivide(&points, subdivision)]
            }
            Renderer::RopeTrail { .. } => self
                .particles
                .iter()
                .map(|p| {
                    let mut points: Vec<RopePoint> = p.history.iter().map(|(_, at)| point(p, *at)).collect();
                    if points.last().is_none_or(|l| l.position != p.position) {
                        points.push(point(p, p.position));
                    }
                    points
                })
                .filter(|r| r.len() >= 2)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The sprite-sheet position (0..1) a particle shows.
    pub fn sheet_position(&self, p: &Particle, frames: u32) -> f32 {
        let life = p.age / p.lifetime.max(1e-6);
        let m = self.definition.sequence_multiplier;
        match self.definition.animation_mode {
            AnimationMode::Once => (life * m).min(0.9999),
            AnimationMode::Sequence => (life * m).fract(),
            AnimationMode::Random => ((p.frame * frames.max(1) as f32).floor() + 0.5) / frames.max(1) as f32,
        }
    }
}

/// `n` more points between each pair, on a Bézier through the neighbours
/// (handles 0.15 of the way to the next point beyond, as the stock rope
/// geometry shader does), with size and colour blended.
pub fn subdivide(points: &[RopePoint], n: u32) -> Vec<RopePoint> {
    if n == 0 || points.len() < 2 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(points.len() * (n as usize + 1));
    for i in 0..points.len() - 1 {
        let (a, b) = (points[i], points[i + 1]);
        let prev = if i > 0 { points[i - 1].position } else { a.position };
        let next = points.get(i + 2).map_or(b.position, |p| p.position);
        let c0 = add(a.position, scale(sub(b.position, prev), 0.15));
        let c1 = add(b.position, scale(sub(a.position, next), 0.15));
        out.push(a);
        for k in 1..=n {
            let t = k as f32 / (n + 1) as f32;
            let u = 1.0 - t;
            let position = add(
                add(scale(a.position, u * u * u), scale(c0, 3.0 * u * u * t)),
                add(scale(c1, 3.0 * u * t * t), scale(b.position, t * t * t)),
            );
            let color = std::array::from_fn(|c| lerp(a.color[c], b.color[c], t));
            out.push(RopePoint { position, size: lerp(a.size, b.size, t), color });
        }
    }
    out.push(*points.last().unwrap());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snow() -> Definition {
        Definition::parse(&json!({
            "material": "materials/presets/snowflat.json", "maxcount": 300, "starttime": 15,
            "emitter": [{"name": "sphererandom", "rate": 15, "origin": "0 650 0", "directions": "1 0.03 0",
                         "distancemin": 10, "distancemax": 1200}],
            "initializer": [{"name": "lifetimerandom", "min": 15, "max": 23}, {"name": "sizerandom", "min": 2, "max": 30},
                            {"name": "velocityrandom", "min": "-10 -50 0", "max": "-37 -90 0"},
                            {"name": "colorrandom", "min": "255 255 255", "max": "95 98 100"}],
            "operator": [{"name": "movement", "gravity": "0 0 0"},
                         {"name": "oscillateposition", "mask": "1 0.5 0", "scalemin": 20, "scalemax": 35,
                          "frequencymin": 0.8, "frequencymax": 1.0},
                         {"name": "alphafade", "fadeintime": 0.1}]
        }))
    }

    #[test]
    fn pointer_emitters_wait_for_the_pointer() {
        let d = Definition::parse(&json!({
            "maxcount": 100,
            "controlpoint": [{"id": 0, "flags": 1}],
            "emitter": [{"name": "sphererandom", "rate": 30, "distancemax": 0}],
            "initializer": [{"name": "lifetimerandom", "min": 5, "max": 5}],
        }));
        let mut sys = System::new(d, Overrides::default(), 1, &mut |_| None);
        sys.update(0.0);
        sys.update(0.5);
        assert!(sys.particles.is_empty(), "quiet while the pointer is unknown");
        sys.set_pointer(Some([300.0, -200.0, 0.0]));
        sys.update(0.6);
        sys.update(0.7);
        assert!(!sys.particles.is_empty());
        for p in &sys.particles {
            assert!((p.position[0] - 300.0).abs() < 1.0 && (p.position[1] + 200.0).abs() < 1.0, "{:?}", p.position);
        }
    }

    #[test]
    fn parses_and_runs() {
        let d = snow();
        assert!(d.unsupported.is_empty(), "{:?}", d.unsupported);
        assert_eq!(d.emitters.len(), 1);
        let mut sys = System::new(d, Overrides::default(), 1, &mut |_| None);
        sys.update(0.0);
        // 15 s at 15/s, lifetimes 15–23 s: about 225 alive, under the cap.
        let n = sys.particles.len();
        assert!((180..=300).contains(&n), "{n}");
        for p in &sys.particles {
            assert!(p.velocity[1] < 0.0, "falls");
            assert!(p.size >= 2.0 && p.size <= 30.0);
            assert!(p.color.iter().all(|c| (0.0..=1.0).contains(c)));
            assert!(p.position[0].abs() < 1600.0);
        }
        // Spawned on a flat band around y = 650 that then falls.
        let newest = sys.particles.last().unwrap();
        assert!((newest.position[1] - 650.0).abs() < 100.0, "{:?}", newest.position);
        sys.update(1.0 / 30.0);
        sys.update(2.0 / 30.0);
        assert!(sys.particles.len() <= 300);
    }

    #[test]
    fn same_seed_same_particles() {
        let run = || {
            let mut s = System::new(snow(), Overrides::default(), 7, &mut |_| None);
            s.update(0.0);
            s.particles.iter().map(|p| p.position).collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn overrides_and_children() {
        let parent = Definition::parse(&json!({
            "maxcount": 10, "emitter": [{"name": "boxrandom", "rate": 100, "distancemax": "5 5 0"}],
            "initializer": [{"name": "lifetimerandom", "min": 10, "max": 10}],
            "operator": [{"name": "movement"}],
            "children": [{"name": "child.json", "type": "eventfollow"}]
        }));
        let child = json!({
            "maxcount": 1000, "emitter": [{"name": "sphererandom", "rate": 10, "distancemax": 0}],
            "initializer": [{"name": "lifetimerandom", "min": 0.5, "max": 0.5}]
        });
        let o = Overrides::parse(Some(&json!({"count": 0.5, "colorn": "0.5 0.5 0.5"})));
        let mut sys = System::new(parent, o, 3, &mut |f| (f == "child.json").then(|| Definition::parse(&child)));
        assert_eq!(sys.children.len(), 1);
        sys.update(0.0);
        for i in 1..=30 {
            sys.update(i as f32 / 30.0);
        }
        assert_eq!(sys.particles.len(), 5, "maxcount × count");
        assert_eq!(sys.particles[0].color, [0.5; 3]);
        // Five parents at 10/s for about a second, half-second lives.
        let n = sys.children[0].1.particles.len();
        assert!((10..=40).contains(&n), "{n}");
        assert_eq!(sys.flatten().len(), 2);
    }

    #[test]
    fn ropes() {
        let rope = |renderer: Value| {
            Definition::parse(&json!({
                "maxcount": 20, "emitter": [{"name": "boxrandom", "rate": 10, "distancemax": "100 100 0"}],
                "initializer": [{"name": "lifetimerandom", "min": 5, "max": 5}, {"name": "velocityrandom", "min": "50 0 0", "max": "50 0 0"}],
                "operator": [{"name": "movement"}], "renderer": [renderer]
            }))
        };
        let mut s = System::new(rope(json!({"name": "rope", "subdivision": 2})), Overrides::default(), 1, &mut |_| None);
        s.update(1.0);
        let n = s.particles.len();
        let r = s.ropes();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].len(), (n - 1) * 3 + 1, "two more points per segment");

        let mut s = System::new(rope(json!({"name": "ropetrail", "length": 0.2})), Overrides::default(), 1, &mut |_| None);
        s.update(1.0);
        for i in 1..=30 {
            s.update(1.0 + i as f32 / 30.0);
        }
        let r = s.ropes();
        assert_eq!(r.len(), s.particles.len());
        // 0.2 s of 50 px/s behind each particle.
        for (trail, p) in r.iter().zip(&s.particles).filter(|(_, p)| p.age > 0.3) {
            assert_eq!(trail.last().unwrap().position, p.position);
            let span = p.position[0] - trail[0].position[0];
            assert!(span > 5.0 && span < 15.0, "{span}");
        }
    }

    #[test]
    fn noise_is_smooth_and_bounded() {
        let a = noise([0.3, 0.4, 0.5]);
        let b = noise([0.301, 0.4, 0.5]);
        assert!((a - b).abs() < 0.05);
        for i in 0..1000 {
            let v = noise([i as f32 * 0.37, i as f32 * 0.11, 1.0]);
            assert!(v.abs() <= 2.0, "{v}");
        }
    }
}
