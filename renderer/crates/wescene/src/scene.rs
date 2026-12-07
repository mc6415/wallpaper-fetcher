//! The scene description: `scene.json`, the models, materials and effects
//! it points at. Values here are what the renderer needs; the JSON is kept
//! for anything not modelled yet.
//!
//! Wallpaper Engine writes values loosely: vectors as `"1 2 3"` strings,
//! numbers or arrays; values the user can change or scripts drive as
//! `{"user": ..., "value": ...}` or `{"script": ..., "value": ...}`. The
//! helpers here take any of those.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::assets::Assets;
use crate::error::{Result, format_error};

/// A project's user properties (`project.json` → `general.properties`), by
/// name: their current values.
pub fn user_properties(project: &Value) -> BTreeMap<String, Value> {
    project["general"]["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.get("value")?.clone())))
        .collect()
}

/// Sets values bound to user properties (`{"user": "name", "value": x}`)
/// anywhere in `v` from the properties. A conditional binding
/// (`{"user": {"name": ..., "condition": c}, "value": x}`, for combo
/// properties) becomes whether the property is `c`. The rest of the value,
/// such as a script, is kept.
pub fn bind_user_properties(v: &mut Value, properties: &BTreeMap<String, Value>) {
    match v {
        Value::Object(o) => {
            if let (Some(user), Some(current)) = (o.get("user"), o.get("value"))
                && let Some(bound) = bound_value(user, current, properties)
            {
                o.insert("value".into(), bound);
            }
            for child in o.values_mut() {
                bind_user_properties(child, properties);
            }
        }
        Value::Array(a) => {
            for child in a {
                bind_user_properties(child, properties);
            }
        }
        _ => {}
    }
}

fn bound_value(user: &Value, current: &Value, properties: &BTreeMap<String, Value>) -> Option<Value> {
    match user {
        Value::String(name) => {
            let p = properties.get(name)?;
            // In the type the scene has there.
            Some(match current {
                Value::Bool(_) => Value::Bool(boolean(Some(p), false)),
                Value::Number(_) => number(p).and_then(serde_json::Number::from_f64).map_or_else(|| p.clone(), Value::Number),
                _ => p.clone(),
            })
        }
        Value::Object(u) => {
            let p = properties.get(u.get("name")?.as_str()?)?;
            Some(Value::Bool(loosely_equal(p, u.get("condition")?)))
        }
        _ => None,
    }
}

/// Combo values are written as strings or numbers: `"1"` is `1`.
fn loosely_equal(a: &Value, b: &Value) -> bool {
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.as_str().map(str::trim) == b.as_str().map(str::trim) && a.is_string(),
    }
}

/// `{"value": x, "user": ...}` and `{"value": x, "script": ...}` → `x`.
pub fn plain(v: &Value) -> &Value {
    match v {
        Value::Object(o) if o.contains_key("value") => plain(&o["value"]),
        other => other,
    }
}

