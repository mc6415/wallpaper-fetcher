//! SceneScript: the JavaScript Wallpaper Engine scenes attach to values.
//!
//! A scene binds a script to a value (`{"script": "...", "value": ...}`): a
//! layer's origin, scale, angles, visibility, alpha, colour or text, an
//! effect's visibility, or one of an effect's shader settings. The script is
//! an ES module; its `update(value)` runs every frame with the current value
//! and returns the new one. Scripts also reach other layers through
//! `thisScene`, and share `engine`, `shared`, `localStorage` and timers.
//!
//! The scripts run in QuickJS (rquickjs), one runtime per scene. The API
//! itself is JavaScript (`script_prelude.js`): Rust gives it the layers once,
//! calls a frame, and reads the layers back as JSON, which the renderer
//! applies. Simple, and cheap at the size of a scene's state.
//!
//! What isn't supported is reported, not faked: [`Scripts::uses`] lists
//! the API the scripts reach that doesn't work yet (creating layers, audio
//! buffers, animations...), found both in the source and when called, and
//! [`Scripts::problems`] errors from the scripts themselves. The support
//! check turns such scenes away.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{BuiltinLoader, BuiltinResolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Module, Object, Runtime, Value as JsValue};
use serde_json::{Value, json};
use wescene::scene::{self, Kind, Scene};

const PRELUDE: &str = include_str!("script_prelude.js");

/// The modules scripts import, from the prelude's objects.
const MODULES: &[(&str, &str)] = &[
    ("WEMath", "const m = globalThis.__WEMath; export const deg2rad = m.deg2rad, rad2deg = m.rad2deg, smoothStep = m.smoothStep, mix = m.mix;"),
    ("WEColor", "const m = globalThis.__WEColor; export const rgb2hsv = m.rgb2hsv, hsv2rgb = m.hsv2rgb, normalizeColor = m.normalizeColor, expandColor = m.expandColor;"),
    ("WEVector", "const m = globalThis.__WEVector; export const angleVector2 = m.angleVector2, vectorAngle2 = m.vectorAngle2;"),
];

/// Object values scripts may drive, by their key in the scene.
const LAYER_PROPERTIES: &[&str] = &["origin", "scale", "angles", "visible", "alpha", "color", "text"];

/// Calls into the scripts that take longer than this are stopped, and the
/// script counts as broken: a scene mustn't hang the renderer.
const BUDGET: Duration = Duration::from_millis(250);
/// Loading and `init` get longer.
const START_BUDGET: Duration = Duration::from_secs(2);

/// What scripts can reach that the renderer doesn't support yet, found in
/// their source: text → reason. Strict on purpose: a call in a click handler
/// counts even though it may never run.
const UNSUPPORTED_API: &[(&str, &str)] = &[
    ("registerAudioBuffers", "audio response"),
    ("getAnimation(", "SceneScript: animations"),
    ("createAnimationLayer", "SceneScript: animations"),
    ("getVideoTexture", "SceneScript: video textures"),
    ("setParent", "SceneScript: changing parents"),
    ("rotateObjectSpace", "SceneScript: object-space rotation"),
    ("lookAt", "SceneScript: lookAt"),
    ("CameraTransforms", "SceneScript: camera"),
    ("executeMaterialFunction", "SceneScript: material functions"),
    ("emitParticles", "SceneScript: particle control"),
    ("Bone", "SceneScript: puppet bones"),
    ("BlendShape", "SceneScript: blend shapes"),
    ("createModelData", "SceneScript: 3D models"),
    // The pointer reaches scripts (`input`) and layers get its events
    // (cursorDown, cursorClick...), but a click can't open applications.
    ("openUserShortcut", "SceneScript: pointer input"),
];

/// Event handlers we never call: media integration (what music is playing)
/// isn't there, so these never run, as when nothing plays.
const NEVER_CALLED: &[&str] =
    &["mediaThumbnailChanged", "mediaPlaybackChanged", "mediaPropertiesChanged", "mediaStatusChanged", "mediaTimelineChanged"];

/// Whether API found in `function` (the named function around it) can't
/// change what's drawn or heard: a handler that never runs, or sound
/// playback set as the scene starts, which the renderer follows.
fn harmless_in(function: Option<&str>, needle: &str) -> bool {
    match function {
        Some(f) if NEVER_CALLED.contains(&f) => true,
        // Checked as it runs: the camera's zoom is followed as the scene
        // starts.
        Some("init" | "applyUserProperties") => needle == "CameraTransforms",
        _ => false,
    }
}

/// The named functions in a script (`function name(...) {...}`), with the
/// byte range of each body; the innermost first where they nest. Strings,
/// template literals and comments are skipped when matching braces.
fn functions(source: &str) -> Vec<(String, std::ops::Range<usize>)> {
    let b = source.as_bytes();
    let mut out = Vec::new();
    for (at, _) in source.match_indices("function ") {
        if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_') {
            continue;
        }
        let rest = &source[at + 9..];
        let name: String = rest.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$').collect();
        if name.is_empty() {
            continue;
        }
        let Some(open) = source[at..].find('{').map(|o| at + o) else { continue };
        let (mut depth, mut i, mut end) = (0usize, open, None);
        while i < b.len() {
            match b[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                q @ (b'"' | b'\'' | b'`') => {
                    i += 1;
                    while i < b.len() && b[i] != q {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                }
                b'/' if b.get(i + 1) == Some(&b'/') => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                        i += 1;
                    }
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }
        if let Some(end) = end {
            out.push((name, open..end));
        }
    }
    // Innermost first: the shortest range that holds a place.
    out.sort_by_key(|(_, r)| r.len());
    out
}

/// A puppet's animation layers as scripts see them.
fn animation_layers(object: &Value) -> Vec<Value> {
    let list = object["animationlayers"].as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .map(|l| {
            json!({
                "name": l["name"].as_str().unwrap_or_default(),
                "blend": l["blend"].as_f64().unwrap_or(1.0),
                "rate": l["rate"].as_f64().unwrap_or(1.0),
                "visible": l["visible"].as_bool().unwrap_or(true),
            })
        })
        .collect()
}

/// The pointer, for scripts' `input` and layers' cursor events.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cursor {
    /// On the canvas, in its units, y up (`cursorWorldPosition`).
    pub world: [f32; 3],
    /// On the screen, in pixels from the top left (`cursorScreenPosition`).
    pub screen: [f32; 2],
    /// The left button (`cursorLeftDown`).
    pub down: bool,
    /// The layers under it (object indices), topmost first.
    pub over: Vec<usize>,
}

/// A layer as the scripts left it this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerState {
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    /// Degrees, as scripts use them.
    pub angles: [f32; 3],
    pub visible: bool,
    pub alpha: f32,
    pub color: [f32; 3],
    pub text: Option<String>,
    pub effects: Vec<EffectState>,
    /// Particle instance overrides scripts drive (`instanceoverride`), by
    /// key, as numbers: only those with scripts.
    pub overrides: BTreeMap<String, Vec<f32>>,
    /// A puppet's animation layers, in the scene's order.
    pub animation_layers: Vec<AnimationLayerState>,
    /// Where a sprite sheet is (seconds in), once a script controls it
    /// (`getTextureAnimation`).
    pub sheet_time: Option<f32>,
}