/// A number, a bool as 0/1, or a numeric string.
pub fn number(v: &Value) -> Option<f64> {
    match plain(v) {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as u8 as f64),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// All the numbers in a vector value: `"1 2 3"`, `[1, 2, 3]` or `5`.
pub fn numbers(v: &Value) -> Vec<f64> {
    match plain(v) {
        Value::String(s) => s.split([' ', ',']).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect(),
        Value::Array(a) => a.iter().filter_map(number).collect(),
        other => number(other).into_iter().collect(),
    }
}

/// The numbers of a value at `time` seconds: keyframe animations
/// (`{"animation": {...}, "value": ...}`) are evaluated, anything else is
/// [`numbers`].
pub fn numbers_at(v: &Value, time: f64) -> Vec<f64> {
    match v.get("animation").filter(|a| a.is_object()) {
        Some(a) => {
            let mut out = Vec::new();
            for c in 0.. {
                match a.get(format!("c{c}")).and_then(Value::as_array) {
                    Some(keys) => out.push(evaluate_channel(keys, &a["options"], time).unwrap_or_default()),
                    None => break,
                }
            }
            if out.is_empty() { numbers(v) } else { out }
        }
        None => numbers(v),
    }
}

/// One channel of a keyframe animation at `time`. Keyframes have a frame,
/// a value, and Bézier handles (`front` leaving, `back` arriving) given as
/// offsets in frames and value.
fn evaluate_channel(keys: &[Value], options: &Value, time: f64) -> Option<f64> {
    struct Key {
        frame: f64,
        value: f64,
        front: (f64, f64),
        back: (f64, f64),
    }
    let handle = |k: &Value, side: &str, default_x: f64| -> (f64, f64) {
        let h = &k[side];
        if h["enabled"].as_bool() == Some(false) || h.is_null() {
            return (default_x, 0.0);
        }
        (h["x"].as_f64().unwrap_or(default_x), h["y"].as_f64().unwrap_or(0.0))
    };
    let mut keys: Vec<Key> = keys
        .iter()
        .filter_map(|k| {
            Some(Key { frame: k["frame"].as_f64()?, value: number(&k["value"])?, front: handle(k, "front", 1.0), back: handle(k, "back", -1.0) })
        })
        .collect();
    keys.sort_by(|a, b| a.frame.total_cmp(&b.frame));
    let (first, last) = (keys.first()?, keys.last()?);
    let fps = options["fps"].as_f64().filter(|f| *f > 0.0).unwrap_or(30.0);
    let length = options["length"].as_f64().filter(|l| *l > 0.0).unwrap_or(last.frame.max(1.0));
    let mut frame = time * fps;
    match options["mode"].as_str().unwrap_or("loop") {
        "mirror" => {
            let t = frame.rem_euclid(2.0 * length);
            frame = if t > length { 2.0 * length - t } else { t };
        }
        "single" => frame = frame.min(length),
        _ => frame = frame.rem_euclid(length),
    }
    if frame <= first.frame {
        return Some(first.value);
    }
    if frame >= last.frame {
        return Some(last.value);
    }
    let i = keys.windows(2).position(|w| frame >= w[0].frame && frame <= w[1].frame)?;
    let (a, b) = (&keys[i], &keys[i + 1]);
    // Cubic Bézier from a to b through the handles, solved for x = frame.
    let p = [
        (a.frame, a.value),
        (a.frame + a.front.0, a.value + a.front.1),
        (b.frame + b.back.0, b.value + b.back.1),
        (b.frame, b.value),
    ];
    let at = |t: f64, i: usize| {
        let c = |q: (f64, f64)| if i == 0 { q.0 } else { q.1 };
        let u = 1.0 - t;
        u * u * u * c(p[0]) + 3.0 * u * u * t * c(p[1]) + 3.0 * u * t * t * c(p[2]) + t * t * t * c(p[3])
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if at(mid, 0) < frame { lo = mid } else { hi = mid }
    }
    Some(at((lo + hi) / 2.0, 1))
}

/// A vector of `N`, missing components from `default`. A single number
/// fills every component.
pub fn vector<const N: usize>(v: Option<&Value>, default: [f32; N]) -> [f32; N] {
    let Some(v) = v else { return default };
    let n = numbers(v);
    match n.len() {
        0 => default,
        1 if N > 1 => [n[0] as f32; N],
        _ => std::array::from_fn(|i| n.get(i).map_or(default[i], |&x| x as f32)),
    }
}

pub fn boolean(v: Option<&Value>, default: bool) -> bool {
    match v.map(plain) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => matches!(s.as_str(), "true" | "1"),
        _ => default,
    }
}

fn float(v: Option<&Value>, default: f32) -> f32 {
    v.and_then(number).map_or(default, |f| f as f32)
}

fn text(v: Option<&Value>) -> Option<String> {
    v.map(plain).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub general: General,
    pub camera: Camera,
    pub objects: Vec<Object>,
    pub json: Value,
}

#[derive(Debug, Clone)]
pub struct General {
    pub clear_color: [f32; 3],
    pub clear_enabled: bool,
    /// The canvas, for 2D scenes: `orthogonalprojection`.
    pub ortho: Option<[f32; 2]>,
    /// `orthogonalprojection: {"auto": true}`: the canvas follows the screen.
    pub ortho_auto: bool,
    pub fov: f32,
    /// `perspectiveoverridefov`: a 2D scene seen through a perspective
    /// camera, with this vertical field of view in degrees.
    pub perspective_fov: Option<f32>,
    pub near: f32,
    pub far: f32,
    pub zoom: f32,
    pub bloom: bool,
    pub hdr: bool,
    pub ambient_color: [f32; 3],
    pub skylight_color: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub center: [f32; 3],
    pub eye: [f32; 3],
    pub up: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A layer drawn from a model (`models/*.json`): images, solid colours,
    /// and the utility layers that work on what's behind them.
    Image { model: String },
    Particle { file: String },
    Text,
    Sound,
    Light,
    /// A 3D model (`.mdl`).
    Model { file: String },
    /// Only groups others (`parent`).
    Group,
}

#[derive(Debug, Clone)]
pub struct Object {
    pub id: i64,
    pub name: String,
    pub parent: Option<i64>,
    pub kind: Kind,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    /// Radians.
    pub angles: [f32; 3],
    pub size: Option<[f32; 2]>,
    pub alignment: String,
    pub visible: bool,
    pub alpha: f32,
    pub color: [f32; 3],
    pub brightness: f32,
    /// How the layer blends with what's behind it (0 = normal).
    pub color_blend_mode: i64,
    pub copy_background: bool,
    pub effects: Vec<EffectUse>,
    pub json: Value,
}

/// An effect on an object, with the object's own settings for it.
#[derive(Debug, Clone)]
pub struct EffectUse {
    pub file: String,
    pub id: Option<i64>,
    pub name: String,
    pub visible: bool,
    /// One per pass of the effect, in order.
    pub passes: Vec<PassOverride>,
}

/// An object's settings for one pass of a material or effect.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PassOverride {
    /// By slot; None keeps the material's.
    pub textures: Vec<Option<String>>,
    pub combos: BTreeMap<String, i64>,
    /// Keyed by the uniform's `material` name, as written.
    pub constants: BTreeMap<String, Value>,
    /// User properties feeding settings: property name → `material` name.
    pub user_constants: BTreeMap<String, String>,
}

impl PassOverride {
    fn parse(v: &Value) -> PassOverride {
        PassOverride {
            textures: v["textures"]
                .as_array()
                .map(|a| a.iter().map(|t| t.as_str().filter(|s| !s.is_empty()).map(str::to_owned)).collect())
                .unwrap_or_default(),
            combos: combos(&v["combos"]),
            constants: v["constantshadervalues"].as_object().map(|o| o.clone().into_iter().collect()).unwrap_or_default(),
            user_constants: v["usershadervalues"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect(),
        }
    }
}

fn combos(v: &Value) -> BTreeMap<String, i64> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| number(v).map(|n| (k.to_ascii_uppercase(), n as i64)))
        .collect()
}

impl Scene {
    pub fn parse(json: Value) -> Result<Scene> {
        if !json.is_object() {
            return format_error("a scene must be a JSON object");
        }
        let g = &json["general"];
        let ortho_json = &g["orthogonalprojection"];
        let ortho = match (number(&ortho_json["width"]), number(&ortho_json["height"])) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some([w as f32, h as f32]),
            _ => None,
        };
        let general = General {
            clear_color: vector(g.get("clearcolor"), [0.0; 3]),
            clear_enabled: boolean(g.get("clearenabled"), true),
            ortho,
            ortho_auto: boolean(ortho_json.get("auto"), false),
            fov: float(g.get("fov"), 50.0),
            perspective_fov: g.get("perspectiveoverridefov").and_then(number).map(|v| v as f32).filter(|v| *v > 1.0 && *v < 179.0),
            near: float(g.get("nearz"), 0.01),
            far: float(g.get("farz"), 10000.0),
            zoom: float(g.get("zoom"), 1.0),
            bloom: boolean(g.get("bloom"), false),
            hdr: boolean(g.get("hdr"), false),
            ambient_color: vector(g.get("ambientcolor"), [0.3; 3]),
            skylight_color: vector(g.get("skylightcolor"), [0.3; 3]),
        };
        let c = &json["camera"];
        let camera = Camera {
            center: vector(c.get("center"), [0.0, 0.0, -1.0]),
            eye: vector(c.get("eye"), [0.0, 0.0, 0.0]),
            up: vector(c.get("up"), [0.0, 1.0, 0.0]),
        };
        let objects = json["objects"].as_array().into_iter().flatten().map(Object::parse).collect();
        Ok(Scene { general, camera, objects, json })
    }

    pub fn load(assets: &Assets, file: &str) -> Result<Scene> {
        let file = if file.is_empty() { "scene.json" } else { file };
        match assets.read_json(file)? {
            Some(json) => Scene::parse(json),
            None => format_error(format!("{file} not found")),
        }
    }

    /// The scene with its user-property bindings set from `properties`
    /// ([`user_properties`], [`bind_user_properties`]).
    pub fn with_user_properties(self, properties: &BTreeMap<String, Value>) -> Result<Scene> {
        if properties.is_empty() {
            return Ok(self);
        }
        let mut json = self.json;
        bind_user_properties(&mut json, properties);
        Scene::parse(json)
    }

    pub fn object(&self, id: i64) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }
}