/// A puppet's animation layer as the scripts left it.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimationLayerState {
    pub blend: f32,
    pub rate: f32,
    pub visible: bool,
    pub playing: bool,
    /// How many times it's been stopped: each rewinds it.
    pub rewinds: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectState {
    pub visible: bool,
    /// By pass: the scene's shader settings for it, by key, as numbers.
    pub passes: Vec<BTreeMap<String, Vec<f32>>>,
}

/// What a layer starts as, for [`Scripts::new`]: its size once drawn,
/// and a sprite sheet's frame times (seconds; empty for other layers).
#[derive(Default)]
pub struct LayerInfo {
    pub size: [f32; 2],
    pub sheet: Vec<f32>,
}

#[derive(Default)]
struct Shared {
    problems: Vec<String>,
    uses: BTreeSet<String>,
    /// For layers scripts create: user properties, the next object id and
    /// index, and how many scripts they've brought.
    properties: BTreeMap<String, Value>,
    next_id: i64,
    objects: usize,
    modules: usize,
    /// Layers created since the renderer last asked ([`Scripts::changes`]),
    /// and the scripts on them, yet to load.
    created: Vec<Created>,
    pending: Vec<Found>,
    /// A 3D scene without camera paths: scripts may move its camera.
    free_camera: bool,
}

/// Whether scripts may move the scene's camera (`getCameraTransforms` /
/// `setCameraTransforms` at any time): a 3D scene without camera paths.
fn free_camera(scene: &Scene) -> bool {
    scene.general.ortho.is_none() && !scene.general.ortho_auto && scene.json["camera"]["paths"].as_array().is_none_or(|p| p.is_empty())
}

/// Where scripts left a sound layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundState {
    pub playback: Playback,
    /// How many times a script started it from the beginning.
    pub starts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Playing,
    Paused,
    Stopped,
}

impl Playback {
    pub fn name(self) -> &'static str {
        match self {
            Playback::Playing => "playing",
            Playback::Paused => "paused",
            Playback::Stopped => "stopped",
        }
    }
}

/// A layer a script created: the scene's `index`th object, from `json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Created {
    pub index: usize,
    pub json: Value,
    /// The workshop item the creating script's asset paths are relative
    /// to (its `__workshopId`), if any.
    pub workshop: Option<String>,
}

/// What scripts did to the scene's layers since the renderer last asked.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Changes {
    pub created: Vec<Created>,
    /// Objects whose layers are gone.
    pub destroyed: Vec<usize>,
    /// The drawing order (object indices), if scripts changed it.
    pub order: Option<Vec<usize>>,
}

/// A scene's scripts, loaded and started.
pub struct Scripts {
    // Dropped after the context.
    context: Context,
    _runtime: Runtime,
    deadline: Rc<Cell<Option<Instant>>>,
    shared: Rc<RefCell<Shared>>,
    /// How many scripts loaded.
    pub count: usize,
    /// Scene settings scripts set ([`SCRIPTABLE_GENERAL`]), as numbers.
    pub general: BTreeMap<String, Vec<f64>>,
    /// Sound layers that scripts started (true) or stopped (false) as the
    /// scene started, by object id.
    pub sounds: BTreeMap<i64, bool>,
}

/// Scene settings (`general`) a script may drive: those the renderer reads
/// every frame. Scripts on others are reported as unsupported.
pub const SCRIPTABLE_GENERAL: &[&str] = &[
    "bloomstrength",
    "bloomthreshold",
    "bloomtint",
    "bloomhdrstrength",
    "bloomhdrthreshold",
    "bloomhdrscatter",
    "bloomhdrfeather",
    "zoom",
];

/// Where a script is attached.
enum Target {
    Layer { layer: usize, property: String },
    Effect { layer: usize, effect: usize },
    Constant { layer: usize, effect: usize, pass: usize, key: String },
    /// A scene setting, starting from its value in the scene.
    General { key: String, value: Value },
    /// A particle layer's instance override, starting from its value.
    Override { layer: usize, key: String, value: Value },
}

impl Target {
    fn to_json(&self) -> Value {
        match self {
            Target::Layer { layer, property } => json!({"kind": "layer", "layer": layer, "property": property}),
            Target::Effect { layer, effect } => json!({"kind": "effect", "layer": layer, "effect": effect}),
            Target::Constant { layer, effect, pass, key } => {
                json!({"kind": "constant", "layer": layer, "effect": effect, "pass": pass, "property": key})
            }
            Target::General { key, value } => json!({"kind": "general", "property": key, "value": value}),
            Target::Override { layer, key, value } => json!({"kind": "override", "layer": layer, "property": key, "value": value}),
        }
    }
}

/// A script found in the scene.
struct Found {
    label: String,
    source: String,
    target: Target,
    /// `scriptproperties`, with user properties resolved.
    properties: serde_json::Map<String, Value>,
}

/// Whether the scene has any scripts.
pub fn has_scripts(scene: &Scene) -> bool {
    fn any(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.get("script").is_some_and(Value::is_string) || o.values().any(any),
            Value::Array(a) => a.iter().any(any),
            _ => false,
        }
    }
    scene.objects.iter().any(|o| any(&o.json)) || any(&scene.json["general"])
}