impl Object {
    pub fn parse(o: &Value) -> Object {
        let kind = if let Some(model) = text(o.get("image")) {
            Kind::Image { model }
        } else if let Some(file) = text(o.get("particle")) {
            Kind::Particle { file }
        } else if o.get("text").is_some_and(|v| !v.is_null()) {
            Kind::Text
        } else if o.get("sound").is_some_and(|v| !v.is_null()) {
            Kind::Sound
        } else if o.get("light").is_some_and(|v| !v.is_null()) {
            Kind::Light
        } else if let Some(file) = text(o.get("model")) {
            Kind::Model { file }
        } else {
            Kind::Group
        };
        let effects = o["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                Some(EffectUse {
                    file: text(e.get("file"))?,
                    id: e["id"].as_i64(),
                    name: text(e.get("name")).unwrap_or_default(),
                    visible: boolean(e.get("visible"), true),
                    passes: e["passes"].as_array().into_iter().flatten().map(PassOverride::parse).collect(),
                })
            })
            .collect();
        let size = o.get("size").map(numbers).filter(|n| n.len() >= 2).map(|n| [n[0] as f32, n[1] as f32]);
        Object {
            id: o["id"].as_i64().unwrap_or(-1),
            name: text(o.get("name")).unwrap_or_default(),
            parent: o["parent"].as_i64(),
            kind,
            origin: vector(o.get("origin"), [0.0; 3]),
            scale: vector(o.get("scale"), [1.0; 3]),
            angles: vector(o.get("angles"), [0.0; 3]),
            size,
            alignment: text(o.get("alignment")).unwrap_or_else(|| "center".into()),
            visible: boolean(o.get("visible"), true),
            alpha: float(o.get("alpha"), 1.0),
            color: vector(o.get("color"), [1.0; 3]),
            brightness: float(o.get("brightness"), 1.0),
            color_blend_mode: o.get("colorBlendMode").and_then(number).map_or(0, |n| n as i64),
            copy_background: boolean(o.get("copybackground"), true),
            effects,
            json: o.clone(),
        }
    }
}

/// `models/*.json` for image layers.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub material: Option<String>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub fullscreen: bool,
    /// Works on what's behind it (compose and fullscreen layers).
    pub passthrough: bool,
    pub solid_layer: bool,
    pub puppet: Option<String>,
    pub json: Value,
}

impl Model {
    pub fn parse(json: Value) -> Model {
        Model {
            material: text(json.get("material")),
            width: json.get("width").and_then(number).map(|f| f as f32),
            height: json.get("height").and_then(number).map(|f| f as f32),
            fullscreen: boolean(json.get("fullscreen"), false),
            passthrough: boolean(json.get("passthrough"), false),
            solid_layer: boolean(json.get("solidlayer"), false),
            puppet: text(json.get("puppet")),
            json,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blending {
    /// Replaces what's there.
    Normal,
    Translucent,
    Additive,
    /// Colours already multiplied by alpha.
    Premultiplied,
}

impl Blending {
    pub fn parse(s: Option<&str>) -> Blending {
        match s.unwrap_or("normal").to_ascii_lowercase().as_str() {
            "translucent" => Blending::Translucent,
            "additive" => Blending::Additive,
            "translucentpremultiplied" | "premultiplied" => Blending::Premultiplied,
            _ => Blending::Normal,
        }
    }
}

/// One pass of a material: a shader, its textures and settings.
#[derive(Debug, Clone)]
pub struct MaterialPass {
    pub shader: String,
    pub blending: Blending,
    pub depth_test: bool,
    pub cull: bool,
    pub settings: PassOverride,
    pub json: Value,
}

#[derive(Debug, Clone)]
pub struct Material {
    pub passes: Vec<MaterialPass>,
}

impl Material {
    pub fn parse(json: &Value) -> Material {
        let passes = json["passes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some(MaterialPass {
                    shader: text(p.get("shader"))?,
                    blending: Blending::parse(p["blending"].as_str()),
                    depth_test: p["depthtest"].as_str() == Some("enabled"),
                    cull: p["cullmode"].as_str().is_some_and(|c| c != "nocull"),
                    settings: PassOverride::parse(p),
                    json: p.clone(),
                })
            })
            .collect();
        Material { passes }
    }
}