impl Scripts {
    /// Loads the scene's scripts and runs their `init` and
    /// `applyUserProperties`. `layers` is by object, as in `scene.objects`.
    pub fn new(scene: &Scene, properties: &BTreeMap<String, Value>, layers: &[LayerInfo], canvas: [f32; 2]) -> Scripts {
        let runtime = Runtime::new().expect("QuickJS runtime");
        runtime.set_memory_limit(256 << 20);
        runtime.set_max_stack_size(1 << 20);
        let mut resolver = BuiltinResolver::default();
        let mut loader = BuiltinLoader::default();
        for (name, source) in MODULES {
            resolver.add_module(*name);
            loader.add_module(*name, *source);
        }
        runtime.set_loader(resolver, loader);
        let deadline: Rc<Cell<Option<Instant>>> = Rc::default();
        let watch = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || watch.get().is_some_and(|d| Instant::now() > d))));
        let context = Context::full(&runtime).expect("QuickJS context");
        let mut scripts = Scripts { context, _runtime: runtime, deadline, shared: Rc::default(), count: 0, general: BTreeMap::new(), sounds: BTreeMap::new() };

        {
            let mut shared = scripts.shared.borrow_mut();
            shared.properties = properties.clone();
            shared.next_id = scene.objects.iter().map(|o| o.id).max().unwrap_or(0) + 1;
            shared.objects = scene.objects.len();
            shared.free_camera = free_camera(scene);
        }
        let found = find(scene, properties, &mut scripts.shared.borrow_mut());
        for f in &found {
            let mut shared = scripts.shared.borrow_mut();
            let free = shared.free_camera;
            check_api(f, &mut shared.uses, free);
        }
        scripts.deadline.set(Some(Instant::now() + START_BUDGET));
        let setup = setup_json(scene, properties, layers, canvas);
        let shared = scripts.shared.clone();
        scripts.context.with(|ctx| {
            if let Err(e) = install(&ctx, &shared, &setup) {
                shared.borrow_mut().problems.push(format!("SceneScript setup: {e}"));
                return;
            }
            let globals = ctx.globals();
            for (n, f) in found.iter().enumerate() {
                match load(&ctx, &globals, &format!("script{n}"), f) {
                    Ok(()) => scripts.count += 1,
                    Err(e) => shared.borrow_mut().problems.push(format!("SceneScript in {}: {e}", f.label)),
                }
            }
            if let Err(e) = call::<_, ()>(&ctx, "__start", ()) {
                shared.borrow_mut().problems.push(format!("SceneScript start: {e}"));
            }
        });
        scripts.sounds = scripts.sound_states().into_iter().map(|(id, s)| (id, s.playback == Playback::Playing)).collect();
        scripts.deadline.set(None);
        scripts
    }

    /// Runs a frame: timers, then every script's `update`. Returns the
    /// layers, by object.
    pub fn frame(&mut self, runtime: f32, frametime: f32, daytime: f32, cursor: &Cursor, audio: &crate::audio::Spectrum) -> Option<Vec<LayerState>> {
        self.deadline.set(Some(Instant::now() + BUDGET));
        let shared = self.shared.clone();
        let cursor = serde_json::json!({
            "world": cursor.world, "screen": cursor.screen, "down": cursor.down, "over": cursor.over,
            "audio": [audio.bands[0].to_vec(), audio.bands[1].to_vec()],
        })
        .to_string();
        let state = self.context.with(|ctx| -> Result<(String, String), String> {
            call::<_, ()>(&ctx, "__frame", (runtime as f64, frametime as f64, daytime as f64, cursor))?;
            let text = |v: JsValue| v.as_string().and_then(|s| s.to_string().ok()).ok_or_else(|| "no state".to_owned());
            Ok((text(call(&ctx, "__state", ())?)?, text(call(&ctx, "__generalState", ())?)?))
        });
        self.deadline.set(None);
        match state {
            Ok((json, general)) => {
                if let Ok(Value::Object(general)) = serde_json::from_str::<Value>(&general) {
                    self.general = general.iter().map(|(k, v)| (k.clone(), scene::numbers(v))).filter(|(_, n)| !n.is_empty()).collect();
                }
                parse_state(&json)
            }
            Err(e) => {
                let mut shared = shared.borrow_mut();
                let p = format!("SceneScript frame: {e}");
                if !shared.problems.contains(&p) {
                    shared.problems.push(p);
                }
                None
            }
        }
    }

    /// Sound layers that scripts played, paused or stopped, by object id.
    pub fn sound_states(&self) -> BTreeMap<i64, SoundState> {
        let json: Option<String> = self.context.with(|ctx| call(&ctx, "__soundState", ()).ok());
        let v: Value = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        v.as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, s)| {
                let playback = match s["state"].as_str()? {
                    "playing" => Playback::Playing,
                    "paused" => Playback::Paused,
                    _ => Playback::Stopped,
                };
                Some((id.parse().ok()?, SoundState { playback, starts: s["starts"].as_u64().unwrap_or(0) as u32 }))
            })
            .collect()
    }

    /// Layers the scripts created, destroyed or reordered since the last
    /// call.
    pub fn changes(&mut self) -> Changes {
        let created = std::mem::take(&mut self.shared.borrow_mut().created);
        let json: Option<String> = self.context.with(|ctx| call(&ctx, "__changes", ()).ok());
        let v: Value = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let indices = |v: &Value| -> Vec<usize> { v.as_array().into_iter().flatten().filter_map(Value::as_u64).map(|i| i as usize).collect() };
        Changes { created, destroyed: indices(&v["destroyed"]), order: v["order"].is_array().then(|| indices(&v["order"])) }
    }

    /// Errors from the scripts so far, once each.
    pub fn problems(&self) -> Vec<String> {
        self.shared.borrow().problems.clone()
    }

    /// Unsupported API the scripts reach (see [`UNSUPPORTED_API`]).
    pub fn uses(&self) -> BTreeSet<String> {
        self.shared.borrow().uses.clone()
    }
}

/// The scripts in the scene, and what they're attached to. Scripts on values
/// the renderer doesn't apply yet go into `shared.uses`.
fn find(scene: &Scene, properties: &BTreeMap<String, Value>, shared: &mut Shared) -> Vec<Found> {
    let mut out = Vec::new();
    for (index, object) in scene.objects.iter().enumerate() {
        find_in(index, object, properties, shared, &mut out);
    }
    for (key, v) in scene.json["general"].as_object().into_iter().flatten() {
        if SCRIPTABLE_GENERAL.contains(&key.as_str()) && v.get("script").is_some_and(Value::is_string) {
            let value = v.get("value").cloned().unwrap_or(Value::Null);
            found(&mut out, format!("general/{key}"), v, Target::General { key: key.clone(), value }, properties);
            continue;
        }
        for path in script_paths(v, &format!("general/{key}")) {
            shared.uses.insert(format!("SceneScript on {path}"));
        }
    }
    out
}

/// Records the unsupported API a script's source reaches (see
/// [`UNSUPPORTED_API`]).
fn check_api(f: &Found, uses: &mut BTreeSet<String>, free_camera: bool) {
    let functions = functions(&f.source);
    for (needle, reason) in UNSUPPORTED_API {
        // Followed (as it runs, `setCameraTransforms`).
        if free_camera && *needle == "CameraTransforms" {
            continue;
        }
        let counts = f.source.match_indices(needle).any(|(at, _)| {
            let within = functions.iter().find(|(_, range)| range.contains(&at)).map(|(name, _)| name.as_str());
            !harmless_in(within, needle)
        });
        if counts {
            uses.insert((*reason).to_owned());
        }
    }
}

/// A layer a script creates from `config`: recorded for the renderer, its
/// scripts found (to load next, `__loadCreated`), and described for the
/// prelude. None if `config` isn't a layer's settings.
fn create(shared: &mut Shared, config: &str, workshop: &str) -> Option<String> {
    let mut json: Value = serde_json::from_str(config).ok().filter(Value::is_object)?;
    scene::bind_user_properties(&mut json, &shared.properties);
    json["id"] = json!(shared.next_id);
    shared.next_id += 1;
    let object = scene::Object::parse(&json);
    let index = shared.objects;
    shared.objects += 1;
    let properties = shared.properties.clone();
    let mut found = Vec::new();
    find_in(index, &object, &properties, shared, &mut found);
    for f in &found {
        check_api(f, &mut shared.uses, shared.free_camera);
    }
    shared.pending.extend(found);
    let mut desc = describe_layer(&object, &properties, object.size.unwrap_or([0.0, 0.0]));
    desc["config"] = json!(json.to_string());
    shared.created.push(Created { index, json, workshop: (!workshop.is_empty()).then(|| workshop.to_owned()) });
    Some(desc.to_string())
}