/// An effect (`effects/*/effect.json`): passes, each a material, and the
/// render targets they draw into.
#[derive(Debug, Clone)]
pub struct Effect {
    pub passes: Vec<EffectPass>,
    pub fbos: Vec<EffectTarget>,
    pub json: Value,
}

#[derive(Debug, Clone)]
pub struct EffectPass {
    pub material: Option<String>,
    /// e.g. `copy` with `source` and `target`, instead of a material.
    pub command: Option<String>,
    pub source: Option<String>,
    /// The render target this pass draws into; None for the next layer step.
    pub target: Option<String>,
    /// Render targets bound to texture slots, by slot.
    pub bind: Vec<(String, usize)>,
}

#[derive(Debug, Clone)]
pub struct EffectTarget {
    pub name: String,
    /// The target is the layer's size divided by this.
    pub scale: f32,
    /// Or, instead, the layer's size scaled so its longer side is this.
    pub fit: Option<f32>,
    pub format: String,
}

impl EffectTarget {
    /// Its size for a layer buffer of `w`×`h`.
    pub fn size(&self, w: u32, h: u32) -> (u32, u32) {
        let factor = match self.fit {
            Some(fit) => fit / w.max(h).max(1) as f32,
            None => 1.0 / self.scale,
        };
        (((w as f32 * factor).round() as u32).max(1), ((h as f32 * factor).round() as u32).max(1))
    }
}

impl Effect {
    pub fn parse(json: Value) -> Effect {
        let passes = json["passes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| EffectPass {
                material: text(p.get("material")),
                command: text(p.get("command")),
                source: text(p.get("source")),
                target: text(p.get("target")),
                bind: p["bind"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| Some((text(b.get("name"))?, b["index"].as_u64()? as usize)))
                    .collect(),
            })
            .collect();
        let fbos = json["fbos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| {
                Some(EffectTarget {
                    name: text(f.get("name"))?,
                    scale: float(f.get("scale"), 1.0).max(1.0),
                    fit: f.get("fit").and_then(number).filter(|f| *f > 0.0).map(|f| f as f32),
                    format: text(f.get("format")).unwrap_or_else(|| "rgba8888".into()),
                })
            })
            .collect();
        Effect { passes, fbos, json }
    }
}

/// A 3D scene's camera moves (`scripts/camera_*.json`): shots played one
/// after another, then again from the first. Each moves through its
/// keyframes, which are spread over the shot's duration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CameraPath {
    pub shots: Vec<Shot>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub duration: f32,
    /// (timestamp, camera, zoom), in time order.
    pub keys: Vec<(f32, Camera, f32)>,
}

impl CameraPath {
    pub fn parse(json: &Value) -> CameraPath {
        let shots = json["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let mut keys: Vec<(f32, Camera, f32)> = p["transforms"]
                    .as_array()?
                    .iter()
                    .map(|t| {
                        let camera = Camera {
                            center: vector(t.get("center"), [0.0, 0.0, -1.0]),
                            eye: vector(t.get("eye"), [0.0; 3]),
                            up: vector(t.get("up"), [0.0, 1.0, 0.0]),
                        };
                        (t["timestamp"].as_f64().unwrap_or(0.0) as f32, camera, t["zoom"].as_f64().unwrap_or(1.0) as f32)
                    })
                    .collect();
                keys.sort_by(|a, b| a.0.total_cmp(&b.0));
                let last = keys.last()?.0;
                let duration = p["duration"].as_f64().map_or(last, |d| d as f32);
                (duration > 0.0).then_some(Shot { duration, keys })
            })
            .collect();
        CameraPath { shots }
    }

    /// The camera and zoom `time` seconds in.
    pub fn at(&self, time: f32) -> Option<(Camera, f32)> {
        let total: f32 = self.shots.iter().map(|s| s.duration).sum();
        if total.is_nan() || total <= 0.0 {
            return None;
        }
        let mut t = time.rem_euclid(total);
        let shot = self.shots.iter().find(|s| {
            if t < s.duration {
                return true;
            }
            t -= s.duration;
            false
        })?;
        // Keyframe times stretched over the shot.
        let (first, last) = (shot.keys.first()?.0, shot.keys.last()?.0);
        let t = first + (last - first) * (t / shot.duration);
        let next = shot.keys.iter().position(|k| k.0 > t).unwrap_or(shot.keys.len() - 1);
        let (a, b) = (&shot.keys[next.saturating_sub(1)], &shot.keys[next]);
        let f = if b.0 > a.0 { ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 1.0 };
        let mix = |x: [f32; 3], y: [f32; 3]| std::array::from_fn(|i| x[i] + (y[i] - x[i]) * f);
        let camera = Camera { center: mix(a.1.center, b.1.center), eye: mix(a.1.eye, b.1.eye), up: mix(a.1.up, b.1.up) };
        Some((camera, a.2 + (b.2 - a.2) * f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn loose_values() {
        assert_eq!(vector(Some(&json!("1 2.5 -3")), [0.0; 3]), [1.0, 2.5, -3.0]);
        assert_eq!(vector(Some(&json!([4, 5])), [0.0, 0.0, 9.0]), [4.0, 5.0, 9.0]);
        assert_eq!(vector(Some(&json!(0.5)), [0.0; 3]), [0.5; 3]);
        assert_eq!(vector(Some(&json!({"user": "c", "value": "0 1 0"})), [0.0; 3]), [0.0, 1.0, 0.0]);
        assert_eq!(vector::<2>(None, [7.0, 8.0]), [7.0, 8.0]);
        assert!(!boolean(Some(&json!({"user": "show", "value": false})), true));
    }

    #[test]
    fn binds_user_properties() {
        let properties = BTreeMap::from([
            ("show".to_owned(), json!(false)),
            ("weather".to_owned(), json!("2")),
            ("glow".to_owned(), json!(0.75)),
            ("tint".to_owned(), json!("1 0 0")),
        ]);
        let mut v = json!({
            "a": {"user": "show", "value": true},
            "b": {"user": {"name": "weather", "condition": "2"}, "value": false},
            "c": {"user": {"name": "weather", "condition": 1}, "value": true},
            "d": [{"user": "glow", "value": 0.1, "script": "x"}],
            "e": {"user": "tint", "value": "1 1 1"},
            "f": {"user": "missing", "value": 3},
            "g": {"user": "show", "value": 1},
        });
        bind_user_properties(&mut v, &properties);
        assert_eq!(
            v,
            json!({
                "a": {"user": "show", "value": false},
                "b": {"user": {"name": "weather", "condition": "2"}, "value": true},
                "c": {"user": {"name": "weather", "condition": 1}, "value": false},
                "d": [{"user": "glow", "value": 0.75, "script": "x"}],
                "e": {"user": "tint", "value": "1 0 0"},
                "f": {"user": "missing", "value": 3},
                "g": {"user": "show", "value": 0.0},
            })
        );
        assert!(boolean(Some(&json!({"script": "...", "value": 1})), false));
    }

    #[test]
    fn keyframes() {
        let key = |frame: f64, value: f64| json!({"frame": frame, "value": value,
            "front": {"enabled": true, "x": 1, "y": 0}, "back": {"enabled": true, "x": -1, "y": 0}});
        let v = json!({"animation": {"c0": [key(0.0, 1.0), key(30.0, 0.0)],
                       "options": {"fps": 15, "length": 30, "mode": "mirror"}}, "value": 1});
        let at = |t: f64| numbers_at(&v, t)[0];
        assert!((at(0.0) - 1.0).abs() < 1e-6);
        assert!((at(2.0) - 0.0).abs() < 1e-6, "frame 30 at 15 fps");
        assert!((at(1.0) - 0.5).abs() < 0.05, "about halfway at frame 15");
        assert!((at(3.0) - at(1.0)).abs() < 1e-6, "mirror comes back");
        assert!(at(0.5) > at(1.0) && at(1.0) > at(1.5));
        assert_eq!(numbers_at(&json!("1 2"), 5.0), vec![1.0, 2.0]);
    }

    #[test]
    fn scene_objects_and_settings() {
        let scene = Scene::parse(json!({
            "general": {"clearcolor": "0.1 0.2 0.3", "orthogonalprojection": {"width": 3840, "height": 2160}},
            "objects": [
                {"id": 1, "name": "bg", "image": "models/bg.json", "origin": "1920 1080 0", "size": "3840 2160",
                 "visible": {"user": "showbg", "value": true}, "colorBlendMode": 0,
                 "effects": [{"file": "effects/shake/effect.json", "id": 9, "visible": false,
                              "passes": [{"combos": {"vertical": 1}, "constantshadervalues": {"speed": 2},
                                          "textures": [null, "masks/m"]}]}]},
                {"id": 2, "particle": "particles/snow.json", "parent": 1, "scale": "2 2 1"},
                {"id": 3, "text": {"value": "hi"}},
                {"id": 4, "name": "folder"}
            ]
        }))
        .unwrap();
        assert_eq!(scene.general.clear_color, [0.1, 0.2, 0.3]);
        assert_eq!(scene.general.ortho, Some([3840.0, 2160.0]));
        assert_eq!(scene.camera.center, [0.0, 0.0, -1.0]);
        let bg = &scene.objects[0];
        assert_eq!(bg.kind, Kind::Image { model: "models/bg.json".into() });
        assert_eq!((bg.origin, bg.size, bg.visible, bg.alpha), ([1920.0, 1080.0, 0.0], Some([3840.0, 2160.0]), true, 1.0));
        let shake = &bg.effects[0];
        assert!(!shake.visible);
        assert_eq!(shake.passes[0].combos, [("VERTICAL".to_owned(), 1)].into());
        assert_eq!(shake.passes[0].textures, vec![None, Some("masks/m".to_owned())]);
        assert_eq!(scene.objects[1].parent, Some(1));
        assert_eq!(scene.objects[1].scale, [2.0, 2.0, 1.0]);
        assert_eq!(scene.objects[2].kind, Kind::Text);
        assert_eq!(scene.objects[3].kind, Kind::Group);
    }

    #[test]
    fn camera_paths_play_their_shots_in_turn() {
        let key = |t: f64, x: f64| json!({"timestamp": t, "eye": format!("{x} 0 0"), "center": "0 0 -1", "up": "0 1 0"});
        let path = CameraPath::parse(&json!({"paths": [
            {"duration": 10, "transforms": [key(0.0, 0.0), key(10.0, 10.0)]},
            // Keyframes over 2 seconds, played over 4.
            {"duration": 4, "transforms": [key(0.0, 100.0), key(2.0, 200.0)]},
        ]}));
        let eye = |t: f32| path.at(t).unwrap().0.eye[0];
        assert_eq!((eye(0.0), eye(5.0)), (0.0, 5.0));
        assert_eq!((eye(10.0), eye(12.0)), (100.0, 150.0));
        // Then from the start again.
        assert_eq!(eye(19.0), 5.0);
        assert!(CameraPath::default().at(1.0).is_none());
    }

    #[test]
    fn materials_and_effects() {
        let m = Material::parse(&json!({"passes": [{"shader": "genericimage2", "blending": "translucent",
            "textures": ["bg"], "combos": {"VERSION": 1}, "constantshadervalues": {"Brightness": "1.5"},
            "usershadervalues": {"schemecolor": "color1"}}]}));
        assert_eq!(m.passes[0].settings.user_constants["schemecolor"], "color1");
        let props = user_properties(&json!({"general": {"properties": {"schemecolor": {"type": "color", "value": "0.1 0.2 0.3"}}}}));
        assert_eq!(props["schemecolor"], "0.1 0.2 0.3");
        let p = &m.passes[0];
        assert_eq!((p.shader.as_str(), p.blending), ("genericimage2", Blending::Translucent));
        assert_eq!(p.settings.combos["VERSION"], 1);
        assert_eq!(p.settings.textures, vec![Some("bg".to_owned())]);

        let e = Effect::parse(json!({
            "passes": [{"material": "materials/effects/blur_downsample4.json", "target": "_rt_q",
                        "bind": [{"name": "previous", "index": 0}]},
                       {"command": "copy", "source": "previous", "target": "_rt_copy"}],
            "fbos": [{"name": "_rt_q", "scale": 4, "format": "rgba8888"}]
        }));
        assert_eq!(e.passes[0].target.as_deref(), Some("_rt_q"));
        assert_eq!(e.passes[0].bind, vec![("previous".to_owned(), 0)]);
        assert_eq!(e.passes[1].command.as_deref(), Some("copy"));
        assert_eq!(e.fbos[0].scale, 4.0);
    }
}