/// One script, if `v` has one, with its properties resolved.
fn found(out: &mut Vec<Found>, label: String, v: &Value, target: Target, properties: &BTreeMap<String, Value>) {
    let Some(source) = v.get("script").and_then(Value::as_str) else { return };
    let mut resolved = serde_json::Map::new();
    for (k, p) in v["scriptproperties"].as_object().into_iter().flatten() {
        let bound = p.get("user").and_then(Value::as_str).and_then(|u| properties.get(u));
        resolved.insert(k.clone(), bound.cloned().unwrap_or_else(|| scene::plain(p).clone()));
    }
    out.push(Found { label, source: source.to_owned(), target, properties: resolved });
}

/// The scripts on one object (the scene's `index`th).
fn find_in(index: usize, object: &scene::Object, properties: &BTreeMap<String, Value>, shared: &mut Shared, out: &mut Vec<Found>) {
    let found = |out: &mut Vec<Found>, label: String, v: &Value, target: Target| found(out, label, v, target, properties);
    let json = &object.json;
    for (key, v) in json.as_object().into_iter().flatten() {
        if key == "effects" {
            continue;
        }
        if key == "instanceoverride" && matches!(object.kind, Kind::Particle { .. }) {
            for (k, o) in v.as_object().into_iter().flatten() {
                if SCRIPTABLE_OVERRIDES.contains(&k.as_str()) {
                    let value = o.get("value").cloned().unwrap_or(Value::Null);
                    found(out, format!("{}/instanceoverride/{k}", object.name), o, Target::Override { layer: index, key: k.clone(), value });
                } else {
                    for path in script_paths(o, &format!("instanceoverride/{k}")) {
                        shared.uses.insert(format!("SceneScript on {path}"));
                    }
                }
            }
            continue;
        }
        if matches!(object.kind, Kind::Light) && SCRIPTABLE_LIGHT.contains(&key.as_str()) {
            // Exported like particle overrides: a number the renderer reads.
            let value = v.get("value").cloned().unwrap_or(Value::Null);
            found(out, format!("{}/{key}", object.name), v, Target::Override { layer: index, key: key.clone(), value });
        } else if LAYER_PROPERTIES.contains(&key.as_str()) {
            found(out, format!("{}/{key}", object.name), v, Target::Layer { layer: index, property: key.clone() });
        } else {
            for path in script_paths(v, key) {
                shared.uses.insert(format!("SceneScript on {path}"));
            }
        }
    }
    // As the scene parser counts them: effects with a file.
    let effects = json["effects"].as_array().into_iter().flatten().filter(|e| e.get("file").map(scene::plain).and_then(Value::as_str).is_some_and(|f| !f.is_empty()));
    for (e, effect) in effects.enumerate() {
        let name = format!("{}/{}", object.name, effect["name"].as_str().unwrap_or("effect"));
        if let Some(v) = effect.get("visible") {
            found(out, format!("{name}/visible"), v, Target::Effect { layer: index, effect: e });
        }
        for (p, pass) in effect["passes"].as_array().into_iter().flatten().enumerate() {
            for (key, v) in pass["constantshadervalues"].as_object().into_iter().flatten() {
                let target = Target::Constant { layer: index, effect: e, pass: p, key: key.clone() };
                found(out, format!("{name}/{key}"), v, target);
            }
        }
    }
}

/// A light's settings scripts may drive, besides its origin, colour and
/// visibility: they reach the renderer as overrides (`LayerState::overrides`).
pub const SCRIPTABLE_LIGHT: &[&str] = &["intensity", "radius"];

/// Particle instance overrides scripts may drive (`particles::Overrides`).
pub const SCRIPTABLE_OVERRIDES: &[&str] = &["count", "rate", "size", "speed", "alpha", "lifetime", "colorn", "color"];

/// Paths to scripts within `v`.
fn script_paths(v: &Value, path: &str) -> Vec<String> {
    match v {
        Value::Object(o) if o.get("script").is_some_and(Value::is_string) => vec![path.to_owned()],
        Value::Object(o) => o.iter().flat_map(|(k, c)| script_paths(c, &format!("{path}/{k}"))).collect(),
        Value::Array(a) => a.iter().flat_map(|c| script_paths(c, path)).collect(),
        _ => Vec::new(),
    }
}

/// What the prelude's `__setup` gets.
fn setup_json(scene: &Scene, properties: &BTreeMap<String, Value>, layers: &[LayerInfo], canvas: [f32; 2]) -> String {
    let mut list = Vec::new();
    let mut configs = Vec::new();
    for (index, o) in scene.objects.iter().enumerate() {
        let size = layers.get(index).map(|l| l.size).or(o.size).unwrap_or([0.0, 0.0]);
        let mut desc = describe_layer(o, properties, size);
        if let Some(l) = layers.get(index).filter(|l| !l.sheet.is_empty()) {
            desc["sheet"] = json!(l.sheet);
        }
        list.push(desc);
        configs.push(o.json.to_string());
    }
    let user: serde_json::Map<String, Value> = properties.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    json!({
        "layers": list,
        "configs": configs,
        "userProperties": user,
        "canvas": canvas,
        "zoom": scene.general.zoom,
        // Free: a 3D scene without camera paths, whose camera scripts may
        // move (as `SceneRenderer` decides 3D and paths).
        "camera": {
            "eye": scene.camera.eye, "center": scene.camera.center, "up": scene.camera.up,
            "free": free_camera(scene),
        },
        // The renderer draws at whatever size it's given; scripts that lay
        // things out by screen get the canvas.
        "screen": canvas,
    })
    .to_string()
}

/// A layer as the prelude's `Layer` takes it.
fn describe_layer(o: &scene::Object, properties: &BTreeMap<String, Value>, size: [f32; 2]) -> Value {
    let deg = |a: [f32; 3]| a.map(f32::to_degrees);
    let kind = match o.kind {
        Kind::Image { .. } => "image",
        Kind::Particle { .. } => "particle",
        Kind::Text => "text",
        Kind::Sound => "sound",
        Kind::Light => "light",
        Kind::Model { .. } => "model",
        Kind::Group => "group",
    };
    let effects: Vec<Value> = o
        .effects
        .iter()
        .map(|e| {
            let passes: Vec<Value> = e
                .passes
                .iter()
                .map(|p| {
                    let mut constants = serde_json::Map::new();
                    for (k, v) in &p.constants {
                        let mut n = scene::numbers(v);
                        if let Some(bound) = p.user_constants.iter().find(|(_, key)| *key == k).and_then(|(prop, _)| properties.get(prop)) {
                            n = scene::numbers(bound);
                        }
                        constants.insert(k.clone(), json!(n));
                    }
                    Value::Object(constants)
                })
                .collect();
            json!({"name": e.name, "visible": e.visible, "passes": passes})
        })
        .collect();
    let parallax = scene::vector(o.json.get("parallaxDepth"), [1.0f32, 1.0]);
    json!({
        "id": o.id,
        "name": o.name,
        "kind": kind,
        "parent": o.parent,
        "origin": o.origin,
        "scale": o.scale,
        "angles": deg(o.angles),
        "visible": o.visible,
        "alpha": o.alpha,
        "color": o.color,
        "parallax": parallax,
        "size": size,
        "text": o.json.get("text").map(scene::plain).and_then(Value::as_str),
        "effects": effects,
        "animationLayers": animation_layers(&o.json),
        "startsSilent": o.json["startsilent"].as_bool() == Some(true),
    })
}

/// Native helpers, then the prelude, then the scene's layers.
fn install<'js>(ctx: &Ctx<'js>, shared: &Rc<RefCell<Shared>>, setup: &str) -> Result<(), String> {
    let globals = ctx.globals();
    let log = Function::new(ctx.clone(), |text: String| {
        if std::env::var_os("WERENDER_SCRIPT_LOG").is_some() {
            eprintln!("[SceneScript] {text}");
        }
    })
    .map_err(|e| e.to_string())?;
    globals.set("__log", log).map_err(|e| e.to_string())?;
    let s = shared.clone();
    let problem = Function::new(ctx.clone(), move |text: String| {
        let mut s = s.borrow_mut();
        if !s.problems.contains(&text) {
            s.problems.push(text);
        }
    })
    .map_err(|e| e.to_string())?;
    globals.set("__problem", problem).map_err(|e| e.to_string())?;
    let s = shared.clone();
    let uses = Function::new(ctx.clone(), move |what: String| {
        s.borrow_mut().uses.insert(what);
    })
    .map_err(|e| e.to_string())?;
    globals.set("__uses", uses).map_err(|e| e.to_string())?;
    let s = shared.clone();
    let describe_new = Function::new(ctx.clone(), move |config: String, workshop: String| create(&mut s.borrow_mut(), &config, &workshop).unwrap_or_default())
        .map_err(|e| e.to_string())?;
    globals.set("__describe", describe_new).map_err(|e| e.to_string())?;
    let s = shared.clone();
    let load_created = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let pending = std::mem::take(&mut s.borrow_mut().pending);
        let globals = ctx.globals();
        for f in &pending {
            let n = {
                let mut s = s.borrow_mut();
                s.modules += 1;
                s.modules
            };
            if let Err(e) = load(&ctx, &globals, &format!("created{n}"), f) {
                s.borrow_mut().problems.push(format!("SceneScript in {}: {e}", f.label));
            }
        }
    })
    .map_err(|e| e.to_string())?;
    globals.set("__loadCreated", load_created).map_err(|e| e.to_string())?;
    ctx.eval::<(), _>(PRELUDE).catch(ctx).map_err(|e| describe(&e))?;
    call::<_, ()>(ctx, "__setup", (setup.to_owned(),))
}

/// Loads one script as a module and registers it.
fn load<'js>(ctx: &Ctx<'js>, globals: &Object<'js>, name: &str, f: &Found) -> Result<(), String> {
    let target = f.target.to_json().to_string();
    // The script's layer and properties, for its top-level code.
    call::<_, ()>(ctx, "__prepare", (target.clone(), Value::Object(f.properties.clone()).to_string()))?;
    let declared = Module::declare(ctx.clone(), name.to_owned(), f.source.as_bytes()).catch(ctx).map_err(|e| describe(&e))?;
    let (module, promise) = declared.eval().catch(ctx).map_err(|e| describe(&e))?;
    promise.finish::<()>().catch(ctx).map_err(|e| describe(&e))?;
    let namespace = module.namespace().catch(ctx).map_err(|e| describe(&e))?;
    let add: Function = globals.get("__addScript").map_err(|e| e.to_string())?;
    add.call::<_, ()>((namespace, target, f.label.clone())).catch(ctx).map_err(|e| describe(&e))
}

fn call<'js, A, R>(ctx: &Ctx<'js>, name: &str, args: A) -> Result<R, String>
where
    A: rquickjs::function::IntoArgs<'js>,
    R: rquickjs::FromJs<'js>,
{
    let f: Function = ctx.globals().get(name).map_err(|e| format!("{name}: {e}"))?;
    f.call(args).catch(ctx).map_err(|e| describe(&e))
}

fn describe(e: &CaughtError) -> String {
    match e {
        CaughtError::Exception(x) => {
            let message = x.message().unwrap_or_default();
            match x.stack() {
                Some(stack) if !stack.trim().is_empty() => format!("{message}\n{}", stack.trim_end()),
                _ => message,
            }
        }
        CaughtError::Value(v) => format!("{v:?}"),
        CaughtError::Error(e) => e.to_string(),
    }
}

fn parse_state(json: &str) -> Option<Vec<LayerState>> {
    let v: Value = serde_json::from_str(json).ok()?;
    let f3 = |v: &Value, default: [f32; 3]| -> [f32; 3] {
        match v.as_array() {
            Some(a) => std::array::from_fn(|i| a.get(i).and_then(Value::as_f64).map_or(default[i], |x| x as f32)),
            None => default,
        }
    };
    let layers = v.as_array()?;
    Some(
        layers
            .iter()
            .map(|l| LayerState {
                origin: f3(&l["origin"], [0.0; 3]),
                scale: f3(&l["scale"], [1.0; 3]),
                angles: f3(&l["angles"], [0.0; 3]),
                visible: l["visible"].as_bool().unwrap_or(true),
                alpha: l["alpha"].as_f64().unwrap_or(1.0) as f32,
                color: f3(&l["color"], [1.0; 3]),
                text: l["text"].as_str().map(str::to_owned),
                sheet_time: l["sheetTime"].as_f64().map(|t| t as f32),
                animation_layers: l["animationLayers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| AnimationLayerState {
                        blend: a["blend"].as_f64().unwrap_or(1.0) as f32,
                        rate: a["rate"].as_f64().unwrap_or(1.0) as f32,
                        visible: a["visible"].as_bool().unwrap_or(true),
                        playing: a["playing"].as_bool().unwrap_or(true),
                        rewinds: a["rewinds"].as_u64().unwrap_or(0) as u32,
                    })
                    .collect(),
                overrides: l["overrides"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| {
                        let n: Option<Vec<f32>> = v.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32)).collect();
                        Some((k.clone(), n?))
                    })
                    .collect(),
                effects: l["effects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| EffectState {
                        visible: e["visible"].as_bool().unwrap_or(true),
                        passes: e["passes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|p| {
                                p.as_object()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|(k, v)| {
                                        let n: Option<Vec<f32>> = v.as_array()?.iter().map(|x| x.as_f64().map(|f| f as f32)).collect();
                                        Some((k.clone(), n?))
                                    })
                                    .collect()
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(objects: Value) -> Scene {
        Scene::parse(json!({"objects": objects})).unwrap()
    }

    fn layers(n: usize) -> Vec<LayerInfo> {
        (0..n).map(|_| LayerInfo { size: [100.0, 50.0], sheet: Vec::new() }).collect()
    }

    #[test]
    fn property_scripts_update_values() {
        let s = scene(json!([{
            "id": 1, "name": "a", "image": "models/a.json",
            "origin": {"value": "10 20 0", "script": "export function update(value) { value.x += engine.frametime * 100; return value; }"},
            "angles": {"value": "0 0 0", "script": "import * as WEMath from 'WEMath';\nexport var scriptProperties = createScriptProperties().addSlider({name: 'speed', value: 1}).finish();\nexport function update(value) { value.z = engine.runtime * scriptProperties.speed * 90; return value; }",
                "scriptproperties": {"speed": {"user": "spin", "value": 1}}},
            "alpha": {"value": 1, "script": "export function update() { return 0.5; }"},
            "scale": {"value": "1 1 1", "script": "export function update() { return 2; }"},
        }]));
        let properties = BTreeMap::from([("spin".to_owned(), json!(2))]);
        let mut scripts = Scripts::new(&s, &properties, &layers(1), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        assert_eq!(scripts.count, 4);
        let state = scripts.frame(1.0, 0.5, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(state[0].origin, [60.0, 20.0, 0.0]);
        assert_eq!(state[0].angles, [0.0, 0.0, 180.0]);
        assert_eq!(state[0].alpha, 0.5);
        assert_eq!(state[0].scale, [2.0, 2.0, 2.0]);
        let state = scripts.frame(1.5, 0.5, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(state[0].origin, [110.0, 20.0, 0.0]);
    }

    #[test]
    fn scripts_drive_scene_settings() {
        let mut s = scene(json!([{"id": 1, "name": "a", "image": "models/a.json"}]));
        s.json["general"] = json!({
            "bloomstrength": {"value": 2.0, "script": "export function update(v) { return v * 2 + engine.runtime * 0; }"},
            "bloomtint": {"value": "1 0.5 0", "script": "export function update(v) { v.x = 0.25; return v; }"},
            "clearcolor": {"value": "0 0 0", "script": "export function update(v) { return v; }"},
        });
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(scripts.general["bloomstrength"], [4.0]);
        assert_eq!(scripts.general["bloomtint"], [0.25, 0.5, 0.0]);
        // Settings the renderer doesn't read each frame are still turned away.
        assert!(scripts.uses().contains("SceneScript on general/clearcolor"));
    }

    #[test]
    fn scripts_set_sounds_as_the_scene_starts() {
        let apply = "export function update(v) { return v; }\nexport function applyUserProperties(p) {\n  if (p.rain == false) { thisScene.getLayer('SFX').stop(); }\n  else { thisScene.getLayer('SFX').play(); } // '}' in a comment\n}\nexport function mediaThumbnailChanged(event) { var a = thisObject.getAnimation(); a.stop(); a.play(); }";
        let s = scene(json!([
            {"id": 1, "name": "a", "image": "models/a.json", "visible": {"value": true, "script": apply}},
            {"id": 7, "name": "SFX", "sound": ["sounds/rain.ogg"]},
        ]));
        let off = BTreeMap::from([("rain".to_owned(), json!(false))]);
        let scripts = Scripts::new(&s, &off, &layers(2), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        // Nothing unsupported: the stop happens at start, the animation in a
        // handler that never runs.
        assert_eq!(scripts.uses(), BTreeSet::new());
        assert_eq!(scripts.sounds, BTreeMap::from([(7, false)]));
        let scripts = Scripts::new(&s, &BTreeMap::new(), &layers(2), [1920.0, 1080.0]);
        assert_eq!(scripts.sounds, BTreeMap::from([(7, true)]));
        // Later, as it runs: a jump sound played on each click, from the
        // start; music paused and resumed.
        let late = "export function cursorDown() { thisScene.getLayer('jump').play(); }\n\
            export function update(v) {\n\
                const m = thisScene.getLayer('SFX');\n\
                if (engine.runtime > 1) m.pause(); if (engine.runtime > 2) m.play();\n\
                return v; }";
        let s = scene(json!([
            {"id": 1, "name": "a", "image": "models/a.json", "visible": {"value": true, "script": late}},
            {"id": 7, "name": "SFX", "sound": ["sounds/rain.ogg"]},
            {"id": 8, "name": "jump", "sound": ["sounds/jump.ogg"], "startsilent": true},
        ]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(3), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        let mut at = |t: f32, down: bool| {
            let cursor = Cursor { down, over: vec![0], ..Default::default() };
            scripts.frame(t, 0.1, 0.5, &cursor, &crate::audio::Spectrum::default()).unwrap();
            let s = scripts.sound_states();
            [7, 8].map(|id| s.get(&id).map(|s| (s.playback.name(), s.starts)))
        };
        assert_eq!(at(0.5, false), [None, None]);
        assert_eq!(at(1.5, true), [Some(("paused", 0)), Some(("playing", 1))]);
        at(1.6, false);
        assert_eq!(at(2.5, true), [Some(("playing", 0)), Some(("playing", 2))]);
    }

    #[test]
    fn scripts_set_the_zoom_as_the_scene_starts() {
        let zoom = "export function applyUserProperties(p) {\n  if (p.shake != undefined) {\n    let t = thisScene.getCameraTransforms();\n    t.zoom = p.shake ? 1.01 : 1.0;\n    thisScene.setCameraTransforms(t);\n  }\n}";
        // A 2D scene.
        let canvas = json!({"width": 1920, "height": 1080});
        let objects = json!([{"id": 1, "name": "a", "image": "models/a.json"}]);
        let s = Scene::parse(json!({"objects": objects, "general": {"zoom": {"value": 1.0, "script": zoom}, "orthogonalprojection": canvas}})).unwrap();
        let on = BTreeMap::from([("shake".to_owned(), json!(true))]);
        let mut scripts = Scripts::new(&s, &on, &layers(1), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(scripts.general["zoom"].len(), 1);
        assert!((scripts.general["zoom"][0] - 1.01).abs() < 1e-6);
        // Moving the eye of a 2D scene isn't followed.
        let eye = "export function applyUserProperties(p) { let t = thisScene.getCameraTransforms(); t.eye = new Vec3(5, 0, 1); thisScene.setCameraTransforms(t); }";
        let mut json = s.json.clone();
        json["general"] = json!({"zoom": {"value": 1.0, "script": eye}, "orthogonalprojection": canvas});
        let s = Scene::parse(json).unwrap();
        let scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert!(scripts.uses().contains("SceneScript: camera"));
    }

    #[test]
    fn scripts_move_a_3d_camera() {
        // As Starscape's orbit camera: from where the scene puts it, turned
        // a little each frame.
        let orbit = "export function update() {\n\
                let c = thisScene.getCameraTransforms();\n\
                c.eye = c.eye.add(new Vec3(1, 0, 0));\n\
                thisScene.setCameraTransforms(c); }";
        let s = Scene::parse(json!({
            "camera": {"eye": "0 1 5", "center": "0 1 0", "up": "0 1 0"},
            "objects": [{"id": 1, "name": "camera", "image": "models/a.json", "visible": {"value": true, "script": orbit}}],
        }))
        .unwrap();
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        for t in [0.1, 0.2] {
            scripts.frame(t, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        }
        assert_eq!(scripts.general["cameraeye"], [2.0, 1.0, 5.0]);
        assert_eq!((&scripts.general["cameracenter"], &scripts.general["cameraup"]), (&vec![0.0, 1.0, 0.0], &vec![0.0, 1.0, 0.0]));
        // With camera paths, the paths move it.
        let mut json = s.json.clone();
        json["camera"]["paths"] = json!(["camera/path.json"]);
        let s = Scene::parse(json).unwrap();
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert!(scripts.uses().contains("SceneScript: camera"));
    }

    #[test]
    fn layers_get_pointer_events() {
        // A clock dragged about, as Taggen's Adventure does it; and a layer
        // that counts what it hears.
        let drag = "let dragging = false; let offset = new Vec3();\n\
            export function cursorDown(e) { dragging = true; offset = thisLayer.origin.subtract(e.worldPosition); }\n\
            export function cursorUp(e) { dragging = false; }\n\
            export function cursorMove(e) { if (dragging) thisLayer.origin = e.worldPosition.add(offset); }";
        let count = "let heard = []; export function update(v) { return v; }\n\
            export function cursorEnter() { heard.push('enter'); } export function cursorLeave() { heard.push('leave'); }\n\
            export function cursorClick() { heard.push('click'); thisLayer.alpha = heard.length / 10; }";
        let s = scene(json!([
            {"id": 1, "name": "clock", "image": "models/a.json", "origin": "100 100 0", "visible": {"value": true, "script": drag}},
            {"id": 2, "name": "button", "image": "models/a.json", "visible": {"value": true, "script": count}},
        ]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(2), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        let mut at = |x: f32, y: f32, down: bool, over: Vec<usize>| {
            let cursor = Cursor { world: [x, y, 0.0], screen: [x, 1080.0 - y], down, over };
            scripts.frame(0.1, 0.1, 0.5, &cursor, &crate::audio::Spectrum::default()).unwrap()
        };
        at(110.0, 110.0, false, vec![0]);
        at(110.0, 110.0, true, vec![0]);
        // Dragged 50 right, then off the layer: it still follows until let go.
        assert_eq!(at(160.0, 110.0, true, vec![0])[0].origin, [150.0, 100.0, 0.0]);
        assert_eq!(at(400.0, 300.0, true, vec![])[0].origin, [390.0, 290.0, 0.0]);
        at(400.0, 300.0, false, vec![]);
        assert_eq!(at(500.0, 300.0, false, vec![])[0].origin, [390.0, 290.0, 0.0]);
        // Over the button, a click, and away.
        at(10.0, 10.0, false, vec![1, 0]);
        at(10.0, 10.0, true, vec![1, 0]);
        let state = at(10.0, 10.0, false, vec![1, 0]);
        assert!((state[1].alpha - 0.2).abs() < 1e-6, "{}", state[1].alpha);
        at(900.0, 900.0, false, vec![]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
    }

    #[test]
    fn scripts_drive_animation_layers() {
        // As Purple Bedroom's turntable: the arm's idle layer, off until
        // music plays (which it never does here).
        let script = "let idle; export function init() { idle = thisScene.getLayer('arm').getAnimationLayer('Idle'); idle.blend = 0; idle.rate = 0; }\n\
            export function update() { if (engine.runtime > 1) { idle.blend = 0.5; thisScene.getLayer('arm').getAnimationLayer(0).stop(); } }";
        let s = scene(json!([
            {"id": 1, "name": "arm", "image": "models/a.json", "animationlayers": [
                {"animation": 7, "name": "Reference", "blend": 1, "rate": 1, "visible": true},
                {"animation": 8, "name": "Idle", "blend": 0.2, "rate": 1, "visible": true},
            ]},
            {"id": 2, "name": "base", "image": "models/a.json", "visible": {"value": true, "script": script}},
        ]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(2), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        let mut at = |t: f32| scripts.frame(t, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        let a = &at(0.5)[0].animation_layers;
        assert_eq!((a.len(), a[1].blend, a[1].rate, a[0].playing), (2, 0.0, 0.0, true));
        let a = &at(1.5)[0].animation_layers;
        assert_eq!((a[1].blend, a[0].playing, a[0].rewinds), (0.5, false, 1));
        assert_eq!(scripts.uses(), BTreeSet::new());
    }

    #[test]
    fn scripts_create_destroy_and_sort_layers() {
        // A bar from a path (in the script's workshop item), a copy of
        // another layer, whose own script runs, and particles made and
        // destroyed again.
        let make = "export let __workshopId = '123';\n\
            export function init() {\n\
                const a = thisScene.createLayer('models/bar.json'); a.origin = new Vec3(5, 6, 0);\n\
                thisScene.sortLayer(a, 0);\n\
                const b = thisScene.createLayer(thisScene.getInitialLayerConfig('copied'));\n\
                b.alpha = 0.5;\n\
                const c = thisScene.createLayer(engine.registerAsset('particles/p.json'));\n\
                thisScene.destroyLayer(c);\n\
                thisLayer.alpha = thisScene.getLayerIndex(thisLayer) / 10;\n\
            }";
        let green = "export function update(v) { return new Vec3(0, 1, 0); }";
        let s = scene(json!([
            {"id": 1, "name": "maker", "image": "models/a.json", "visible": {"value": true, "script": make}},
            {"id": 2, "name": "copied", "image": "models/b.json", "color": {"value": "1 1 1", "script": green}},
        ]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(2), [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        let changes = scripts.changes();
        let created: Vec<(usize, &str, Option<&str>, i64)> =
            changes.created.iter().map(|c| (c.index, c.json["name"].as_str().unwrap(), c.workshop.as_deref(), c.json["id"].as_i64().unwrap())).collect();
        assert_eq!(created, [(2, "bar", Some("123"), 3), (3, "copied", Some("123"), 4), (4, "p", Some("123"), 5)]);
        assert_eq!(changes.created[0].json["image"], "models/bar.json");
        assert_eq!(changes.created[2].json["particle"], "particles/p.json");
        assert_eq!((changes.destroyed, changes.order), (vec![4], Some(vec![2, 0, 1, 3])));
        assert_eq!(scripts.changes(), Changes::default());
        let state = scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(state.len(), 5);
        assert!((state[0].alpha - 0.1).abs() < 1e-6, "maker drawn second: {}", state[0].alpha);
        assert_eq!(state[2].origin, [5.0, 6.0, 0.0]);
        assert_eq!((state[3].alpha, state[3].color), (0.5, [0.0, 1.0, 0.0]));
        assert!(!state[4].visible);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
    }

    #[test]
    fn scripts_control_texture_animations() {
        // As Eren's player outline: play it through once, then stop at the
        // start. The frame shows through alpha.
        let script = "let anim; export function init() { anim = thisLayer.getTextureAnimation(); anim.setFrame(1); }\n\
            export function update(v) {\n\
                if (anim.getFrame() == anim.frameCount - 1) anim.stop();\n\
                thisLayer.alpha = anim.getFrame() / 10 + (anim.isPlaying() ? 0.5 : 0);\n\
                return v; }";
        let s = scene(json!([
            {"id": 1, "name": "outline", "image": "models/a.json", "visible": {"value": true, "script": script}},
        ]));
        let info = [LayerInfo { size: [10.0, 10.0], sheet: vec![0.1, 0.2, 0.2] }];
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &info, [1920.0, 1080.0]);
        assert_eq!((scripts.problems(), scripts.uses()), (Vec::new(), BTreeSet::new()));
        let mut step = |t: f32| {
            let state = scripts.frame(t, 0.05, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
            ((state[0].alpha * 100.0).round() as i32, state[0].sheet_time.map(|t| (t * 100.0).round() as i32))
        };
        // Frame 1 from 0.1 s; on at 0.05 s a frame.
        assert_eq!(step(0.05), (60, Some(15)));
        assert_eq!(step(0.10), (60, Some(20)));
        assert_eq!(step(0.15), (60, Some(25)));
        // The last frame (from 0.3 s): stopped, back at the start.
        assert_eq!(step(0.20), (0, Some(0)));
        assert_eq!(step(0.25), (0, Some(0)));
    }

    #[test]
    fn finds_named_functions() {
        let src = "function outer(a) { const s = \"{\"; function inner() { return `}`; } /* { */ }\nexport function update(v) { return v; }";
        let f = functions(src);
        let names: Vec<&str> = f.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["update", "inner", "outer"]);
        let at = src.find("return `").unwrap();
        assert_eq!(f.iter().find(|(_, r)| r.contains(&at)).unwrap().0, "inner");
        assert!(f[2].1.end == src.find('\n').unwrap());
    }

    #[test]
    fn scripts_see_the_cursor() {
        let s = scene(json!([{
            "id": 1, "name": "a", "image": "models/a.json",
            "origin": {"value": "0 0 0", "script": "export function update(value) { return new Vec3(input.cursorWorldPosition.x, input.cursorScreenPosition.y, input.cursorLeftDown ? 1 : 0); }"},
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        let cursor = Cursor { world: [640.0, 360.0, 0.0], screen: [320.0, 90.0], down: true, over: Vec::new() };
        assert_eq!(scripts.frame(0.1, 0.1, 0.5, &cursor, &crate::audio::Spectrum::default()).unwrap()[0].origin, [640.0, 90.0, 1.0]);
    }

    #[test]
    fn scripts_reach_other_layers_and_effects() {
        let s = scene(json!([
            {"id": 1, "name": "a", "image": "models/a.json",
             "visible": {"value": true, "script": "let n = 0; export function init() { shared.count = 3; } export function update(v) { thisScene.getLayer('b').origin = new Vec3(thisLayer.size.x, 1, 2); return v; }"}},
            {"id": 2, "name": "b", "image": "models/b.json",
             "effects": [{"file": "effects/x/effect.json", "name": "glow", "passes": [{"constantshadervalues": {
                 "alpha": {"value": 1, "script": "export function update(v) { return shared.count / 4; }"},
                 "color": {"value": "1 0 0"}
             }}]}]},
        ]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(2), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        let state = scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(state[1].origin, [100.0, 1.0, 2.0]);
        assert_eq!(state[1].effects[0].passes[0]["alpha"], [0.75]);
        assert_eq!(state[1].effects[0].passes[0]["color"], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn scripts_drive_particle_overrides() {
        let s = scene(json!([{
            "id": 1, "name": "sparks", "particle": "particles/x.json",
            "instanceoverride": {
                "rate": {"value": 0.5, "script": "export function update(v) { return v * 3; }"},
                "colorn": {"value": "1 0.5 0", "script": "export function update(v) { v.y = 0.25; return v; }"},
                "size": {"value": 2},
                "controlpoint1": {"value": "0 0 0", "script": "export function update(v) { return v; }"},
            },
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        let state = scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        // Only what scripts drive comes back.
        assert_eq!(state[0].overrides, BTreeMap::from([("rate".to_owned(), vec![1.5]), ("colorn".to_owned(), vec![1.0, 0.25, 0.0])]));
        assert_eq!(scripts.uses().into_iter().collect::<Vec<_>>(), ["SceneScript on instanceoverride/controlpoint1"]);
    }

    #[test]
    fn scripts_drive_light_intensity_and_radius() {
        let s = scene(json!([{
            "id": 1, "name": "lamp", "light": "lpoint", "color": "1 1 1",
            "intensity": {"value": 2, "script": "let start; export function init(v) { start = v; return v; } export function update() { return start * 0.25; }"},
            "radius": {"value": 100, "script": "export function update(v) { return v + 50; }"},
            "volumetricsexponent": {"value": 1, "script": "export function update(v) { return v; }"},
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        assert_eq!(scripts.problems(), Vec::<String>::new());
        let state = scripts.frame(0.1, 0.1, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap();
        assert_eq!(state[0].overrides, BTreeMap::from([("intensity".to_owned(), vec![0.5]), ("radius".to_owned(), vec![150.0])]));
        assert_eq!(scripts.uses().into_iter().collect::<Vec<_>>(), ["SceneScript on volumetricsexponent"]);
    }

    #[test]
    fn timers_run_on_scene_time() {
        let s = scene(json!([{
            "id": 1, "name": "a", "image": "models/a.json",
            "alpha": {"value": 1, "script": "let a = 1; export function init() { const stop = engine.setInterval(() => { a -= 0.25; if (a <= 0.5) stop(); }, 100); } export function update() { return a; }"},
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        let alpha = |scripts: &mut Scripts, t: f32| scripts.frame(t, 0.05, 0.5, &Cursor::default(), &crate::audio::Spectrum::default()).unwrap()[0].alpha;
        assert_eq!(alpha(&mut scripts, 0.05), 1.0);
        assert_eq!(alpha(&mut scripts, 0.1), 0.75);
        assert_eq!(alpha(&mut scripts, 0.2), 0.5);
        assert_eq!(alpha(&mut scripts, 0.3), 0.5);
    }

    #[test]
    fn reports_errors_and_unsupported_api() {
        let s = scene(json!([{
            "id": 1, "name": "a", "image": "models/a.json",
            "origin": {"value": "0 0 0", "script": "export function update(v) { return nothing.here; }"},
            "alpha": {"value": 1, "script": "export function cursorClick() { thisLayer.getVideoTexture(); }"},
            "instanceoverride": {"count": {"value": 1, "script": "export function update(v) { return v; }"}},
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        scripts.frame(0.0, 0.0, 0.5, &Cursor::default(), &crate::audio::Spectrum::default());
        let problems = scripts.problems();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].starts_with("SceneScript error in a/origin (update): ReferenceError"), "{problems:?}");
        assert_eq!(
            scripts.uses().into_iter().collect::<Vec<_>>(),
            // The click handler is followed; what it does isn't.
            ["SceneScript on instanceoverride/count", "SceneScript: video textures"]
        );
    }

    #[test]
    fn runaway_scripts_are_stopped() {
        let s = scene(json!([{
            "id": 1, "name": "a", "image": "models/a.json",
            "alpha": {"value": 1, "script": "export function update() { for (;;) {} }"},
        }]));
        let mut scripts = Scripts::new(&s, &BTreeMap::new(), &layers(1), [1920.0, 1080.0]);
        let started = Instant::now();
        scripts.frame(0.0, 0.0, 0.5, &Cursor::default(), &crate::audio::Spectrum::default());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(scripts.problems().iter().any(|p| p.contains("interrupted")), "{:?}", scripts.problems());
    }
}
