//! A scene loaded onto the GPU and drawn into a target.
//!
//! So far: image layers (images and solid colours) with their materials,
//! sprite sheets, parenting and alignment, and their effects, on a 2D
//! canvas. Everything else is skipped and listed in [`SceneRenderer::skipped`].
//!
//! # Effects
//!
//! A layer with effects is drawn into its own pair of buffers first, the
//! size of its texture, named as Wallpaper Engine names them
//! (`_rt_imageLayerComposite_<id>_a` and `_b`). Each effect pass then reads
//! the result so far ("previous") and writes the other buffer, or writes a
//! named buffer of its effect (`_rt_HalfCompoBuffer1`...) when it has a
//! `target`. What's left in the last buffer is drawn into the scene with
//! the layer's transform.
//!
//! Buffers hold pictures top row first, like loaded textures, so every
//! shader sees the same orientation: v = 0 is the top.
//!
//! # Particles
//!
//! Particle systems are simulated on the CPU ([`wescene::particles`]) and
//! drawn with their material's shader (`genericparticle`), four vertices a
//! particle, without its geometry-shader path. Each child system draws with
//! its own material, after its parent.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use glow::HasContext;
use serde_json::Value;
use wescene::assets::Assets;
use wescene::mdl;
use wescene::particles::{self, Renderer as ParticleRenderer};
use wescene::scene::{self, Blending, Effect, Kind, Material, Model, Object, PassOverride, Scene};
use wescene::shader::Uniform;
use wescene::tex::Texture;

use crate::gpu::{DepthBuffer, GpuTexture, ModelMesh, PARTICLE_FLOATS, ParticleMesh, Quad, ROPE_FLOATS, ROPE_LAYOUT, SPRITE_LAYOUT, Target};
use crate::math::{self, IDENTITY, Mat4};
use crate::program::Programs;
use crate::script::{self, Scripts};
use crate::text;

/// Settings for drawing one frame.
#[derive(Debug, Clone, Copy)]
pub struct FrameInfo {
    /// Seconds since the scene started.
    pub time: f32,
    /// Seconds since the last frame.
    pub frametime: f32,
    /// 0..1 through the day (noon = 0.5).
    pub daytime: f32,
    /// The pointer, 0..1 across the screen from the top left, once the
    /// plugin has said where it is.
    pub pointer: Option<[f32; 2]>,
    /// Whether the left button is down.
    pub pointer_down: bool,
}

impl Default for FrameInfo {
    fn default() -> Self {
        FrameInfo { time: 0.0, frametime: 1.0 / 30.0, daytime: 0.5, pointer: None, pointer_down: false }
    }
}

/// One pass of a material, resolved: the material's settings with the
/// object's overrides and user properties applied.
#[derive(Clone)]
struct Pass {
    shader: String,
    combos: BTreeMap<String, i64>,
    blending: Blending,
    /// Texture names by slot (`materials/<name>.tex`, or a `_rt_` buffer).
    textures: Vec<Option<String>>,
    constants: BTreeMap<String, Value>,
    /// For 3D models: the material's depth and culling settings.
    depth: Depth,
    /// Uniforms set last, over engine values (a text background's colour).
    uniforms: Vec<(String, Vec<f32>)>,
}

/// How a model's pass uses the depth buffer, and which faces it draws.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Depth {
    test: bool,
    write: bool,
    cull: bool,
}

impl Depth {
    /// Wallpaper Engine's defaults are on; materials turn them off.
    fn of(pass: &Value) -> Depth {
        // Some materials spell them `depthtesting` and `depthwriting`.
        let off = |keys: &[&str], value: &str| keys.iter().any(|k| pass[*k].as_str() == Some(value));
        Depth {
            test: !off(&["depthtest", "depthtesting"], "disabled"),
            write: !off(&["depthwrite", "depthwriting"], "disabled"),
            cull: !off(&["cullmode"], "nocull"),
        }
    }
}

/// One pass of an effect.
/// Effect pass commands that move buffers instead of drawing.
enum Command {
    /// Copies `source` into `target`.
    Copy { source: String, target: String },
    /// Swaps two buffers, for simulations that keep last frame's state.
    Swap { source: String, target: String },
}

struct Step {
    /// What to draw; None for a [`Command`].
    pass: Option<Pass>,
    command: Option<Command>,
    /// A named buffer of the effect to draw into; None for the next result.
    target: Option<String>,
    /// Buffers bound to slots: (name, slot); "previous" is the result so far.
    bind: Vec<(String, usize)>,
    /// Its pass in the effect file, which the object's settings follow.
    source_pass: usize,
}

struct LayerEffect {
    /// Its index in the object's effects, for SceneScript.
    index: usize,
    /// Off effects are only built for scenes with scripts, which may turn
    /// them on.
    visible: bool,
    /// Named buffers: name → the layer size divided by this.
    buffers: Vec<scene::EffectTarget>,
    steps: Vec<Step>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LayerKind {
    /// Draws its own picture.
    Image,
    /// Works on the part of the scene behind it (`composelayer`).
    Compose,
    /// Works on the whole screen; its buffers are screen-sized and keep the
    /// screen's orientation (bottom row first).
    Fullscreen,
    /// A particle system.
    Particles,
    /// A 3D model.
    Model,
}

/// The mirrored scene, for reflective floors.
const REFLECTION: &str = "_rt_Reflection";

/// A model's meshes, each with its material's passes.
struct ModelLayer {
    meshes: Vec<(ModelMesh, Vec<Pass>)>,
    /// Lowest and highest points in the scene, for reflections.
    heights: [f32; 2],
}

/// A particle system and, for it and each child system in
/// [`particles::System::flatten`] order, how it's drawn.
struct ParticleLayer {
    system: particles::System,
    draws: Vec<Option<ParticleDraw>>,
}

struct ParticleDraw {
    pass: Pass,
    mesh: ParticleMesh,
    /// Sprite-sheet frames: (frame width and height in texture
    /// coordinates, frame count, frame height / width).
    sheet: Option<[f32; 4]>,
    /// `g_RenderVar0` for trails.
    trail: [f32; 4],
    /// Drawn as ropes (genericropeparticle).
    rope: bool,
}

struct Layer {
    object: usize,
    kind: LayerKind,
    world: Mat4,
    /// The quad in the layer's own space.
    rect: [f32; 4],
    quad: Quad,
    /// Texture coordinates run 0..1 (sprite sheets) instead of 0..image/stored.
    sheet: bool,
    /// A sprite sheet's frame times (seconds), and where a script has it
    /// (`getTextureAnimation`); else it plays on scene time.
    frames: Vec<f32>,
    sheet_time: Option<f32>,
    passes: Vec<Pass>,
    effects: Vec<LayerEffect>,
    /// Size of the buffers effects work in.
    buffer_size: [u32; 2],
    buffers: Option<Buffers>,
    /// Another layer reads this one's buffers, so it draws through them
    /// even without effects.
    referenced: bool,
    /// Hidden, but drawn into its buffers for layers that read them.
    hidden: bool,
    particles: Option<Box<ParticleLayer>>,
    /// A colour blend mode (`colorBlendMode`) for a layer with effects: it
    /// applies when the result goes into the scene. Without effects the
    /// layer's own passes blend (their `BLENDMODE` combo).
    blend_mode: i64,
    /// For text objects: what's drawn, to draw it again when it changes.
    text: Option<Box<TextLayer>>,
    model: Option<Box<ModelLayer>>,
    /// An animated puppet: its quad is its mesh, posed each frame.
    puppet: Option<Box<PuppetLayer>>,
}

/// A puppet whose animation layers move it.
struct PuppetLayer {
    mesh: mdl::Mesh,
    bones: Vec<mdl::Bone>,
    /// Its animation layers, in the scene's order.
    layers: Vec<AnimationLayer>,
    /// From the mesh's units to the layer's: scale, then offset.
    scale: [f32; 2],
    offset: [f32; 2],
    /// From the mesh's texture coordinates to the texture's.
    uv: [f32; 2],
    /// The scene's time when the layers last played on.
    played_to: f32,
}

/// One of a puppet's animation layers, and how far it has played.
struct AnimationLayer {
    /// None: its animation isn't in the puppet (a problem reported as the
    /// scene was built), so it does nothing.
    animation: Option<mdl::Animation>,
    blend: f32,
    rate: f32,
    additive: bool,
    visible: bool,
    playing: bool,
    rewinds: u32,
    /// Seconds into the animation.
    time: f32,
}

impl PuppetLayer {
    /// Plays the layers on to the scene's `time`: by the time since the
    /// last frame, so a single frame far in (`werender render --time`)
    /// shows them as far in.
    fn advance(&mut self, time: f32) {
        let seconds = (time - self.played_to).max(0.0);
        self.played_to = time;
        for l in &mut self.layers {
            if l.playing {
                l.time += seconds * l.rate;
            }
        }
    }

    /// What the scripts set: each animation layer's blend, rate, whether
    /// it shows and plays, and rewinds.
    fn apply(&mut self, states: &[crate::script::AnimationLayerState]) {
        for (l, s) in self.layers.iter_mut().zip(states) {
            (l.blend, l.rate, l.visible, l.playing) = (s.blend, s.rate, s.visible, s.playing);
            if s.rewinds != l.rewinds {
                l.rewinds = s.rewinds;
                l.time = 0.0;
            }
        }
    }

    /// The mesh's vertices, posed as the layers are now.
    fn vertices(&self) -> Vec<[f32; 5]> {
        let live: Vec<(&mdl::Animation, &AnimationLayer)> = self.layers.iter().filter(|l| l.visible).filter_map(|l| Some((l.animation.as_ref()?, l))).collect();
        let samples: Vec<Vec<[f32; 9]>> = live.iter().map(|(a, l)| a.sample(l.time)).collect();
        let blends: Vec<mdl::Blend> = live.iter().zip(&samples).map(|((_, l), keys)| mdl::Blend { keys, weight: l.blend, additive: l.additive }).collect();
        let skins = mdl::skin(&self.bones, &mdl::blend(&self.bones, &blends));
        let positions = self.mesh.skinned_positions(&skins);
        let uv_at = self.mesh.offset(mdl::TEXCOORD).unwrap_or(0);
        positions
            .iter()
            .zip(self.mesh.vertices.chunks_exact(self.mesh.stride()))
            .map(|(p, v)| {
                [
                    p[0] * self.scale[0] + self.offset[0],
                    p[1] * self.scale[1] + self.offset[1],
                    p[2],
                    v[uv_at] * self.uv[0],
                    v[uv_at + 1] * self.uv[1],
                ]
            })
            .collect()
    }
}

/// A text object's text and how it's laid out.
struct TextLayer {
    content: String,
    fonts: text::Fonts,
    style: text::Style,
    /// Its picture's name in the texture cache.
    texture: String,
}

/// Effect buffers for a text picture: its size, within MAX_BUFFER.
fn text_buffer_size(w: f32, h: f32) -> [u32; 2] {
    let shrink = (MAX_BUFFER as f32 / w.max(h)).min(1.0);
    [(w * shrink).round().max(1.0) as u32, (h * shrink).round().max(1.0) as u32]
}

/// The quad effect passes draw: the buffer in pixels, centred, v = 0 at the
/// bottom of clip space (the first row). Wallpaper Engine's effect shaders
/// move vertices by pixel amounts (`g_Texture0Resolution`), so the units
/// matter.
fn effect_quad(gl: &Arc<glow::Context>, w: f32, h: f32) -> (Quad, Mat4) {
    let (x, y) = (w / 2.0, h / 2.0);
    let quad = Quad::new(gl, [[-x, y, 0., 0., 1.], [x, y, 0., 1., 1.], [-x, -y, 0., 0., 0.], [x, -y, 0., 1., 0.]]);
    (quad, math::ortho(-x, x, -y, y, -1.0, 1.0))
}

/// A layer's working buffers for effects, made on first draw.
/// A full-screen pass with one of Wallpaper Engine's own shaders: its
/// textures go to `g_Texture0`, `g_Texture1`...
struct Post<'a> {
    shader: &'a str,
    combos: &'a [(&'a str, i64)],
    textures: &'a [glow::Texture],
    dest: &'a Target,
    uniforms: &'a [(&'a str, &'a [f32])],
    blending: Blending,
}

struct Buffers {
    a: Target,
    b: Target,
    named: HashMap<String, Target>,
    /// For effect passes: [`effect_quad`].
    quad: Quad,
    projection: Mat4,
}

/// A texture as bound to a slot.
#[derive(Clone, Copy)]
struct Bound {
    texture: glow::Texture,
    /// Stored size and the part that is the picture.
    resolution: [f32; 4],
}

impl Bound {
    fn of_target(t: &Target) -> Bound {
        let (w, h) = (t.width as f32, t.height as f32);
        Bound { texture: t.texture, resolution: [w, h, w, h] }
    }
}

/// Where a pass draws and with what transform.
struct Placement<'a> {
    quad: &'a Quad,
    /// Drawn instead of the quad (particles).
    mesh: Option<&'a ParticleMesh>,
    /// Drawn instead of the quad (models).
    solid: Option<&'a ModelMesh>,
    /// More engine values, for this draw only.
    extra: &'a [(&'a str, Vec<f32>)],
    model: Mat4,
    view_projection: Mat4,
    /// The size of what's drawn into, for `g_Screen`.
    screen: [f32; 2],
    /// Buffers by name, for `bind` and `_rt_` textures.
    buffers: &'a HashMap<String, Bound>,
    /// Slots already decided (bindings).
    fixed: &'a [(usize, Bound)],
    /// Draw a sprite sheet's frame from slot 0: the one this many seconds
    /// in, if not the scene's time.
    sheet: bool,
    sheet_time: Option<f32>,
    /// For `g_TextureReductionScale`.
    reduction: f32,
    /// An effect's pass, whose material settings are its own: the layer's
    /// alpha, colour and brightness don't replace them.
    effect: bool,
}

pub struct SceneRenderer {
    /// For models: attached to the target while layers are drawn.
    depth: Option<DepthBuffer>,
    /// `_rt_Reflection` and its depth buffer.
    reflection: Option<(Target, DepthBuffer)>,
    /// Seen through `camera` instead of a 2D canvas.
    three_d: bool,
    camera_path: scene::CameraPath,
    gl: Arc<glow::Context>,
    pub assets: Assets,
    pub scene: Scene,
    /// The 2D canvas, scene units.
    pub canvas: [f32; 2],
    programs: Programs,
    textures: HashMap<String, Option<Arc<GpuTexture>>>,
    white: Arc<GpuTexture>,
    layers: Vec<Layer>,
    /// A quad covering a whole buffer, for effect passes.
    full: Rc<Quad>,
    /// Draws a finished layer into the scene.
    composite: Option<glow::Program>,
    /// The scene so far, for layers that read it (`_rt_FullFrameBuffer`).
    backbuffer: Option<Target>,
    /// Bloom's quarter- and eighth-size buffers, for the target's size.
    bloom_buffers: Option<[Target; 3]>,
    /// Whether an HDR scene is drawn as HDR ([`Self::use_hdr`]).
    hdr: bool,
    /// Seconds since the scene started, as of the frame being drawn.
    clock: f32,
    /// The scene's point lights this frame ([`Self::lights`]).
    lights: Vec<[f32; 8]>,
    /// Then: the frame in half floats, and the bloom's levels.
    hdr_frame: Option<Target>,
    hdr_levels: Vec<Target>,
    /// Layers' buffers by name (`_rt_imageLayerComposite_<id>_a`), as of
    /// their last draw, for other layers' effects.
    layer_buffers: HashMap<String, Bound>,
    /// What isn't drawn yet: what → count.
    pub skipped: BTreeMap<String, usize>,
    /// Problems met while loading and drawing, once each.
    pub problems: Vec<String>,
    /// Features the drawing used that need more than the GPU, such as
    /// `audio response`, once each.
    pub uses: BTreeSet<&'static str>,
    /// The project's user properties, by name.
    pub properties: BTreeMap<String, Value>,
    /// The scene's SceneScript, if it has any.
    scripts: Option<Scripts>,
    /// Whether it has: layers and effects that start hidden are built too.
    scripted: bool,
    /// Fonts for characters a scene's fonts lack, loaded when first needed.
    fallback_fonts: Option<Vec<ab_glyph::FontArc>>,
    /// Time spent running scripts, and on how many frames.
    pub script_time: (std::time::Duration, u32),
    /// Wait for each video texture's frame to be decoded (pictures of one
    /// moment), instead of showing the last until it's ready (live).
    pub exact_video: bool,
    /// Where the pointer is, for parallax, shaders, particles and scripts.
    pointer: Pointer,
    /// Records what the system plays, for audio response; None (the
    /// default) keeps the scene deaf: see [`SceneRenderer::listen_to_audio`].
    listener: Option<crate::audio::Listener>,
    analyzer: crate::audio::Analyzer,
    spectrum: crate::audio::Spectrum,
    /// Fixed samples to respond to instead of recording, for checking.
    test_audio: Option<Vec<[f32; 2]>>,
}

/// The pointer as the scene sees it.
#[derive(Debug, Clone, Copy, Default)]
struct Pointer {
    /// Known: the plugin has said where it is.
    known: bool,
    /// On the canvas, in its units, y up.
    canvas: [f32; 2],
    /// The same, 0–1 across the canvas (`g_PointerPosition`).
    uv: [f32; 2],
    /// `uv` a frame ago.
    last_uv: [f32; 2],
    /// On the screen, in pixels from the top left (scripts' `cursorScreenPosition`).
    screen: [f32; 2],
    down: bool,
    /// Camera parallax: where the pointer is from the centre (−½…½ of the
    /// canvas), times the mouse influence, eased by the delay.
    parallax: [f32; 2],
}

/// Gives a program that lights (`PerformLighting_V1`) the scene's lights.
fn upload_lights(gl: &glow::Context, program: &mut crate::program::Program, lights: &[[f32; 8]]) {
    // The older interface (`generic` and other model shaders): four
    // lights, positions and colour with radius. An unused one is black,
    // with a radius that doesn't divide by zero.
    if let Some(l) = program.location(gl, "g_LightsPosition") {
        let mut positions = [0.0f32; 12];
        for (i, light) in lights.iter().take(4).enumerate() {
            positions[i * 3..i * 3 + 3].copy_from_slice(&light[..3]);
        }
        unsafe { gl.uniform_3_f32_slice(Some(&l), &positions) };
    }
    for name in ["g_LightsColorRadius", "g_LightsColorPremultiplied"] {
        if let Some(l) = program.location(gl, name) {
            let mut colors = [0.0f32, 0.0, 0.0, 1.0].repeat(4);
            for (i, light) in lights.iter().take(4).enumerate() {
                colors[i * 4..i * 4 + 4].copy_from_slice(&[light[4], light[5], light[6], light[3]]);
            }
            unsafe { gl.uniform_4_f32_slice(Some(&l), &colors) };
        }
    }
    let Some(count) = program.location(gl, "g_WefLightCount") else { return };
    let mut origins = [0.0f32; 4 * wescene::shader::MAX_LIGHTS];
    let mut colors = [0.0f32; 4 * wescene::shader::MAX_LIGHTS];
    for (i, l) in lights.iter().enumerate() {
        origins[i * 4..i * 4 + 4].copy_from_slice(&l[..4]);
        colors[i * 4..i * 4 + 4].copy_from_slice(&l[4..]);
    }
    unsafe {
        gl.uniform_1_i32(Some(&count), lights.len() as i32);
        if let Some(l) = program.location(gl, "g_WefLightOrigin") {
            gl.uniform_4_f32_slice(Some(&l), &origins);
        }
        if let Some(l) = program.location(gl, "g_WefLightColor") {
            gl.uniform_4_f32_slice(Some(&l), &colors);
        }
    }
}

/// Smooth noise in −1..1: random values at whole numbers of `t`, eased
/// between.
fn value_noise(t: f32, seed: u32) -> f32 {
    let at = |i: i64| {
        let mut h = (i as u64).wrapping_mul(0x9e3779b97f4a7c15) ^ (seed as u64).wrapping_mul(0xbf58476d1ce4e5b9);
        h ^= h >> 31;
        h = h.wrapping_mul(0x94d049bb133111eb);
        h ^= h >> 29;
        (h >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    };
    let i = t.floor();
    let f = t - i;
    let e = f * f * (3.0 - 2.0 * f);
    at(i as i64) * (1.0 - e) + at(i as i64 + 1) * e
}

/// Buffers bigger than this on a side are scaled down.
const MAX_BUFFER: u32 = 4096;

impl SceneRenderer {
    /// `properties`: the project's user properties ([`scene::user_properties`]).
    pub fn new(gl: Arc<glow::Context>, assets: Assets, scene: Scene, properties: BTreeMap<String, Value>) -> SceneRenderer {
        let white = Arc::new(GpuTexture::solid(&gl, [255; 4]));
        let canvas = scene.general.ortho.unwrap_or_else(|| auto_canvas(&scene));
        // Clip space with v = 0 at the bottom (y = −1): buffers fill from
        // their first row, which is the top of the picture.
        let full = Rc::new(Quad::new(&gl, [[-1., 1., 0., 0., 1.], [1., 1., 0., 1., 1.], [-1., -1., 0., 0., 0.], [1., -1., 0., 1., 0.]]));
        let composite = composite_program(&gl).ok();
        let mut r = SceneRenderer {
            gl,
            assets,
            scene,
            canvas,
            programs: Programs::default(),
            textures: HashMap::new(),
            white,
            layers: Vec::new(),
            full,
            composite,
            bloom_buffers: None,
            hdr: false,
            clock: 0.0,
            lights: Vec::new(),
            hdr_frame: None,
            hdr_levels: Vec::new(),
            backbuffer: None,
            layer_buffers: HashMap::new(),
            skipped: BTreeMap::new(),
            problems: Vec::new(),
            uses: BTreeSet::new(),
            properties,
            scripts: None,
            scripted: false,
            script_time: Default::default(),
            exact_video: false,
            fallback_fonts: None,
            pointer: Pointer { uv: [0.5; 2], last_uv: [0.5; 2], ..Default::default() },
            listener: None,
            analyzer: crate::audio::Analyzer::new(),
            spectrum: crate::audio::Spectrum::default(),
            test_audio: None,
            depth: None,
            reflection: None,
            three_d: false,
            camera_path: Default::default(),
        };
        // Scenes without a canvas are 3D, seen through their camera.
        r.three_d = r.scene.general.ortho.is_none() && !r.scene.general.ortho_auto;
        // Its camera's moves: the first file that has any.
        let files: Vec<String> = r.scene.json["camera"]["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_owned)).collect();
        if let Some(path) = files.iter().filter_map(|f| r.assets.read_json(f).ok().flatten()).map(|j| scene::CameraPath::parse(&j)).find(|p| !p.shots.is_empty()) {
            r.camera_path = path;
        }
        r.scripted = script::has_scripts(&r.scene);
        r.build_layers();
        r.mark_referenced();
        if r.scripted {
            r.start_scripts();
        }
        r
    }

    /// The sounds that play as the scene starts (see [`crate::sounds`]),
    /// as its scripts left them.
    pub fn sounds(&self) -> Vec<crate::sounds::Sound> {
        let started = self.scripts.as_ref().map(|s| s.sounds.clone()).unwrap_or_default();
        crate::sounds::sounds(&self.scene, &self.properties, &started)
    }

    /// Sound layers that scripts played, paused or stopped, by object id.
    pub fn sound_states(&self) -> BTreeMap<i64, script::SoundState> {
        self.scripts.as_ref().map(Scripts::sound_states).unwrap_or_default()
    }

    /// Loads the scene's scripts, with the layers as built.
    fn start_scripts(&mut self) {
        let mut info: Vec<script::LayerInfo> = self.scene.objects.iter().map(|o| script::LayerInfo { size: o.size.unwrap_or([0.0, 0.0]), sheet: Vec::new() }).collect();
        for l in &self.layers {
            info[l.object].size = [l.rect[2], l.rect[3]];
            info[l.object].sheet = l.frames.clone();
        }
        let mut scripts = Scripts::new(&self.scene, &self.properties, &info, self.canvas);
        self.script_report(&scripts);
        let changes = scripts.changes();
        self.scripts = Some(scripts);
        self.apply_changes(changes);
    }

    /// The scripts' errors and unsupported API, as problems and uses.
    fn script_report(&mut self, scripts: &Scripts) {
        for p in scripts.problems() {
            self.problem(p);
        }
        for u in scripts.uses() {
            match u.as_str() {
                "audio response" => {
                    self.uses.insert("audio response");
                }
                _ => self.problem(u),
            }
        }
    }

    /// The layers that cover a point on the canvas (object indices),
    /// topmost first: shown image, text and compose layers.
    fn layers_at(&self, at: [f32; 2]) -> Vec<usize> {
        self.layers
            .iter()
            .rev()
            .filter(|l| !l.hidden && matches!(l.kind, LayerKind::Image | LayerKind::Compose))
            .filter(|l| {
                let inverse = math::inverse(&l.world);
                let [x, y] = [at[0], at[1]];
                // Column-major: the point in the layer's own space.
                let lx = inverse[0] * x + inverse[4] * y + inverse[12];
                let ly = inverse[1] * x + inverse[5] * y + inverse[13];
                let [left, bottom, w, h] = l.rect;
                lx.is_finite() && (left..=left + w).contains(&lx) && (bottom..=bottom + h).contains(&ly)
            })
            .map(|l| l.object)
            .collect()
    }

    /// Runs the scripts for a frame and applies what they changed.
    fn run_scripts(&mut self, frame: FrameInfo) {
        let Some(mut scripts) = self.scripts.take() else { return };
        let started = std::time::Instant::now();
        let p = &self.pointer;
        let over = if p.known { self.layers_at(p.canvas) } else { Vec::new() };
        let cursor = crate::script::Cursor { world: [p.canvas[0], p.canvas[1], 0.0], screen: p.screen, down: p.down, over };
        let state = scripts.frame(frame.time, frame.frametime, frame.daytime, &cursor, &self.spectrum);
        self.script_report(&scripts);
        let changes = scripts.changes();
        if let Some(zoom) = scripts.general.get("zoom").and_then(|z| z.first())
            && *zoom > 0.0
        {
            self.scene.general.zoom = *zoom as f32;
        }
        // A 3D camera a script moved.
        let v3 = |k: &str| -> Option<[f32; 3]> {
            let n = scripts.general.get(k)?;
            (n.len() == 3 && n.iter().all(|x| x.is_finite())).then(|| [n[0] as f32, n[1] as f32, n[2] as f32])
        };
        if let (Some(eye), Some(center), Some(up)) = (v3("cameraeye"), v3("cameracenter"), v3("cameraup")) {
            self.scene.camera = scene::Camera { eye, center, up };
        }
        self.scripts = Some(scripts);
        self.apply_changes(changes);
        let Some(state) = state else { return };
        for (object, s) in self.scene.objects.iter_mut().zip(&state) {
            object.origin = s.origin;
            object.scale = s.scale;
            object.angles = s.angles.map(f32::to_radians);
            object.visible = s.visible;
            object.alpha = s.alpha;
            object.color = s.color;
            // A light's scripted intensity or radius, where `lights` reads it.
            if matches!(object.kind, Kind::Light) {
                for (key, v) in &s.overrides {
                    if let Some(n) = v.first() {
                        object.json[key.as_str()] = Value::from(*n);
                    }
                }
            }
        }
        let mut layers = std::mem::take(&mut self.layers);
        for layer in &mut layers {
            let object = &self.scene.objects[layer.object];
            if layer.kind != LayerKind::Fullscreen {
                layer.world = self.world(object, 0);
            }
            layer.hidden = !self.visible(object, 0);
            let Some(s) = state.get(layer.object) else { continue };
            if let Some(p) = &mut layer.puppet {
                p.apply(&s.animation_layers);
            }
            layer.sheet_time = s.sheet_time;
            if let (Some(t), Some(content)) = (layer.text.as_mut(), s.text.as_ref())
                && *content != t.content
            {
                t.content = content.clone();
                let main = t.fonts.list[0].clone();
                let (name, style) = (t.texture.clone(), t.style.clone());
                let fonts = self.fonts_for(&main, content);
                let rect = self.draw_text(&name, &fonts, content, &style);
                let [left, bottom, w, h] = rect;
                layer.rect = rect;
                layer.quad = Quad::rect(&self.gl, left, bottom, w, h, 1.0, 1.0);
                layer.buffer_size = text_buffer_size(w, h);
            }
            if !s.overrides.is_empty()
                && let Some(pl) = layer.particles.as_mut()
            {
                let mut overrides = pl.system.overrides.clone();
                for (key, v) in &s.overrides {
                    overrides.set(key, v);
                }
                if overrides != pl.system.overrides {
                    pl.system.set_overrides(&overrides);
                }
            }
            for effect in &mut layer.effects {
                let Some(e) = s.effects.get(effect.index) else { continue };
                effect.visible = e.visible;
                for step in &mut effect.steps {
                    let (Some(pass), Some(values)) = (step.pass.as_mut(), e.passes.get(step.source_pass)) else { continue };
                    for (key, numbers) in values {
                        let value = Value::from(numbers.iter().map(|&n| n as f64).collect::<Vec<_>>());
                        // Only what scripts changed: animated settings stay animated.
                        let current = pass.constants.get(key);
                        if current.is_none_or(|c| scene::numbers(c).iter().map(|&n| n as f32).ne(numbers.iter().copied())) {
                            pass.constants.insert(key.clone(), value);
                        }
                    }
                }
            }
        }
        self.layers = layers;
        self.script_time.0 += started.elapsed();
        self.script_time.1 += 1;
    }

    /// Finds layers whose buffers others' effects name.
    fn mark_referenced(&mut self) {
        let mut names = Vec::new();
        for l in &self.layers {
            let passes = l.passes.iter().chain(l.effects.iter().flat_map(|e| e.steps.iter().filter_map(|s| s.pass.as_ref())));
            for p in passes {
                names.extend(p.textures.iter().flatten().filter(|t| t.starts_with("_rt_imageLayerComposite_")).cloned());
            }
            for e in &l.effects {
                for s in &e.steps {
                    names.extend(s.bind.iter().map(|(n, _)| n.clone()).filter(|n| n.starts_with("_rt_imageLayerComposite_")));
                }
            }
        }
        for l in &mut self.layers {
            let id = self.scene.objects[l.object].id;
            let prefix = format!("_rt_imageLayerComposite_{id}_");
            l.referenced = names.iter().any(|n| n.starts_with(&prefix));
        }
    }

    fn skip(&mut self, what: impl Into<String>) {
        *self.skipped.entry(what.into()).or_default() += 1;
    }

    fn problem(&mut self, p: String) {
        if !self.problems.contains(&p) {
            self.problems.push(p);
        }
    }

    /// An object's transform in scene space, through its parents.
    fn world(&self, object: &Object, depth: usize) -> Mat4 {
        let rotation = math::mul(&math::rotate_z(object.angles[2]), &math::mul(&math::rotate_y(object.angles[1]), &math::rotate_x(object.angles[0])));
        let local = math::mul(
            &math::translate(object.origin[0], object.origin[1], object.origin[2]),
            &math::mul(&rotation, &math::scale(object.scale[0], object.scale[1], object.scale[2])),
        );
        match object.parent.and_then(|p| self.scene.object(p)) {
            Some(parent) if depth < 32 => math::mul(&self.world(parent, depth + 1), &local),
            _ => local,
        }
    }

    fn visible(&self, object: &Object, depth: usize) -> bool {
        object.visible
            && match object.parent.and_then(|p| self.scene.object(p)) {
                Some(parent) if depth < 32 => self.visible(parent, depth + 1),
                _ => true,
            }
    }

    fn build_layers(&mut self) {
        let objects = self.scene.objects.clone();
        // Layers others' effects read by name, which count even when hidden.
        let mut wanted = std::collections::BTreeSet::new();
        for o in &objects {
            for e in &o.effects {
                for p in &e.passes {
                    for t in p.textures.iter().flatten() {
                        if let Some(id) = t.strip_prefix("_rt_imageLayerComposite_").and_then(|r| r.split('_').next()).and_then(|n| n.parse::<i64>().ok()) {
                            wanted.insert(id);
                        }
                    }
                }
            }
        }
        for (index, object) in objects.iter().enumerate() {
            let hidden = !self.visible(object, 0);
            // Scripts may show it later.
            if hidden && !wanted.contains(&object.id) && !self.scripted {
                continue;
            }
            if let Some(layer) = self.build_object(index, object, hidden) {
                self.layers.push(layer);
            }
        }
    }

    /// The layer that draws the scene's `index`th object, if it draws.
    fn build_object(&mut self, index: usize, object: &Object, hidden: bool) -> Option<Layer> {
        let built = match &object.kind {
            Kind::Image { model } => self.build_layer(index, object, model),
            Kind::Particle { file } => {
                let keep = !hidden || self.scripted;
                self.build_particles(index, object, file).map(|l| l.filter(|_| keep))
            }
            Kind::Text => self.build_text(index, object),
            Kind::Sound => {
                self.skip("sound");
                Ok(None)
            }
            Kind::Light => {
                // Point lights are passed to shaders that light
                // (`lights`); others aren't yet.
                let kind = object.json["light"].as_str().unwrap_or("").to_owned();
                if !matches!(kind.as_str(), "point" | "lpoint") {
                    self.problem(format!("{}: {kind} lights aren't drawn yet", object.name));
                }
                Ok(None)
            }
            Kind::Model { file } => {
                let keep = !hidden || self.scripted;
                self.build_model(index, object, file).map(|l| keep.then_some(l))
            }
            Kind::Group => Ok(None),
        };
        match built {
            Ok(layer) => layer.map(|mut l| {
                l.hidden = hidden;
                l
            }),
            Err(e) => {
                self.problem(format!("{}: {e}", object.name));
                None
            }
        }
    }

    /// Builds the layers scripts created, drops those they destroyed, and
    /// puts them in the order scripts left them.
    fn apply_changes(&mut self, changes: script::Changes) {
        for c in changes.created {
            if c.index != self.scene.objects.len() {
                self.problem(format!("SceneScript: created layer {} out of step", c.index));
                continue;
            }
            let mut json = c.json;
            for key in ["image", "particle", "model"] {
                if let Some(path) = json[key].as_str().map(str::to_owned) {
                    json[key] = Value::String(self.script_asset(&path, c.workshop.as_deref()));
                }
            }
            let object = Object::parse(&json);
            self.scene.objects.push(object.clone());
            let hidden = !self.visible(&object, 0);
            if let Some(layer) = self.build_object(c.index, &object, hidden) {
                self.layers.push(layer);
            }
        }
        for index in changes.destroyed {
            self.layers.retain(|l| l.object != index);
            if let Some(o) = self.scene.objects.get_mut(index) {
                o.visible = false;
            }
        }
        if let Some(order) = changes.order {
            let mut at = vec![usize::MAX; self.scene.objects.len()];
            for (i, &o) in order.iter().enumerate() {
                if let Some(slot) = at.get_mut(o) {
                    *slot = i;
                }
            }
            self.layers.sort_by_key(|l| at.get(l.object).copied().unwrap_or(usize::MAX));
        }
    }

    /// An asset a script names: as given, or within the workshop item the
    /// script came from (`models/x.json` → `models/workshop/ID/x.json`), as
    /// the editor writes paths in scripts copied from other items.
    fn script_asset(&self, path: &str, workshop: Option<&str>) -> String {
        if self.assets.exists(path) {
            return path.to_owned();
        }
        match (workshop, path.split_once('/')) {
            (Some(id), Some((dir, rest))) => {
                let inside = format!("{dir}/workshop/{id}/{rest}");
                if self.assets.exists(&inside) { inside } else { path.to_owned() }
            }
            _ => path.to_owned(),
        }
    }

    /// A material's passes with `overrides` (by pass) applied.
    fn passes(&mut self, path: &str, overrides: &[&PassOverride]) -> Result<Vec<Pass>, String> {
        let material = match self.assets.read_json(path).map_err(|e| e.to_string())? {
            Some(json) => Material::parse(&json),
            None => return Err(format!("{path} not found")),
        };
        Ok(material
            .passes
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut pass = Pass {
                    shader: p.shader.clone(),
                    combos: p.settings.combos.clone(),
                    blending: p.blending,
                    textures: p.settings.textures.clone(),
                    constants: self.constants(&p.settings),
                    depth: Depth::of(&p.json),
                    uniforms: Vec::new(),
                };
                if let Some(o) = overrides.get(i) {
                    pass.combos.extend(o.combos.clone());
                    pass.constants.extend(self.constants(o));
                    for (slot, t) in o.textures.iter().enumerate() {
                        if let Some(t) = t {
                            if pass.textures.len() <= slot {
                                pass.textures.resize(slot + 1, None);
                            }
                            pass.textures[slot] = Some(t.clone());
                        }
                    }
                }
                pass
            })
            .collect())
    }

    fn build_layer(&mut self, index: usize, object: &Object, model_path: &str) -> Result<Option<Layer>, String> {
        let model = match self.assets.read_json(model_path).map_err(|e| e.to_string())? {
            Some(json) => Model::parse(json),
            None => return Err(format!("{model_path} not found")),
        };
        let has_effects = object.effects.iter().any(|e| e.visible || self.scripted);
        let kind = match (model.passthrough, model.fullscreen) {
            // Without effects they'd only copy the scene onto itself.
            (true, _) if !has_effects => return Ok(None),
            (true, true) => LayerKind::Fullscreen,
            (true, false) => LayerKind::Compose,
            _ => LayerKind::Image,
        };
        // A puppet only moves through its animation layers; without any it
        // rests in the pose it was drawn in, which is the image itself.
        let animation_layers = object.json["animationlayers"].as_array().filter(|a| !a.is_empty());
        let material_path = model.material.clone().ok_or("model has no material")?;
        let mut passes = self.passes(&material_path, &[])?;
        // genericimage2 and friends blend with `_rt_FullFrameBuffer`
        // themselves. With effects that's done as the result goes into the
        // scene (see `draw_layer`).
        if object.color_blend_mode != 0 && !has_effects {
            for p in &mut passes {
                p.combos.insert("BLENDMODE".into(), object.color_blend_mode);
            }
        }
        let blend_mode = if has_effects { object.color_blend_mode } else { 0 };
        let base = passes.first().and_then(|p| p.textures.first().cloned().flatten());
        let texture = base.as_deref().filter(|n| !n.starts_with("_rt_") && !n.starts_with("_alias_")).and_then(|name| self.texture(name));

        let size = object
            .size
            .or_else(|| Some([model.width?, model.height?]))
            // A sprite sheet's layer is one frame big (layers scripts
            // create have no size of their own).
            .or_else(|| {
                let t = texture.as_ref()?;
                let frame = t.animation.as_ref().and_then(|a| Some([a.frame_width? as f32, a.frame_height? as f32]));
                Some(frame.unwrap_or([t.image_width as f32, t.image_height as f32]))
            })
            .unwrap_or(self.canvas);
        let size = if model.fullscreen { self.canvas } else { size };
        let sheet = texture.as_ref().is_some_and(|t| t.animation.is_some());
        let (u, v) = match &texture {
            Some(t) if !sheet => (t.image_width as f32 / t.width as f32, t.image_height as f32 / t.height as f32),
            _ => (1.0, 1.0),
        };
        let [w, h] = size;
        let (left, bottom) = if model.fullscreen { (0.0, 0.0) } else { anchor(&object.alignment, w, h) };
        let world = if model.fullscreen { IDENTITY } else { self.world(object, 0) };
        let mut quad = Quad::rect(&self.gl, left, bottom, w, h, u, v);
        let mut puppet = None;
        if let (Some(path), Some(list)) = (&model.puppet, animation_layers) {
            let image = texture.as_ref().map_or([w, h], |t| [t.image_width as f32, t.image_height as f32]);
            match self.puppet(path, list, [w / image[0], h / image[1]], [left + w / 2.0, bottom + h / 2.0], [u, v]) {
                Ok(p) => {
                    quad = Quad::mesh(&self.gl, &p.vertices(), &p.mesh.indices);
                    puppet = Some(Box::new(p));
                }
                Err(e) => {
                    self.problem(format!("{}: {e}", object.name));
                    self.skip("puppet animation (drawn unwarped)");
                }
            }
        }

        let mut effects = Vec::new();
        let scripted = self.scripted;
        for (index, e) in object.effects.iter().enumerate().filter(|(_, e)| e.visible || scripted) {
            match self.build_effect(e) {
                Ok(effect) => effects.push(LayerEffect { index, ..effect }),
                Err(err) => self.problem(format!("{} effect {}: {err}", object.name, e.file)),
            }
        }
        // Effects work at the texture's own resolution (the layer's size
        // for solid colours), at most MAX_BUFFER on a side.
        let natural = match (&texture, sheet) {
            (Some(t), false) => [t.image_width as f32, t.image_height as f32],
            (Some(t), true) => t
                .animation
                .as_ref()
                .and_then(|a| Some([a.frame_width? as f32, a.frame_height? as f32]))
                .unwrap_or([w, h]),
            _ => [w, h],
        };
        let shrink = (MAX_BUFFER as f32 / natural[0].max(natural[1])).min(1.0);
        let buffer_size = [(natural[0] * shrink).round().max(1.0) as u32, (natural[1] * shrink).round().max(1.0) as u32];

        Ok(Some(Layer {
            object: index,
            kind,
            world,
            rect: [left, bottom, w, h],
            quad,
            sheet,
            frames: texture.as_ref().and_then(|t| t.animation.as_ref()).map(|a| a.frames.iter().map(|f| f.seconds).collect()).unwrap_or_default(),
            sheet_time: None,
            passes,
            effects,
            buffer_size,
            buffers: None,
            referenced: false,
            hidden: false,
            particles: None,
            blend_mode,
            text: None,
            model: None,
            puppet,
        }))
    }

    /// A puppet's mesh, bones and the animations its layers play.
    fn puppet(&mut self, path: &str, list: &[Value], scale: [f32; 2], offset: [f32; 2], uv: [f32; 2]) -> Result<PuppetLayer, String> {
        let bytes = self.assets.read(path).map_err(|e| e.to_string())?.ok_or_else(|| format!("{path} not found"))?;
        let mut parsed = mdl::parse(&bytes.0).map_err(|e| e.to_string())?;
        if parsed.bones.is_empty() || parsed.meshes.len() != 1 {
            return Err(format!("{path}: can't read its bones"));
        }
        let mesh = parsed.meshes.remove(0);
        if mesh.offset(mdl::BLEND_INDICES).is_none() || mesh.offset(mdl::TEXCOORD).is_none() {
            return Err(format!("{path}: not a skinned mesh"));
        }
        let mut layers = Vec::new();
        for l in list {
            let id = l["animation"].as_u64();
            let animation = parsed.animations.iter().find(|a| Some(u64::from(a.id)) == id).cloned();
            if animation.is_none() {
                self.problem(format!("{path}: no animation {}", l["animation"]));
            }
            let number = |k: &str, d: f64| l[k].as_f64().unwrap_or(d) as f32;
            layers.push(AnimationLayer {
                animation,
                blend: number("blend", 1.0),
                rate: number("rate", 1.0),
                additive: l["additive"].as_bool() == Some(true),
                visible: l["visible"].as_bool() != Some(false),
                playing: true,
                rewinds: 0,
                time: 0.0,
            });
        }
        Ok(PuppetLayer { mesh, bones: parsed.bones, layers, scale, offset, uv, played_to: 0.0 })
    }

    /// The fonts for `content`: the object's, and fallbacks if it lacks
    /// some of the characters.
    fn fonts_for(&mut self, main: &ab_glyph::FontArc, content: &str) -> text::Fonts {
        use ab_glyph::Font;
        let mut list = vec![main.clone()];
        if content.chars().any(|c| !c.is_whitespace() && main.glyph_id(c).0 == 0) {
            let fallbacks = self.fallback_fonts.get_or_insert_with(|| text::fallbacks().into_iter().filter_map(|d| text::Fonts::parse(d.to_vec()).ok()).collect());
            list.extend(fallbacks.iter().cloned());
        }
        text::Fonts { list }
    }

    /// Draws a text object's picture into the texture cache, and the
    /// rectangle it covers, around the origin as its alignment says.
    fn draw_text(&mut self, name: &str, fonts: &text::Fonts, content: &str, style: &text::Style) -> [f32; 4] {
        let picture = text::draw(fonts, content, style);
        if let Some(dir) = std::env::var_os("WERENDER_DUMP")
            && let Some(img) = image::RgbaImage::from_raw(picture.width, picture.height, picture.pixels.clone())
        {
            let _ = img.save(std::path::Path::new(&dir).join(format!("text{name}.png")));
        }
        let texture = GpuTexture::rgba(&self.gl, picture.width, picture.height, &picture.pixels);
        self.textures.insert(name.to_owned(), Some(Arc::new(texture)));
        let (w, h) = (picture.width as f32, picture.height as f32);
        let left = match style.horizontal.as_str() {
            "left" => 0.0,
            "right" => -w,
            _ => -w / 2.0,
        };
        let bottom = match style.vertical.as_str() {
            "top" => -h,
            "bottom" => 0.0,
            _ => -h / 2.0,
        };
        [left, bottom, w, h]
    }

    /// A text object: its text drawn into a picture (`crate::text`), shown
    /// with Wallpaper Engine's font material, effects and all.
    fn build_text(&mut self, index: usize, object: &Object) -> Result<Option<Layer>, String> {
        let j = &object.json;
        let font_name = scene::plain(&j["font"]).as_str().unwrap_or("").to_owned();
        let font_data = if font_name.starts_with("systemfont_") {
            text::system_font(&font_name).and_then(|p| std::fs::read(p).ok())
        } else {
            self.assets.read(&font_name).map_err(|e| e.to_string())?.map(|(bytes, _)| bytes)
        };
        let font = text::Fonts::parse(font_data.ok_or_else(|| format!("font {font_name} not found"))?).map_err(|e| format!("font {font_name}: {e}"))?;
        let style = text::Style {
            pointsize: scene::number(&j["pointsize"]).unwrap_or(32.0) as f32,
            padding: scene::numbers(&j["padding"]).first().copied().unwrap_or(0.0) as f32,
            horizontal: scene::plain(&j["horizontalalign"]).as_str().unwrap_or("center").to_owned(),
            vertical: scene::plain(&j["verticalalign"]).as_str().unwrap_or("center").to_owned(),
            max_width: scene::boolean(j.get("limitwidth"), false).then(|| scene::number(&j["maxwidth"]).unwrap_or(500.0) as f32),
            max_rows: scene::boolean(j.get("limitrows"), false).then(|| scene::number(&j["maxrows"]).unwrap_or(1.0).max(1.0) as usize),
            ellipsis: scene::boolean(j.get("limituseellipsis"), false),
            size: None,
        };
        let content = scene::plain(&j["text"]).as_str().unwrap_or("").to_owned();
        let fonts = self.fonts_for(&font, &content);
        let name = format!("_text_{index}");
        let rect = self.draw_text(&name, &fonts, &content, &style);
        let [left, bottom, w, h] = rect;

        let mut passes = self.passes("materials/fonts/basefont.json", &[])?;
        for p in &mut passes {
            p.textures = vec![Some(name.clone())];
        }
        // An opaque background fills the picture, padding and all, in
        // `backgroundcolor` × `backgroundbrightness` and the layer's alpha:
        // Wallpaper Engine's `fontbackground` material (flat, translucent)
        // under the glyphs, since the font shader draws only those.
        if scene::boolean(j.get("opaquebackground"), false)
            && let Some(first) = passes.first()
        {
            let value = |key: &str| -> Vec<f64> {
                let v = &j[key];
                let bound = v["user"].as_str().and_then(|u| self.properties.get(u)).map(|b| scene::numbers(scene::plain(b)));
                bound.filter(|n| !n.is_empty()).unwrap_or_else(|| scene::numbers(scene::plain(v)))
            };
            let color = value("backgroundcolor");
            let brightness = value("backgroundbrightness").first().copied().unwrap_or(1.0) as f32;
            let [r, g, b] = if color.len() >= 3 { [color[0] as f32, color[1] as f32, color[2] as f32] } else { [0.0; 3] };
            let uniforms = vec![("g_Color".to_owned(), vec![r * brightness, g * brightness, b * brightness])];
            let mut background = self.passes("materials/fonts/fontbackground.json", &[]).unwrap_or_else(|_| {
                vec![Pass { shader: "flat".to_owned(), combos: BTreeMap::new(), textures: Vec::new(), constants: BTreeMap::new(), uniforms: Vec::new(), ..first.clone() }]
            });
            for pass in &mut background {
                pass.uniforms = uniforms.clone();
            }
            passes.splice(0..0, background);
        }
        let scripted = self.scripted;
        let mut effects = Vec::new();
        for (i, e) in object.effects.iter().enumerate().filter(|(_, e)| e.visible || scripted) {
            match self.build_effect(e) {
                Ok(effect) => effects.push(LayerEffect { index: i, ..effect }),
                Err(err) => self.problem(format!("{} effect {}: {err}", object.name, e.file)),
            }
        }
        Ok(Some(Layer {
            object: index,
            kind: LayerKind::Image,
            world: self.world(object, 0),
            rect,
            quad: Quad::rect(&self.gl, left, bottom, w, h, 1.0, 1.0),
            sheet: false,
            frames: Vec::new(),
            sheet_time: None,
            passes,
            effects,
            buffer_size: text_buffer_size(w, h),
            buffers: None,
            referenced: false,
            hidden: false,
            particles: None,
            blend_mode: 0,
            text: Some(Box::new(TextLayer { content, fonts: text::Fonts { list: vec![font] }, style, texture: name })),
            model: None,
            puppet: None,
        }))
    }

    fn build_particles(&mut self, index: usize, object: &Object, file: &str) -> Result<Option<Layer>, String> {
        let load = |assets: &Assets, file: &str| -> Option<particles::Definition> {
            assets.read_json(file).ok().flatten().map(|v| particles::Definition::parse(&v))
        };
        let definition = load(&self.assets, file).ok_or_else(|| format!("{file} not found"))?;
        let overrides = particles::Overrides::parse(object.json.get("instanceoverride"));
        let assets = &self.assets;
        let mut missing = Vec::new();
        let system = particles::System::new(definition, overrides, object.id as u64, &mut |f| {
            let d = load(assets, f);
            if d.is_none() {
                missing.push(f.to_owned());
            }
            d
        });
        for f in missing {
            self.problem(format!("{}: child particles {f} not found", object.name));
        }
        let mut draws = Vec::new();
        for sys in system.flatten() {
            let d = &sys.definition;
            for u in &d.unsupported {
                self.skip(format!("particle {u}"));
            }
            let Some(material) = &d.material else {
                draws.push(None);
                continue;
            };
            let mut passes = self.passes(material, &[])?;
            if passes.is_empty() {
                draws.push(None);
                continue;
            }
            let mut pass = passes.remove(0);
            let rope = matches!(d.renderer, ParticleRenderer::Rope { .. } | ParticleRenderer::RopeTrail { .. });
            if rope {
                // Materials name genericparticle; ropes draw with its rope twin.
                if pass.shader == "genericparticle" {
                    pass.shader = "genericropeparticle".into();
                }
                pass.combos.insert("THICKFORMAT".into(), 1);
                if matches!(d.renderer, ParticleRenderer::RopeTrail { .. }) {
                    pass.combos.insert("TRAILRENDERER".into(), 1);
                }
            }
            // Sprite sheets: the frame grid, from the texture.
            let texture = pass.textures.first().cloned().flatten().and_then(|t| self.texture(&t));
            let sheet = texture.as_ref().and_then(|t| {
                let a = t.animation.as_ref()?;
                let f = a.frames.first()?;
                let frames = a.frames.iter().filter(|g| g.image == f.image).count() as f32;
                (frames > 1.0).then(|| [f.width / t.width as f32, f.height / t.height as f32, frames, f.height / f.width.max(1.0)])
            });
            let mut trail = [0.0; 4];
            if let ParticleRenderer::SpriteTrail { length, min_length, max_length } = d.renderer {
                pass.combos.insert("TRAILRENDERER".into(), 1);
                pass.combos.insert("THICKFORMAT".into(), 1);
                trail = [length, max_length, min_length, 0.0];
            }
            if sheet.is_some() && !rope {
                pass.combos.insert("SPRITESHEET".into(), 1);
                pass.combos.insert("THICKFORMAT".into(), 1);
            }
            if rope {
                // No partly grown first segment, and never "still spawning".
                trail = [0.0, 0.0, 1.0, 0.0];
            }
            let layout = if rope { ROPE_LAYOUT } else { SPRITE_LAYOUT };
            draws.push(Some(ParticleDraw { pass, mesh: ParticleMesh::new(&self.gl, layout), sheet, trail, rope }));
        }
        let world = self.world(object, 0);
        Ok(Some(Layer {
            object: index,
            kind: LayerKind::Particles,
            world,
            rect: [0.0; 4],
            quad: Quad::rect(&self.gl, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0),
            sheet: false,
            frames: Vec::new(),
            sheet_time: None,
            passes: Vec::new(),
            effects: Vec::new(),
            buffer_size: [1, 1],
            buffers: None,
            referenced: false,
            hidden: false,
            particles: Some(Box::new(ParticleLayer { system, draws })),
            blend_mode: 0,
            text: None,
            model: None,
            puppet: None,
        }))
    }

    fn build_model(&mut self, index: usize, object: &Object, file: &str) -> Result<Layer, String> {
        let (bytes, _) = self.assets.read(file).map_err(|e| e.to_string())?.ok_or_else(|| format!("{file} not found"))?;
        let mdl = wescene::mdl::parse(&bytes).map_err(|e| format!("{file}: {e}"))?;
        let world = self.world(object, 0);
        let mut heights = [f32::INFINITY, f32::NEG_INFINITY];
        for mesh in &mdl.meshes {
            for v in mesh.vertices.chunks_exact(mesh.stride()) {
                let y = math::transform(&world, [v[0], v[1], v[2]])[1];
                heights = [heights[0].min(y), heights[1].max(y)];
            }
        }
        let mut meshes = Vec::new();
        for mesh in &mdl.meshes {
            let passes = self.passes(&mesh.material, &[])?;
            meshes.push((ModelMesh::new(&self.gl, mesh), passes));
        }
        // Opaque parts first, so blended ones (a car's windows) show what's
        // behind them.
        meshes.sort_by_key(|(_, passes)| passes.iter().any(|p| p.blending != Blending::Normal));
        Ok(Layer {
            object: index,
            kind: LayerKind::Model,
            world: self.world(object, 0),
            rect: [0.0; 4],
            quad: Quad::rect(&self.gl, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0),
            sheet: false,
            frames: Vec::new(),
            sheet_time: None,
            passes: Vec::new(),
            effects: Vec::new(),
            buffer_size: [1, 1],
            buffers: None,
            referenced: false,
            hidden: false,
            particles: None,
            blend_mode: 0,
            text: None,
            model: Some(Box::new(ModelLayer { meshes, heights })),
            puppet: None,
        })
    }

    /// Draws a model straight into the scene, with the depth buffer.
    fn draw_model(&mut self, layer: &mut Layer, projection: &Mat4, target: &Target, frame: FrameInfo) -> Result<(), String> {
        let Some(model) = layer.model.take() else { return Ok(()) };
        if layer.hidden {
            layer.model = Some(model);
            return Ok(());
        }
        let gl = self.gl.clone();
        let scene_buffers = self.scene_buffers();
        let mut result = Ok(());
        target.bind();
        for (mesh, passes) in &model.meshes {
            for pass in passes {
                let place = Placement {
                    quad: &layer.quad,
                    mesh: None,
                    solid: Some(mesh),
                    extra: &[],
                    model: layer.world,
                    view_projection: *projection,
                    screen: [target.width as f32, target.height as f32],
                    buffers: &scene_buffers,
                    fixed: &[],
                    sheet: false,
                    sheet_time: None,
                    reduction: 1.0,
                    effect: false,
                };
                unsafe {
                    let depth = pass.depth;
                    if depth.test { gl.enable(glow::DEPTH_TEST) } else { gl.disable(glow::DEPTH_TEST) }
                    gl.depth_func(glow::LEQUAL);
                    gl.depth_mask(depth.write);
                    if depth.cull { gl.enable(glow::CULL_FACE) } else { gl.disable(glow::CULL_FACE) }
                    gl.cull_face(glow::BACK);
                }
                if let Err(e) = self.draw_pass(layer.object, pass, &place, frame, None) {
                    result = Err(e);
                }
            }
        }
        unsafe {
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.depth_mask(true);
        }
        layer.model = Some(model);
        result
    }

    /// Simulates a particle layer up to this frame and draws it.
    fn draw_particles(&mut self, layer: &mut Layer, projection: &Mat4, target: &Target, frame: FrameInfo) -> Result<(), String> {
        let Some(mut pl) = layer.particles.take() else { return Ok(()) };
        // The pointer in the system's own space, for control points that
        // follow it.
        let pointer = self.pointer.known.then(|| {
            let [x, y] = self.pointer.canvas;
            math::transform(&math::inverse(&layer.world), [x, y, 0.0])
        });
        pl.system.set_pointer(pointer);
        pl.system.update(frame.time);
        let scene_buffers = self.scene_buffers();
        let mut result = Ok(());
        let systems = pl.system.flatten();
        for (sys, draw) in systems.iter().zip(pl.draws.iter_mut()) {
            let Some(draw) = draw else { continue };
            let frames = draw.sheet.map_or(1, |s| s[2] as u32);
            let mut vertices = Vec::with_capacity(sys.particles.len() * 4 * PARTICLE_FLOATS);
            if draw.rope {
                for rope in sys.ropes() {
                    rope_vertices(&rope, &mut vertices);
                }
            }
            for p in sys.particles.iter().filter(|_| !draw.rope) {
                if !(p.size > 0.0 && p.size < 10000.0) || p.alpha <= 0.0 || !p.position.iter().all(|c| c.is_finite()) {
                    continue;
                }
                let sheet = if draw.sheet.is_some() { sys.sheet_position(p, frames) } else { 0.0 };
                let [x, y, z] = p.position;
                let [rx, ry, rz] = p.rotation;
                let [vx, vy, vz] = p.velocity;
                let [r, g, b] = p.color;
                for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                    vertices.extend_from_slice(&[x, y, z, u, v, rz, p.size, rx, ry, vx, vy, vz, sheet, r, g, b, p.alpha.min(1.0)]);
                }
            }
            draw.mesh.upload(&vertices);
            // Sprites face the camera: in 3D scenes, the camera's axes.
            let (right, up, forward) = match self.three_d {
                true => self.camera_axes(),
                false => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            };
            let extra = [
                ("g_OrientationRight", right.to_vec()),
                ("g_OrientationUp", up.to_vec()),
                ("g_OrientationForward", forward.to_vec()),
                ("g_ViewRight", right.to_vec()),
                // The scene's camera eye is the editor's, often in the
                // canvas plane; trails need an eye in front of the canvas.
                // With a perspective camera, the real one.
                (
                    "g_EyePosition",
                    match (self.three_d, self.scene.general.perspective_fov) {
                        (true, _) => self.current_camera().0.eye.to_vec(),
                        (false, Some(_)) => self.eye().to_vec(),
                        (false, None) => vec![self.canvas[0] / 2.0, self.canvas[1] / 2.0, 100_000.0],
                    },
                ),
                ("g_ViewUp", up.to_vec()),
                ("g_RenderVar0", draw.trail.to_vec()),
                ("g_RenderVar1", draw.sheet.unwrap_or([1.0, 1.0, 1.0, 1.0]).to_vec()),
            ];
            let place = Placement {
                quad: &layer.quad,
                mesh: Some(&draw.mesh),
                solid: None,
                extra: &extra,
                model: layer.world,
                view_projection: *projection,
                screen: [target.width as f32, target.height as f32],
                buffers: &scene_buffers,
                fixed: &[],
                sheet: false,
                sheet_time: None,
                reduction: 1.0,
                effect: false,
            };
            if let Err(e) = self.draw_pass(layer.object, &draw.pass, &place, frame, None) {
                result = Err(e);
            }
        }
        drop(systems);
        layer.particles = Some(pl);
        result
    }

    fn build_effect(&mut self, effect: &scene::EffectUse) -> Result<LayerEffect, String> {
        let json = self.assets.read_json(&effect.file).map_err(|e| e.to_string())?.ok_or("not found")?;
        let parsed = Effect::parse(json);
        let mut steps = Vec::new();
        for (i, p) in parsed.passes.iter().enumerate() {
            if let Some(command) = &p.command {
                let (Some(source), Some(target)) = (p.source.clone(), p.target.clone()) else {
                    self.skip(format!("effect command {command} without buffers"));
                    continue;
                };
                let command = match command.as_str() {
                    "copy" => Command::Copy { source, target },
                    "swap" => Command::Swap { source, target },
                    other => {
                        self.skip(format!("effect command {other}"));
                        continue;
                    }
                };
                steps.push(Step { pass: None, command: Some(command), target: None, bind: Vec::new(), source_pass: i });
                continue;
            }
            let Some(material) = &p.material else { continue };
            let overrides: Vec<&PassOverride> = effect.passes.get(i).into_iter().collect();
            let mut passes = self.passes(material, &overrides)?;
            if passes.is_empty() {
                continue;
            }
            steps.push(Step { pass: Some(passes.remove(0)), command: None, target: p.target.clone(), bind: p.bind.clone(), source_pass: i });
        }
        Ok(LayerEffect { index: 0, visible: effect.visible, buffers: parsed.fbos.clone(), steps })
    }

    /// A pass's settings, with those its user properties feed.
    fn constants(&self, settings: &PassOverride) -> BTreeMap<String, Value> {
        let mut out = settings.constants.clone();
        for (property, key) in &settings.user_constants {
            if let Some(v) = self.properties.get(property) {
                out.insert(key.clone(), v.clone());
            }
        }
        out
    }

    /// A texture by the name materials use (`materials/<name>.tex`).
    fn texture(&mut self, name: &str) -> Option<Arc<GpuTexture>> {
        if let Some(t) = self.textures.get(name) {
            return t.clone();
        }
        let path = if name.ends_with(".tex") { name.to_owned() } else { format!("materials/{name}.tex") };
        let loaded = match self.assets.read(&path) {
            Ok(Some((bytes, _))) => match Texture::parse(&bytes).map_err(|e| e.to_string()).and_then(|t| GpuTexture::upload(&self.gl, &t)) {
                Ok(t) => Some(Arc::new(t)),
                Err(e) => {
                    self.problem(format!("{path}: {e}"));
                    None
                }
            },
            Ok(None) => {
                self.problem(format!("{path} not found"));
                None
            }
            Err(e) => {
                self.problem(format!("{path}: {e}"));
                None
            }
        };
        self.textures.insert(name.to_owned(), loaded.clone());
        loaded
    }

    /// Draws a frame into `target`.
    /// Lets the scene respond to what the system plays: once it's seen to
    /// use the audio spectrum, the output is recorded while frames are
    /// drawn (see [`crate::audio`]). Off unless asked for, so offscreen
    /// renders and support checks never record.
    pub fn listen_to_audio(&mut self) {
        self.listener.get_or_insert_with(crate::audio::Listener::new);
    }

    /// Responds to these samples (stereo, at [`crate::audio::RATE`]) as if
    /// the system were playing them over and over, instead of recording.
    pub fn play_test_audio(&mut self, frames: Vec<[f32; 2]>) {
        self.test_audio = Some(frames);
    }

    /// Draws an HDR scene as HDR: as Wallpaper Engine does with its "Ultra
    /// post-processing" option, which users turn on themselves. Without it
    /// (the default here and there) HDR scenes get the standard bloom,
    /// which their authors are asked to tune for that case.
    ///
    /// Experimental: the HDR bloom's maths is a guess, and with the usual
    /// settings it glows far more than Wallpaper Engine's previews (see
    /// [`Self::finish_hdr`]).
    pub fn use_hdr(&mut self) {
        if self.scene.general.hdr && !self.hdr {
            self.hdr = true;
            // All shaders see `HDR`, as in Wallpaper Engine: blend modes and
            // colour corrections then allow values over 1.
            self.programs = Programs::with_globals(BTreeMap::from([("HDR".to_owned(), 1)]));
        }
    }

    pub fn draw(&mut self, target: &Target, frame: FrameInfo) {
        self.clock = frame.time;
        self.update_pointer(target, frame);
        if self.uses.contains("audio response") {
            let frames = match (&self.test_audio, self.listener.as_mut()) {
                (Some(fixed), _) => Some(fixed.clone()),
                (None, Some(listener)) => Some(listener.frames()),
                (None, None) => None,
            };
            if let Some(frames) = frames {
                self.spectrum = self.analyzer.update(&frames, frame.frametime).clone();
            }
        }
        self.run_scripts(frame);
        self.lights = self.lights();
        self.draw_frame(target, frame);
        // The frame is opaque, whatever alpha opaque draws left in it (the
        // car shader writes 0.4): a compositor or PNG would show through.
        target.bind();
        unsafe {
            let gl = &self.gl;
            gl.color_mask(false, false, false, true);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.color_mask(true, true, true, true);
        }
    }

    fn draw_frame(&mut self, target: &Target, frame: FrameInfo) {
        if !self.hdr {
            self.draw_layers(target, frame);
            if self.scene.general.bloom
                && let Err(e) = self.bloom(target)
            {
                self.problem(format!("bloom: {e}"));
            }
            return;
        }
        // HDR: drawn in half floats, so brightness over 1 survives to the
        // bloom, then brought into the target's range.
        let high = match self.hdr_frame.take() {
            Some(t) if t.width == target.width && t.height == target.height => t,
            _ => Target::with_range(&self.gl, target.width, target.height, true),
        };
        self.draw_layers(&high, frame);
        if let Err(e) = self.finish_hdr(&high, target) {
            self.problem(format!("HDR bloom: {e}"));
        }
        self.hdr_frame = Some(high);
    }

    fn draw_layers(&mut self, target: &Target, frame: FrameInfo) {
        // Video textures move on to the frame for now.
        for texture in self.textures.values().flatten() {
            if let Err(e) = texture.play(frame.time, self.exact_video) {
                eprintln!("werender: {e}");
            }
        }
        let gl = self.gl.clone();
        for layer in &mut self.layers {
            if let Some(p) = &mut layer.puppet {
                p.advance(frame.time);
                layer.quad.update(&p.vertices());
            }
        }
        target.bind();
        let [r, g, b] = self.scene.general.clear_color;
        unsafe {
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(r, g, b, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        // Models draw with a depth buffer, attached to the target meanwhile.
        let models = self.layers.iter().any(|l| l.kind == LayerKind::Model);
        if models {
            if !self.depth.as_ref().is_some_and(|d| d.width == target.width && d.height == target.height) {
                self.depth = Some(DepthBuffer::new(&gl, target.width, target.height));
            }
            if let Some(depth) = &self.depth {
                depth.attach(true);
                unsafe {
                    gl.depth_mask(true);
                    gl.clear_depth_f32(1.0);
                    gl.clear(glow::DEPTH_BUFFER_BIT);
                }
            }
        }
        let projection = self.projection(target);
        let mut layers = std::mem::take(&mut self.layers);
        if models {
            self.draw_reflection(&mut layers, &projection, target, frame);
        }
        let order = self.draw_order(&layers);
        for &i in &order {
            let layer = &mut layers[i];
            // Hidden layers others read are drawn into their buffers only.
            if layer.hidden && (!layer.referenced || layer.kind == LayerKind::Particles) {
                continue;
            }
            let reads_scene = match layer.kind {
                LayerKind::Compose | LayerKind::Fullscreen => true,
                LayerKind::Image if self.composes_background(layer) => true,
                LayerKind::Image => layer.blend_mode != 0 || layer.passes.iter().any(|p| p.combos.contains_key("BLENDMODE")),
                LayerKind::Model => false,
                LayerKind::Particles => layer
                    .particles
                    .as_ref()
                    .is_some_and(|pl| pl.draws.iter().flatten().any(|d| d.pass.combos.get("REFRACT").is_some_and(|v| *v != 0))),
            };
            if reads_scene {
                self.copy_scene(target);
            }
            let projection = match self.parallax_offset(layer) {
                Some([x, y]) => math::mul(&projection, &math::translate(x, y, 0.0)),
                None => projection,
            };
            let drawn = if layer.kind == LayerKind::Particles {
                self.draw_particles(layer, &projection, target, frame)
            } else if layer.kind == LayerKind::Model {
                self.draw_model(layer, &projection, target, frame)
            } else {
                self.draw_layer(layer, &projection, target, frame)
            };
            if let Err(e) = drawn {
                let name = self.scene.objects[layer.object].name.clone();
                self.problem(format!("{name}: {e}"));
            }
        }
        self.layers = layers;
        if models && let Some(depth) = &self.depth {
            target.bind();
            depth.attach(false);
        }
    }

    /// `_rt_Reflection`, for models that mirror the scene (floors): the
    /// other models, mirrored in the horizontal plane through the first
    /// such model, at half size. Shaders read it at their own screen
    /// position.
    fn draw_reflection(&mut self, layers: &mut [Layer], projection: &Mat4, target: &Target, frame: FrameInfo) {
        let mirrors = |l: &Layer| l.model.as_ref().is_some_and(|m| m.meshes.iter().any(|(_, passes)| passes.iter().any(|p| p.textures.iter().flatten().any(|t| t == REFLECTION))));
        let Some(floor) = layers.iter().find(|l| !l.hidden && mirrors(l)) else { return };
        let height = floor.world[13];
        let (w, h) = ((target.width / 2).max(1), (target.height / 2).max(1));
        let (buffer, depth) = match self.reflection.take() {
            Some((t, d)) if t.width == w && t.height == h => (t, d),
            _ => (Target::with_range(&self.gl, w, h, self.hdr), DepthBuffer::new(&self.gl, w, h)),
        };
        let gl = self.gl.clone();
        buffer.bind();
        depth.attach(true);
        let [r, g, b] = self.scene.general.clear_color;
        unsafe {
            gl.viewport(0, 0, w as i32, h as i32);
            gl.depth_mask(true);
            gl.clear_color(r, g, b, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            // A mirror turns faces round.
            gl.front_face(glow::CW);
        }
        let mirror = math::mul(&math::translate(0.0, height, 0.0), &math::mul(&math::scale(1.0, -1.0, 1.0), &math::translate(0.0, -height, 0.0)));
        let view_projection = math::mul(projection, &mirror);
        // Not what lies flat on the mirror (a shadow under a car): it would
        // cover the reflection.
        let above = |l: &Layer| l.model.as_ref().is_some_and(|m| m.heights[1] > height + 0.01 * (m.heights[1] - m.heights[0]).max(1e-3));
        for layer in layers.iter_mut().filter(|l| l.kind == LayerKind::Model && !l.hidden && !mirrors(l) && above(l)) {
            if let Err(e) = self.draw_model(layer, &view_projection, &buffer, frame) {
                self.problem(format!("reflection: {e}"));
            }
        }
        unsafe {
            gl.front_face(glow::CCW);
        }
        buffer.bind();
        depth.attach(false);
        if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
            let _ = buffer.read().save(std::path::Path::new(&dir).join("reflection.png"));
        }
        target.bind();
        self.reflection = Some((buffer, depth));
    }

    /// The order to draw layers in: the scene's, except that blended
    /// models that write depth, next to each other, draw farthest first, so
    /// one in front blends over what's behind it (Neon Sunset's sun and
    /// mountains). Others (backgrounds that ignore depth, overlays) keep
    /// their place.
    fn draw_order(&self, layers: &[Layer]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..layers.len()).collect();
        if !self.three_d {
            return order;
        }
        let eye = self.current_camera().0.eye;
        let distance = |l: &Layer| {
            let w = &l.world;
            (0..3).map(|i| (w[12 + i] - eye[i]).powi(2)).sum::<f32>()
        };
        let sortable = |l: &Layer| {
            l.kind == LayerKind::Model
                && l.model.as_ref().is_some_and(|m| {
                    let mut passes = m.meshes.iter().flat_map(|(_, p)| p);
                    passes.clone().next().is_some() && passes.all(|p| p.blending != Blending::Normal && p.depth.write)
                })
        };
        let mut start = 0;
        while start < layers.len() {
            let mut end = start;
            while end < layers.len() && layers[end].kind == LayerKind::Model {
                end += 1;
            }
            if end == start {
                start += 1;
                continue;
            }
            let slots: Vec<usize> = (start..end).filter(|&i| sortable(&layers[i])).collect();
            let mut sorted = slots.clone();
            sorted.sort_by(|&a, &b| distance(&layers[b]).total_cmp(&distance(&layers[a])));
            for (slot, layer) in slots.into_iter().zip(sorted) {
                order[slot] = layer;
            }
            start = end;
        }
        order
    }

    /// Works out where the pointer is on the canvas, and moves the camera
    /// parallax on.
    fn update_pointer(&mut self, target: &Target, frame: FrameInfo) {
        let p = &mut self.pointer;
        p.last_uv = p.uv;
        p.down = frame.pointer_down;
        if !p.known {
            // Until the plugin says, the pointer rests in the middle.
            p.canvas = [self.canvas[0] / 2.0, self.canvas[1] / 2.0];
            p.screen = [target.width as f32 / 2.0, target.height as f32 / 2.0];
        }
        if let Some([sx, sy]) = frame.pointer {
            let g = &self.scene.general;
            let [x, y] = canvas_point(self.canvas, [target.width as f32, target.height as f32], g.zoom, [sx, sy]);
            let first = !p.known;
            p.known = true;
            p.canvas = [x, y];
            p.uv = [x / self.canvas[0], y / self.canvas[1]];
            p.screen = [sx * target.width as f32, sy * target.height as f32];
            if first {
                p.last_uv = p.uv;
            }
        }
        let (enabled, _, delay, influence) = self.parallax_settings();
        let goal = if enabled && self.pointer.known {
            let [u, v] = self.pointer.uv;
            [(u - 0.5) * influence, (v - 0.5) * influence]
        } else {
            [0.0; 2]
        };
        // Wallpaper Engine's docs call the delay a lag between the pointer
        // and the layers; here it's the time constant of an ease, in seconds.
        let ease = if delay > 0.0 { 1.0 - (-frame.frametime.max(0.0) / delay).exp() } else { 1.0 };
        let p = &mut self.pointer;
        for (axis, goal) in p.parallax.iter_mut().zip(goal) {
            *axis += (goal - *axis) * ease;
        }
    }

    /// Camera parallax: (on, amount, delay, mouse influence).
    fn parallax_settings(&self) -> (bool, f32, f32, f32) {
        let on = self.general_flag("cameraparallax");
        let number = |key: &str, default: f32| self.general_numbers(key).and_then(|v| v.first().copied()).map_or(default, |v| v as f32);
        (on, number("cameraparallaxamount", 0.5), number("cameraparallaxdelay", 0.1), number("cameraparallaxmouseinfluence", 0.5))
    }

    /// How far camera parallax moves a layer, in canvas units: its depth
    /// times the amount times the eased pointer, across the canvas width
    /// (linux-wallpaperengine's scale). Layers without a `parallaxDepth`
    /// have Wallpaper Engine's default, 1; particle systems move only with
    /// one of their own, and fullscreen layers not at all.
    fn parallax_offset(&self, layer: &Layer) -> Option<[f32; 2]> {
        let (on, amount, _, _) = self.parallax_settings();
        if !on || layer.kind == LayerKind::Fullscreen || self.pointer.parallax == [0.0; 2] {
            return None;
        }
        let json = &self.scene.objects[layer.object].json;
        let explicit = json.get("parallaxDepth").map(scene::numbers).filter(|v| v.len() >= 2);
        let [dx, dy] = match explicit {
            Some(v) => [v[0] as f32, v[1] as f32],
            None if layer.kind == LayerKind::Particles => return None,
            None => [1.0, 1.0],
        };
        let width = self.canvas[0];
        let [px, py] = self.pointer.parallax;
        Some([dx * amount * px * width, dy * amount * py * width])
    }

    /// The scene's visible point lights, as shaders get them: where (in
    /// world space), radius; colour times intensity, falloff exponent. At
    /// most [`wescene::shader::MAX_LIGHTS`]. Shadows aren't cast.
    fn lights(&self) -> Vec<[f32; 8]> {
        let mut out = Vec::new();
        for object in &self.scene.objects {
            let json = &object.json;
            if !matches!(object.kind, Kind::Light) || !matches!(json["light"].as_str(), Some("point" | "lpoint")) || !self.visible(object, 0) {
                continue;
            }
            let value = |key: &str| -> Vec<f64> {
                let v = &json[key];
                let bound = v["user"].as_str().and_then(|u| self.properties.get(u)).map(|b| scene::numbers(scene::plain(b)));
                bound.filter(|n| !n.is_empty()).unwrap_or_else(|| scene::numbers(scene::plain(v)))
            };
            let first = |key: &str, default: f32| value(key).first().map_or(default, |v| *v as f32);
            // User properties are bound as the scene loads, and scripts set it.
            let [r, g, b] = object.color;
            let intensity = first("intensity", 1.0);
            let [x, y, z] = math::transform(&self.world(object, 0), [0.0; 3]);
            out.push([x, y, z, first("radius", 1000.0), r * intensity, g * intensity, b * intensity, first("exponent", 1.0)]);
            if out.len() == wescene::shader::MAX_LIGHTS {
                break;
            }
        }
        out
    }

    /// A general on/off setting, with a user property bound to it applied.
    fn general_flag(&self, key: &str) -> bool {
        let v = &self.scene.json["general"][key];
        let truthy = |v: &Value| match v {
            Value::Bool(b) => *b,
            v => scene::number(v).is_some_and(|n| n != 0.0),
        };
        match v["user"].as_str().and_then(|u| self.properties.get(u)) {
            Some(bound) => truthy(scene::plain(bound)),
            None => truthy(scene::plain(v)),
        }
    }

    /// Camera shake now: how far the view is pushed (clip space) and how
    /// much it's enlarged so its edges stay out of sight. Wallpaper Engine
    /// doesn't document the settings; installed scenes use amplitudes of
    /// 0.01–1, speeds of 0.5–5 and roughness 0–1, in 2D and 3D scenes
    /// alike. So: up to `amplitude` % of the view's height, wandering
    /// smoothly about `speed` times a second, with `roughness` mixing in a
    /// wander four times faster.
    fn shake(&self, aspect: f32) -> Option<([f32; 2], f32)> {
        if !self.general_flag("camerashake") {
            return None;
        }
        let number = |key: &str, default: f32| self.general_numbers(key).and_then(|v| v.first().copied()).map_or(default, |v| v as f32);
        let amplitude = number("camerashakeamplitude", 0.5).clamp(0.0, 10.0) * 0.01;
        let roughness = number("camerashakeroughness", 1.0).clamp(0.0, 1.0);
        let speed = number("camerashakespeed", 3.0).max(0.0);
        let t = self.clock * speed;
        let wander = |seed: u32| {
            let slow = value_noise(t, seed);
            let fast = value_noise(t * 4.0, seed ^ 0x9e37);
            slow * (1.0 - 0.5 * roughness) + fast * 0.5 * roughness
        };
        // Clip space is 2 high; across, the same distance on screen.
        let y = 2.0 * amplitude * wander(1);
        let x = 2.0 * amplitude * wander(2) / aspect.max(0.01);
        Some(([x, y], 1.0 + 2.0 * amplitude))
    }

    /// A general setting, with a user property bound to it applied.
    fn general_numbers(&self, key: &str) -> Option<Vec<f64>> {
        if let Some(n) = self.scripts.as_ref().and_then(|s| s.general.get(key)) {
            return Some(n.clone());
        }
        let v = &self.scene.json["general"][key];
        if let Some(bound) = v["user"].as_str().and_then(|u| self.properties.get(u)) {
            let n = scene::numbers(bound);
            if !n.is_empty() {
                return Some(n);
            }
        }
        let n = scene::numbers(v);
        (!n.is_empty()).then_some(n)
    }

    /// The scene's bloom, as Wallpaper Engine does it without HDR, with its
    /// own shaders: the scene at a quarter size, keeping what's brighter
    /// than the threshold (times the strength and tint); blurred across at
    /// an eighth, then down; added back onto the scene (its `combine`).
    fn bloom(&mut self, target: &Target) -> Result<(), String> {
        let strength = self.general_numbers("bloomstrength").map_or(2.0, |v| v[0] as f32);
        let threshold = self.general_numbers("bloomthreshold").map_or(0.65, |v| v[0] as f32);
        let tint = self.general_numbers("bloomtint").filter(|v| v.len() >= 3).map_or([1.0; 3], |v| [v[0] as f32, v[1] as f32, v[2] as f32]);
        let (w, h) = (target.width, target.height);
        let sizes = [((w / 4).max(1), (h / 4).max(1)), ((w / 8).max(1), (h / 8).max(1)), ((w / 8).max(1), (h / 8).max(1))];
        if self.bloom_buffers.as_ref().is_none_or(|b| b.iter().zip(sizes).any(|(t, (bw, bh))| t.width != bw || t.height != bh)) {
            self.bloom_buffers = Some(sizes.map(|(bw, bh)| Target::new(&self.gl, bw, bh)));
        }
        self.copy_scene(target);
        let source = self.backbuffer.as_ref().ok_or("no copy of the scene")?.texture;
        let buffers = self.bloom_buffers.take().unwrap();
        // The shaders step by this many full-size texels.
        let texel = [1.0 / w as f32, 1.0 / h as f32];
        let result = (|| {
            self.post_pass(
                "downsample_quarter_bloom",
                source,
                &buffers[0],
                &[("g_TexelSize", &texel[..]), ("g_BloomStrength", &[strength]), ("g_BloomThreshold", &[threshold]), ("g_BloomTint", &tint)],
            )?;
            self.post_pass("downsample_eighth_blur_v", buffers[0].texture, &buffers[1], &[("g_TexelSize", &texel[..])])?;
            self.post_pass("blur_h_bloom", buffers[1].texture, &buffers[2], &[("g_TexelSize", &texel[..])])?;
            let program = self.composite.ok_or("no composite shader")?;
            target.bind();
            unsafe {
                let gl = &self.gl;
                gl.use_program(Some(program));
                if let Some(l) = gl.get_uniform_location(program, "mvp") {
                    gl.uniform_matrix_4_f32_slice(Some(&l), false, &IDENTITY);
                }
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(buffers[2].texture));
                if let Some(l) = gl.get_uniform_location(program, "tex") {
                    gl.uniform_1_i32(Some(&l), 0);
                }
                set_blending(gl, Blending::Additive);
            }
            self.full.draw();
            unsafe { set_blending(&self.gl, Blending::Normal) };
            Ok(())
        })();
        self.bloom_buffers = Some(buffers);
        result
    }

    /// An HDR scene's bloom and its trip into `target`, with Wallpaper
    /// Engine's shaders (`hdr_downsample`, `combine_hdr`). The order and
    /// sizes aren't documented; this is the usual pyramid they're made for:
    /// - the frame at half size, keeping what's over `bloomhdrthreshold`
    ///   (with a soft knee `bloomhdrfeather` wide), times the strength and
    ///   tint;
    /// - halved again `bloomhdriterations` times;
    /// - added back up level by level, each time times `bloomhdrscatter`;
    /// - added to the frame, which is then clamped to 0–1.
    ///
    /// With Wallpaper Engine's defaults (8 iterations, scatter 1.619) the
    /// levels compound: a frame's mean brightness grows ~90 times, and
    /// Razer Bedroom is a white haze. Wallpaper Engine must map scatter to
    /// something milder (perhaps 1/scatter, or weights that sum to 1);
    /// without a way to compare, that's left open.
    fn finish_hdr(&mut self, frame: &Target, target: &Target) -> Result<(), String> {
        let (w, h) = (frame.width, frame.height);
        if !self.scene.general.bloom {
            // The target's 8 bits clamp.
            let program = self.composite.ok_or("no composite shader")?;
            target.bind();
            unsafe {
                let gl = &self.gl;
                set_blending(gl, Blending::Normal);
                gl.use_program(Some(program));
                if let Some(l) = gl.get_uniform_location(program, "mvp") {
                    gl.uniform_matrix_4_f32_slice(Some(&l), false, &IDENTITY);
                }
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(frame.texture));
                if let Some(l) = gl.get_uniform_location(program, "tex") {
                    gl.uniform_1_i32(Some(&l), 0);
                }
            }
            self.full.draw();
            return Ok(());
        }
        let number = |s: &Self, key: &str, default: f32| s.general_numbers(key).map_or(default, |v| v[0] as f32);
        let strength = number(self, "bloomhdrstrength", 2.0);
        let threshold = number(self, "bloomhdrthreshold", 1.0);
        let feather = number(self, "bloomhdrfeather", 0.1).max(0.0);
        let scatter = number(self, "bloomhdrscatter", 1.0).max(0.0);
        let iterations = number(self, "bloomhdriterations", 8.0).clamp(1.0, 12.0) as u32;
        let tint = self.general_numbers("bloomtint").filter(|v| v.len() >= 3).map_or([1.0; 3], |v| [v[0] as f32, v[1] as f32, v[2] as f32]);
        let mut sizes = Vec::new();
        let (mut lw, mut lh) = (w, h);
        while sizes.len() < iterations as usize + 1 && lw.min(lh) >= 4 {
            (lw, lh) = (lw.div_ceil(2), lh.div_ceil(2));
            sizes.push((lw, lh));
        }
        if sizes.is_empty() {
            sizes.push((1, 1));
        }
        if self.hdr_levels.len() != sizes.len() || self.hdr_levels.iter().zip(&sizes).any(|(t, &(a, b))| t.width != a || t.height != b) {
            self.hdr_levels = sizes.iter().map(|&(a, b)| Target::with_range(&self.gl, a, b, true)).collect();
        }
        let levels = std::mem::take(&mut self.hdr_levels);
        // Four taps a texel apart around each pixel: a 4×4 box when halving.
        let taps = |t: &Target, scale: f32| {
            let (x, y) = (scale / t.width as f32, scale / t.height as f32);
            [-x, -y, x, y]
        };
        let knee = threshold * feather;
        let blend = [threshold, threshold - knee, 2.0 * knee, 0.25 / knee.max(1e-5)];
        let result = (|| {
            self.post(Post {
                shader: "hdr_downsample",
                combos: &[("BLOOM", 1)],
                textures: &[frame.texture],
                dest: &levels[0],
                uniforms: &[("g_RenderVar0", &taps(frame, 1.0)), ("g_BloomStrength", &[strength]), ("g_BloomBlendParams", &blend), ("g_BloomTint", &tint)],
                blending: Blending::Normal,
            })?;
            for i in 1..levels.len() {
                self.post(Post { shader: "hdr_downsample", combos: &[], textures: &[levels[i - 1].texture], dest: &levels[i], uniforms: &[("g_RenderVar0", &taps(&levels[i - 1], 1.0))], blending: Blending::Normal })?;
            }
            for i in (1..levels.len()).rev() {
                self.post(Post {
                    shader: "hdr_downsample",
                    combos: &[("UPSAMPLE", 1)],
                    textures: &[levels[i].texture],
                    dest: &levels[i - 1],
                    uniforms: &[("g_RenderVar0", &taps(&levels[i], 0.5)), ("g_BloomScatter", &[scatter])],
                    blending: Blending::Additive,
                })?;
            }
            let texel = [0.5 / levels[0].width as f32, 0.5 / levels[0].height as f32];
            self.post(Post {
                shader: "combine_hdr",
                combos: &[("LINEAR", 1)],
                textures: &[frame.texture, levels[0].texture],
                dest: target,
                uniforms: &[("g_TexelSize", &texel), ("g_RenderVar0", &[1.0, 0.0, 0.0, 0.0])],
                blending: Blending::Normal,
            })
        })();
        self.hdr_levels = levels;
        result
    }

    /// Draws one of Wallpaper Engine's own full-screen shaders (no
    /// material) from `source` into `dest`.
    fn post_pass(&mut self, shader: &str, source: glow::Texture, dest: &Target, uniforms: &[(&str, &[f32])]) -> Result<(), String> {
        self.post(Post { shader, combos: &[], textures: &[source], dest, uniforms, blending: Blending::Normal })
    }

    fn post(&mut self, p: Post) -> Result<(), String> {
        let Post { shader, combos, textures, dest, uniforms, blending } = p;
        let gl = self.gl.clone();
        let combos: BTreeMap<String, i64> = combos.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let program = self.programs.get(&gl, &self.assets, shader, &combos)?;
        dest.bind();
        unsafe {
            set_blending(&gl, blending);
            gl.use_program(Some(program.program));
            for (i, texture) in textures.iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                if let Some(l) = program.location(&gl, &format!("g_Texture{i}")) {
                    gl.uniform_1_i32(Some(&l), i as i32);
                }
            }
            gl.active_texture(glow::TEXTURE0);
            for (name, v) in uniforms {
                let Some(l) = program.location(&gl, name) else { continue };
                let ty = match v.len() {
                    1 => "float",
                    2 => "vec2",
                    3 => "vec3",
                    _ => "vec4",
                };
                set_uniform(&gl, &l, ty, v);
            }
        }
        self.full.draw();
        unsafe { set_blending(&gl, Blending::Normal) };
        if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
            let _ = dest.read().save(std::path::Path::new(&dir).join(format!("bloom-{shader}-{}x{}.png", dest.width, dest.height)));
        }
        Ok(())
    }

    /// One line per layer: what it is and how it's drawn, for debugging.
    pub fn describe(&self) -> Vec<String> {
        self.layers
            .iter()
            .map(|l| {
                let o = &self.scene.objects[l.object];
                let kind = match l.kind {
                    LayerKind::Image => "image",
                    LayerKind::Compose => "compose",
                    LayerKind::Fullscreen => "fullscreen",
                    LayerKind::Particles => "particles",
                    LayerKind::Model => "model",
                };
                let passes: Vec<String> = l
                    .passes
                    .iter()
                    .map(|p| format!("{}{:?}{:?}", p.shader, p.textures.iter().flatten().collect::<Vec<_>>(), p.combos))
                    .collect();
                let effects: Vec<String> = l.effects.iter().map(|e| e.steps.iter().filter_map(|s| s.pass.as_ref().map(|p| p.shader.clone())).collect::<Vec<_>>().join("+")).collect();
                if let Some(pl) = &l.particles {
                    let systems: Vec<String> = pl
                        .system
                        .flatten()
                        .iter()
                        .map(|s| {
                            let n = s.particles.len().max(1) as f32;
                            let size = s.particles.iter().map(|p| p.size).sum::<f32>() / n;
                            let alpha = s.particles.iter().map(|p| p.alpha).sum::<f32>() / n;
                            format!("{} alive (mean size {size:.1}, alpha {alpha:.2})", s.particles.len())
                        })
                        .collect();
                    return format!("#{} {:?} particles at {:?}: {}", o.id, o.name, o.origin, systems.join("; "));
                }
                format!(
                    "#{} {:?} {kind} {:.0}×{:.0} at {:?} alpha {} {} effects [{}]",
                    o.id,
                    o.name,
                    l.rect[2],
                    l.rect[3],
                    o.origin,
                    o.alpha,
                    passes.join(" "),
                    effects.join(", ")
                )
            })
            .collect()
    }

    /// Copies what's drawn so far into the backbuffer, as GL keeps it
    /// (bottom row first): shaders sample it at screen positions.
    /// Whether a layer's effects start from it laid over the scene behind
    /// it, rather than from it alone on a clear buffer.
    ///
    /// Only text layers with effects, in scenes of format version 3 or
    /// later, do. Other World's text runs edge_glow, which makes every
    /// pixel opaque: on a clear buffer that's a box, which Wallpaper
    /// Engine doesn't show. Its `effectcomposebackground` shader is what
    /// lays a layer over the scene inside an effect buffer. Which layers
    /// get it is a guess: doing it for older scenes' text too changes only
    /// Persona 4: Dance Chie!'s spinning clock (a turning patch of
    /// background), and nothing shows which is right there. See
    /// `docs/SCENE_RENDERER_LOG.md`.
    fn composes_background(&self, layer: &Layer) -> bool {
        layer.text.is_some()
            && layer.effects.iter().any(|e| e.visible)
            && self.scene.json["version"].as_u64().is_some_and(|v| v >= 3)
    }

    fn copy_scene(&mut self, target: &Target) {
        if self.backbuffer.as_ref().is_none_or(|b| b.width != target.width || b.height != target.height) {
            self.backbuffer = Some(Target::with_range(&self.gl, target.width, target.height, self.hdr));
        }
        let back = self.backbuffer.as_ref().unwrap();
        let (w, h) = (target.width as i32, target.height as i32);
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.framebuffer));
            self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(back.framebuffer));
            self.gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        }
        target.bind();
    }

    /// The scene-reading buffers, when there's a copy.
    fn scene_buffers(&self) -> HashMap<String, Bound> {
        let mut out = HashMap::new();
        if let Some(b) = &self.backbuffer {
            for name in ["_rt_FullFrameBuffer", "_rt_MipMappedFrameBuffer"] {
                out.insert(name.to_owned(), Bound::of_target(b));
            }
        }
        if let Some((b, _)) = &self.reflection {
            out.insert(REFLECTION.to_owned(), Bound::of_target(b));
        }
        out
    }

    /// The canvas fills the target, cropped to keep its shape (as a
    /// wallpaper fills a screen).
    fn projection(&self, target: &Target) -> Mat4 {
        let g = &self.scene.general;
        let p = match self.three_d {
            true => self.camera(target),
            false => projection(self.canvas, [target.width as f32, target.height as f32], g.zoom, g.perspective_fov, g.far),
        };
        match self.shake(target.width as f32 / target.height.max(1) as f32) {
            Some(([x, y], s)) => math::mul(&math::mul(&math::translate(x, y, 0.0), &math::scale(s, s, 1.0)), &p),
            None => p,
        }
    }

    /// A 3D scene's camera: `fov` is the vertical field of view in degrees.
    fn camera(&self, target: &Target) -> Mat4 {
        let g = &self.scene.general;
        let fov = self.general_numbers("fov").and_then(|n| n.first().copied()).unwrap_or(50.0) as f32;
        let aspect = target.width as f32 / target.height.max(1) as f32;
        let (c, zoom) = self.current_camera();
        let fov = fov / zoom.max(0.01);
        let near = g.near.max(1e-4);
        math::mul(&math::perspective(fov.clamp(1.0, 170.0).to_radians(), aspect, near, g.far.max(near * 2.0)), &math::look_at(c.eye, c.center, c.up))
    }

    /// A 3D scene's camera now, and its zoom.
    fn current_camera(&self) -> (scene::Camera, f32) {
        self.camera_path.at(self.clock).unwrap_or_else(|| (self.scene.camera.clone(), 1.0))
    }

    /// A 3D camera's right, up, and back (towards the viewer) directions.
    fn camera_axes(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let view = math::look_at(self.current_camera().0.eye, self.current_camera().0.center, self.current_camera().0.up);
        // The view matrix's rows (column-major storage).
        let row = |i: usize| [view[i], view[4 + i], view[8 + i]];
        (row(0), row(1), row(2))
    }

    fn eye(&self) -> [f32; 3] {
        eye(self.canvas, self.scene.general.perspective_fov.unwrap_or(50.0))
    }

    fn draw_layer(&mut self, layer: &mut Layer, projection: &Mat4, target: &Target, frame: FrameInfo) -> Result<(), String> {
        let screen = [target.width as f32, target.height as f32];
        let mut scene_buffers = self.scene_buffers();
        scene_buffers.extend(self.layer_buffers.clone());
        if !layer.effects.iter().any(|e| e.visible) && !layer.referenced {
            // A compose or fullscreen layer without effects would only copy
            // the scene onto itself. Scripted scenes build them anyway, in
            // case a script shows an effect.
            if matches!(layer.kind, LayerKind::Compose | LayerKind::Fullscreen) {
                return Ok(());
            }
            // Scripts hid every effect: the passes blend themselves.
            let blended: Vec<Pass>;
            let passes = if layer.blend_mode != 0 {
                blended = layer
                    .passes
                    .iter()
                    .map(|p| {
                        let mut p = p.clone();
                        p.combos.insert("BLENDMODE".into(), layer.blend_mode);
                        p
                    })
                    .collect();
                &blended
            } else {
                &layer.passes
            };
            for pass in passes {
                let place = Placement {
                    mesh: None,
                    solid: None,
                    extra: &[],
                    quad: &layer.quad,
                    model: layer.world,
                    view_projection: *projection,
                    screen,
                    buffers: &scene_buffers,
                    fixed: &[],
                    sheet: layer.sheet,
                    sheet_time: layer.sheet_time,
                    reduction: 1.0,
                    effect: false,
                };
                self.draw_pass(layer.object, pass, &place, frame, None)?;
            }
            return Ok(());
        }

        let [bw, bh] = match layer.kind {
            LayerKind::Fullscreen => [target.width, target.height],
            _ => layer.buffer_size,
        };
        if layer.buffers.as_ref().is_some_and(|b| b.a.width != bw || b.a.height != bh) {
            layer.buffers = None;
        }
        if layer.buffers.is_none() {
            let mut named = HashMap::new();
            for effect in &layer.effects {
                for fbo in &effect.buffers {
                    named.entry(fbo.name.clone()).or_insert_with(|| {
                        let (w, h) = fbo.size(bw, bh);
                        Target::with_range(&self.gl, w, h, self.hdr)
                    });
                }
            }
            let (quad, projection) = effect_quad(&self.gl, bw as f32, bh as f32);
            let high = self.hdr;
            let (a, b) = (Target::with_range(&self.gl, bw, bh, high), Target::with_range(&self.gl, bw, bh, high));
            layer.buffers = Some(Buffers { a, b, named, quad, projection });
        }
        let composes = self.composes_background(layer);
        let buffers = layer.buffers.as_mut().unwrap();
        let id = self.scene.objects[layer.object].id;
        let (name_a, name_b) = (format!("_rt_imageLayerComposite_{id}_a"), format!("_rt_imageLayerComposite_{id}_b"));

        // The layer itself, into A: its rectangle fills the buffer, top row first.
        buffers.a.bind();
        unsafe {
            self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        let [left, bottom, w, h] = layer.rect;
        let full = self.full.clone();
        // Image layers fill the buffer with their rectangle. Compose layers
        // fill it themselves (from texture coordinates) and need their
        // scene transform to find what's behind them; fullscreen layers
        // copy the screen as it is.
        let (quad, model, view_projection) = match layer.kind {
            LayerKind::Image | LayerKind::Particles | LayerKind::Model => {
                let fill = math::ortho(left, left + w, bottom + h, bottom, -10000.0, 10000.0);
                // The layer's own model matrix, undone in the projection:
                // the same picture, but shaders see world positions (lights
                // are in the world).
                let inverse = math::inverse(&layer.world);
                if inverse.iter().all(|v| v.is_finite()) {
                    (&layer.quad, layer.world, math::mul(&fill, &inverse))
                } else {
                    (&layer.quad, IDENTITY, fill)
                }
            }
            LayerKind::Compose => (&layer.quad, layer.world, *projection),
            LayerKind::Fullscreen => (&*full, IDENTITY, IDENTITY),
        };
        for (i, pass) in layer.passes.iter().enumerate() {
            let place = Placement {
                mesh: None,
                solid: None,
                extra: &[],
                quad,
                model,
                view_projection,
                screen: [bw as f32, bh as f32],
                buffers: &scene_buffers,
                fixed: &[],
                sheet: layer.sheet,
                sheet_time: layer.sheet_time,
                reduction: 1.0,
                effect: false,
            };
            // The first pass replaces; later ones blend as they say.
            self.draw_pass(layer.object, pass, &place, frame, (i == 0).then_some(Blending::Normal))?;
        }

        if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
            let _ = buffers.a.read().save(std::path::Path::new(&dir).join(format!("{}-base.png", layer.object)));
        }
        // Text with effects can work on itself laid over the scene behind
        // it (Wallpaper Engine's `effectcomposebackground`), so the effects
        // see an opaque picture: the scene, through the layer's rectangle,
        // under the text. See `composes_background`.
        let mut current_is_a = true;
        if composes {
            let compose = Pass {
                shader: "composelayer".to_owned(),
                combos: BTreeMap::new(),
                blending: Blending::Normal,
                textures: vec![Some("_rt_FullFrameBuffer".to_owned())],
                constants: BTreeMap::new(),
                depth: Depth { test: false, write: false, cull: false },
                uniforms: Vec::new(),
            };
            buffers.b.bind();
            let place = Placement {
                mesh: None,
                solid: None,
                extra: &[],
                quad: &layer.quad,
                model: layer.world,
                view_projection: *projection,
                screen: [bw as f32, bh as f32],
                buffers: &scene_buffers,
                fixed: &[],
                sheet: false,
                sheet_time: None,
                reduction: 1.0,
                effect: false,
            };
            self.draw_pass(layer.object, &compose, &place, frame, None)?;
            let program = self.composite.ok_or("no composite shader")?;
            unsafe {
                let gl = &self.gl;
                gl.use_program(Some(program));
                if let Some(l) = gl.get_uniform_location(program, "mvp") {
                    gl.uniform_matrix_4_f32_slice(Some(&l), false, &IDENTITY);
                }
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(buffers.a.texture));
                if let Some(l) = gl.get_uniform_location(program, "tex") {
                    gl.uniform_1_i32(Some(&l), 0);
                }
                set_blending(gl, Blending::Translucent);
            }
            full.draw();
            current_is_a = false;
            if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
                let _ = buffers.b.read().save(std::path::Path::new(&dir).join(format!("{}-composed.png", layer.object)));
            }
        }
        // Then each effect pass.
        for (effect_index, effect) in layer.effects.iter().enumerate() {
            if !effect.visible {
                continue;
            }
            for (step_index, step) in effect.steps.iter().enumerate() {
                match &step.command {
                    Some(Command::Swap { source, target }) => {
                        if let (Some(x), Some(y)) = (buffers.named.remove(source), buffers.named.remove(target)) {
                            buffers.named.insert(source.clone(), y);
                            buffers.named.insert(target.clone(), x);
                        } else {
                            self.skip(format!("buffer {source} or {target}"));
                        }
                        continue;
                    }
                    Some(Command::Copy { source, target }) => {
                        match (buffers.named.get(source), buffers.named.get(target)) {
                            (Some(x), Some(y)) => unsafe {
                                self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(x.framebuffer));
                                self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(y.framebuffer));
                                let (sw, sh, dw, dh) = (x.width as i32, x.height as i32, y.width as i32, y.height as i32);
                                self.gl.blit_framebuffer(0, 0, sw, sh, 0, 0, dw, dh, glow::COLOR_BUFFER_BIT, glow::LINEAR);
                            },
                            _ => self.skip(format!("buffer {source} or {target}")),
                        }
                        continue;
                    }
                    None => {}
                }
                let Some(pass) = &step.pass else { continue };
                let (current, other) = if current_is_a { (&buffers.a, &buffers.b) } else { (&buffers.b, &buffers.a) };
                let mut named: HashMap<String, Bound> =
                    buffers.named.iter().map(|(k, t)| (k.clone(), Bound::of_target(t))).collect();
                named.extend(scene_buffers.clone());
                named.insert(name_a.clone(), Bound::of_target(&buffers.a));
                named.insert(name_b.clone(), Bound::of_target(&buffers.b));
                named.insert("previous".into(), Bound::of_target(current));
                let mut fixed: Vec<(usize, Bound)> = Vec::new();
                for (name, slot) in &step.bind {
                    match named.get(name) {
                        Some(b) => fixed.push((*slot, *b)),
                        None => self.skip(format!("buffer {name}")),
                    }
                }
                if !fixed.iter().any(|(s, _)| *s == 0) && pass.textures.first().cloned().flatten().is_none() {
                    fixed.push((0, Bound::of_target(current)));
                }
                let dest = match &step.target {
                    Some(name) => match buffers.named.get(name) {
                        Some(t) => t,
                        None => {
                            self.skip(format!("buffer {name}"));
                            continue;
                        }
                    },
                    None => other,
                };
                // A pass mustn't read the buffer it draws into.
                if fixed.iter().any(|(_, b)| b.texture == dest.texture) {
                    self.skip("effect pass reading its own output");
                    continue;
                }
                dest.bind();
                let reduction = bw as f32 / dest.width as f32;
                // Most effect shaders place the quad with the matrix, and
                // some (skew, foliage sway) move its corners by pixels. A
                // few (godrays) pass a_Position straight through: those
                // get a quad already in clip space.
                // As compiled: some do either, by combo (blur_precise).
                let clip_space = self
                    .programs
                    .source(&self.assets, &pass.shader)
                    .is_ok_and(|s| writes_clip_space(&wescene::shader::active_lines(&s.vertex, &s.defines(&pass.combos))));
                let full = self.full.clone();
                let (quad, view_projection) = if clip_space { (&*full, IDENTITY) } else { (&buffers.quad, buffers.projection) };
                let place = Placement {
                    mesh: None,
                    solid: None,
                    extra: &[],
                    quad,
                    model: IDENTITY,
                    view_projection,
                    screen: [dest.width as f32, dest.height as f32],
                    buffers: &named,
                    fixed: &fixed,
                    sheet: false,
                    sheet_time: None,
                    reduction,
                    effect: true,
                };
                // A pass that won't compile leaves the result as it was, so
                // the layer still shows without that effect.
                if let Err(e) = self.draw_pass(layer.object, pass, &place, frame, None) {
                    self.problem(e);
                    continue;
                }
                // Debugging: WERENDER_DUMP=DIR saves what each pass drew.
                if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
                    let name = format!("{}-{effect_index}-{step_index}-{}.png", layer.object, pass.shader.replace('/', "_"));
                    let _ = dest.read().save(std::path::Path::new(&dir).join(name));
                }
                if step.target.is_none() {
                    current_is_a = !current_is_a;
                }
            }
        }

        // Others may read this layer's buffers.
        self.layer_buffers.insert(name_a.clone(), Bound::of_target(&buffers.a));
        self.layer_buffers.insert(name_b.clone(), Bound::of_target(&buffers.b));

        if layer.hidden {
            target.bind();
            return Ok(());
        }

        // The result, into the scene.
        let result = if current_is_a { &buffers.a } else { &buffers.b };
        target.bind();
        if layer.blend_mode != 0 {
            // Blended with what's behind by genericimage2, the result as
            // its texture (the layer's alpha and brightness are in it).
            let result = Bound::of_target(result);
            let pass = Pass {
                shader: "genericimage2".to_owned(),
                combos: BTreeMap::from([("BLENDMODE".to_owned(), layer.blend_mode)]),
                blending: Blending::Normal,
                textures: Vec::new(),
                constants: BTreeMap::new(),
                depth: Depth { test: false, write: false, cull: false },
                uniforms: vec![("g_Brightness".to_owned(), vec![1.0]), ("g_UserAlpha".to_owned(), vec![1.0]), ("g_Alpha".to_owned(), vec![1.0])],
            };
            let rect_quad = Quad::rect(&self.gl, left, bottom, w, h, 1.0, 1.0);
            let (quad, model) = match layer.kind {
                LayerKind::Fullscreen => (&*full, IDENTITY),
                _ => (&rect_quad, layer.world),
            };
            let view_projection = if layer.kind == LayerKind::Fullscreen { IDENTITY } else { *projection };
            let place = Placement {
                mesh: None,
                solid: None,
                extra: &[],
                quad,
                model,
                view_projection,
                screen,
                buffers: &scene_buffers,
                fixed: &[(0, result)],
                sheet: false,
                sheet_time: None,
                reduction: 1.0,
                effect: false,
            };
            return self.draw_pass(layer.object, &pass, &place, frame, None);
        }
        let program = self.composite.ok_or("no composite shader")?;
        let blending = layer.passes.first().map_or(Blending::Translucent, |p| match p.blending {
            Blending::Normal => Blending::Translucent,
            other => other,
        });
        let rect_quad = Quad::rect(&self.gl, left, bottom, w, h, 1.0, 1.0);
        let (composite_quad, mvp) = match layer.kind {
            LayerKind::Fullscreen => (&*full, IDENTITY),
            _ => (&rect_quad, math::mul(projection, &layer.world)),
        };
        unsafe {
            let gl = &self.gl;
            gl.use_program(Some(program));
            if let Some(l) = gl.get_uniform_location(program, "mvp") {
                gl.uniform_matrix_4_f32_slice(Some(&l), false, &mvp);
            }
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(result.texture));
            if let Some(l) = gl.get_uniform_location(program, "tex") {
                gl.uniform_1_i32(Some(&l), 0);
            }
            set_blending(gl, blending);
        }
        composite_quad.draw();
        Ok(())
    }

    /// Draws one pass of a material. `blending` overrides the pass's own.
    fn draw_pass(&mut self, object: usize, pass: &Pass, place: &Placement, frame: FrameInfo, blending: Option<Blending>) -> Result<(), String> {
        let gl = self.gl.clone();
        let object = self.scene.objects[object].clone();
        let source = self.programs.source(&self.assets, &pass.shader)?;

        // Textures by slot: bindings, else the pass's, else the shader's default.
        let mut bound: Vec<Option<Bound>> = Vec::new();
        let mut sheet_texture: Option<Arc<GpuTexture>> = None;
        let mut combos = pass.combos.clone();
        let mut slots: Vec<(usize, Option<&Uniform>)> =
            source.uniforms.iter().filter(|u| u.is_sampler()).filter_map(|u| Some((u.texture_slot()?, Some(u)))).collect();
        for (slot, _) in place.fixed {
            if !slots.iter().any(|(s, _)| s == slot) {
                slots.push((*slot, None));
            }
        }
        for (slot, uniform) in slots {
            let explicit = pass.textures.get(slot).cloned().flatten();
            let resolved = if let Some((_, b)) = place.fixed.iter().find(|(s, _)| *s == slot) {
                Some(*b)
            } else {
                let name = explicit.clone().or_else(|| uniform.and_then(|u| u.default.as_ref()).and_then(Value::as_str).map(str::to_owned));
                match name.as_deref() {
                    // Engine aliases (`_alias_lightCookie`): lights, not done yet.
                    Some(n) if n.starts_with("_alias_") => None,
                    Some(n) if n.starts_with("_rt_") => match place.buffers.get(n) {
                        Some(b) => Some(*b),
                        None => {
                            // Only worth noting when the shader uses it.
                            if explicit.is_some() {
                                self.skip(format!("buffer {}", generic_buffer_name(n)));
                            }
                            None
                        }
                    },
                    Some(n) => self.texture(n).map(|t| {
                        if slot == 0 && place.sheet {
                            sheet_texture = Some(t.clone());
                        }
                        // As the engine does: shaders convert one- and
                        // two-channel textures and decode DXT normal maps
                        // by this.
                        combos.insert(format!("TEX{slot}FORMAT"), t.format as i64);
                        Bound {
                            texture: t.images[0],
                            resolution: [t.width as f32, t.height as f32, t.image_width as f32, t.image_height as f32],
                        }
                    }),
                    None => None,
                }
            };
            if let Some(combo) = uniform.and_then(|u| u.combo.as_ref())
                && resolved.is_some()
                && (explicit.is_some() || place.fixed.iter().any(|(s, _)| *s == slot))
            {
                combos.entry(combo.clone()).or_insert(1);
            }
            if bound.len() <= slot {
                bound.resize(slot + 1, None);
            }
            bound[slot] = resolved;
        }
        // A sprite sheet: the frame for now, and its image.
        let sheet_frame = sheet_texture.as_ref().and_then(|t| t.frame_at(place.sheet_time.unwrap_or(frame.time)).map(|(i, f)| (i, *f, t.width, t.height)));
        if let (Some((image, ..)), Some(t)) = (&sheet_frame, &sheet_texture)
            && let Some(Some(b)) = bound.get_mut(0)
        {
            b.texture = t.images.get(*image).copied().unwrap_or(t.images[0]);
            combos.insert("SPRITESHEET".into(), 1);
        }

        let program = self.programs.get(&gl, &self.assets, &pass.shader, &combos)?;
        let uniforms_list: Vec<Uniform> = program.source.uniforms.clone();
        if program.uses_audio {
            self.uses.insert("audio response");
        }

        // Values, lowest priority first: annotation defaults, the pass's
        // settings, then the engine's.
        let mut values: HashMap<String, Vec<f32>> = HashMap::new();
        for u in &uniforms_list {
            if u.is_sampler() {
                continue;
            }
            if let Some(d) = &u.default {
                values.insert(u.name.clone(), scene::numbers(d).into_iter().map(|f| f as f32).collect());
            }
            // Scenes name a setting by its material key or, as the editor
            // writes it, by its label (`ui_editor_properties_...`). Case
            // counts: a material may have "Color" 0.8 (left by the editor)
            // beside "color" 1, and "Alpha" 0 alone means nothing.
            let label = u.annotation["label"].as_str();
            if let Some((_, v)) = pass.constants.iter().find(|(k, _)| u.material.as_deref() == Some(k.as_str()) || label == Some(k.as_str())) {
                values.insert(u.name.clone(), scene::numbers_at(v, frame.time as f64).into_iter().map(|f| f as f32).collect());
            }
        }
        let general = &self.scene.general;
        let [cr, cg, cb] = object.color;
        // In an effect, a material setting (`g_UserAlpha` is the opacity
        // effect's "alpha") keeps the effect's value.
        let own: HashSet<String> = if place.effect {
            uniforms_list.iter().filter(|u| u.material.is_some()).map(|u| u.name.clone()).collect()
        } else {
            HashSet::new()
        };
        let mut set = |name: &str, v: &[f32]| {
            if !own.contains(name) {
                values.insert(name.to_owned(), v.to_vec());
            }
        };
        set("g_Time", &[frame.time]);
        set("g_Frametime", &[frame.frametime]);
        set("g_Daytime", &[frame.daytime]);
        set("g_PointerPosition", &self.pointer.uv);
        set("g_PointerPositionLast", &self.pointer.last_uv);
        set("g_PointerState", &[0.0, 0.0, 0.0, 0.0]);
        let [px, py] = self.pointer.parallax;
        set("g_ParallaxPosition", &[0.5 + px, 0.5 + py]);
        set("g_Screen", &[place.screen[0], place.screen[1], place.screen[0] / place.screen[1]]);
        let eye = if self.three_d { self.current_camera().0.eye } else { self.scene.camera.eye };
        set("g_EyePosition", &eye);
        set("g_Brightness", &[object.brightness]);
        set("g_UserAlpha", &[object.alpha]);
        set("g_Alpha", &[object.alpha]);
        set("g_Color", &object.color);
        set("g_Color4", &[cr * object.brightness, cg * object.brightness, cb * object.brightness, object.alpha]);
        set("g_LightAmbientColor", &general.ambient_color);
        set("g_LightSkylightColor", &general.skylight_color);
        set("g_TextureReductionScale", &[place.reduction]);
        // One pixel of what's drawn into (models' screen-space shaders).
        set("g_TexelSize", &[1.0 / place.screen[0], 1.0 / place.screen[1]]);
        set("g_TexelSizeHalf", &[0.5 / place.screen[0], 0.5 / place.screen[1]]);
        set("g_Texture0Rotation", &[1.0, 0.0, 0.0, 1.0]);
        set("g_Texture0Translation", &[0.0, 0.0]);
        if let Some((_, f, w, h)) = sheet_frame {
            let (w, h) = (w as f32, h as f32);
            set("g_Texture0Rotation", &[f.width / w, f.width_y / h, f.height_x / w, f.height / h]);
            set("g_Texture0Translation", &[f.x / w, f.y / h]);
        }
        for (name, v) in place.extra {
            set(name, v);
        }
        for (name, v) in &pass.uniforms {
            set(name, v);
        }
        for (slot, b) in bound.iter().enumerate() {
            if let Some(b) = b {
                set(&format!("g_Texture{slot}Resolution"), &b.resolution);
                set(&format!("g_Texture{slot}Texel"), &[1.0 / b.resolution[0], 1.0 / b.resolution[1], b.resolution[0], b.resolution[1]]);
            }
        }

        let mvp = math::mul(&place.view_projection, &place.model);
        // Debugging: WERENDER_UNIFORMS=SHADER prints what that shader gets.
        if std::env::var("WERENDER_UNIFORMS").is_ok_and(|s| pass.shader.contains(s.as_str())) {
            eprintln!("{} {combos:?}", pass.shader);
            for (name, v) in &values {
                eprintln!("  {name} = {v:?}");
            }
        }
        let program = self.programs.get(&gl, &self.assets, &pass.shader, &combos)?;
        unsafe {
            gl.use_program(Some(program.program));
            for (name, m) in [
                ("g_ModelViewProjectionMatrix", mvp),
                ("g_ModelMatrix", place.model),
                ("g_ModelMatrixInverse", math::inverse(&place.model)),
                ("g_ViewProjectionMatrix", place.view_projection),
                ("g_AltModelMatrix", place.model),
                ("g_AltViewProjectionMatrix", place.view_projection),
                ("g_EffectModelViewProjectionMatrix", IDENTITY),
                ("g_EffectModelViewProjectionMatrixInverse", IDENTITY),
                ("g_EffectModelMatrix", IDENTITY),
                ("g_EffectTextureProjectionMatrix", IDENTITY),
                ("g_EffectTextureProjectionMatrixInverse", IDENTITY),
            ] {
                if let Some(l) = program.location(&gl, name) {
                    gl.uniform_matrix_4_f32_slice(Some(&l), false, &m);
                }
            }
            for name in ["g_NormalModelMatrix", "g_AltNormalModelMatrix"] {
                if let Some(l) = program.location(&gl, name) {
                    gl.uniform_matrix_3_f32_slice(Some(&l), false, &math::mat3(&place.model));
                }
            }
            for u in &uniforms_list {
                if u.is_sampler() || u.ty.starts_with("mat") {
                    continue;
                }
                let Some(v) = values.get(&u.name) else { continue };
                let Some(l) = program.location(&gl, &u.name) else { continue };
                set_uniform(&gl, &l, &u.ty, v);
            }
            // Engine values the shader declares without annotations.
            for (name, v) in &values {
                if uniforms_list.iter().any(|u| &u.name == name) {
                    continue;
                }
                if let Some(l) = program.location(&gl, name) {
                    let ty = match v.len() {
                        1 => "float",
                        2 => "vec2",
                        3 => "vec3",
                        _ => "vec4",
                    };
                    set_uniform(&gl, &l, ty, v);
                }
            }
            upload_lights(&gl, program, &self.lights);
            if program.uses_audio {
                for (channel, side) in ["Left", "Right"].iter().enumerate() {
                    for resolution in [16, 32, 64] {
                        if let Some(l) = program.location(&gl, &format!("g_AudioSpectrum{resolution}{side}")) {
                            gl.uniform_1_f32_slice(Some(&l), &self.spectrum.channel(channel, resolution));
                        }
                    }
                }
            }
            for slot in 0..bound.len().max(1) {
                let texture = bound.get(slot).copied().flatten().map_or(self.white.images[0], |b| b.texture);
                gl.active_texture(glow::TEXTURE0 + slot as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                if let Some(l) = program.location(&gl, &format!("g_Texture{slot}")) {
                    gl.uniform_1_i32(Some(&l), slot as i32);
                }
            }
            set_blending(&gl, blending.unwrap_or(pass.blending));
        }
        match (place.mesh, place.solid) {
            (Some(mesh), _) => mesh.draw(),
            (None, Some(solid)) => solid.draw(),
            (None, None) => place.quad.draw(),
        }
        Ok(())
    }
}

/// A rope's segments as quads in [`ROPE_LAYOUT`]. Each segment gets the
/// points either side of it, so the shader can bend its ends to the rope.
fn rope_vertices(rope: &[particles::RopePoint], out: &mut Vec<f32>) {
    let n = rope.len();
    if n < 2 {
        return;
    }
    for i in 0..n - 1 {
        let (a, b) = (&rope[i], &rope[i + 1]);
        let before = if i > 0 { rope[i - 1].position } else { a.position };
        let after = rope.get(i + 2).map_or(b.position, |p| p.position);
        // The shader's edge directions are cross(eye, end - C1) at the
        // start and cross(eye, C2 - start) at the end: with the points
        // either side, both follow the rope.
        let c2 = after;
        for (across, along) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            out.extend_from_slice(&[a.position[0], a.position[1], a.position[2], a.size]);
            out.extend_from_slice(&[b.position[0], b.position[1], b.position[2], n as f32]);
            out.extend_from_slice(&[before[0], before[1], before[2], i as f32]);
            out.extend_from_slice(&[c2[0], c2[1], c2[2], b.size]);
            out.extend_from_slice(&b.color);
            out.extend_from_slice(&[across, along]);
            out.extend_from_slice(&a.color);
        }
    }
    debug_assert_eq!(out.len() % (ROPE_FLOATS * 4), 0);
}

/// `_rt_imageLayerComposite_20_a` → `_rt_imageLayerComposite_*`, for reports.
fn generic_buffer_name(name: &str) -> String {
    match name.strip_prefix("_rt_imageLayerComposite_") {
        Some(_) => "_rt_imageLayerComposite_* (another layer's)".into(),
        None => name.to_owned(),
    }
}

/// Draws a texture with a transform; for finished layers.
fn composite_program(gl: &glow::Context) -> Result<glow::Program, String> {
    const VERT: &str = "#version 330 core\nuniform mat4 mvp;\nin vec3 a_Position;\nin vec2 a_TexCoord;\nout vec2 uv;\nvoid main() { uv = a_TexCoord; gl_Position = mvp * vec4(a_Position, 1.0); }\n";
    const FRAG: &str = "#version 330 core\nuniform sampler2D tex;\nin vec2 uv;\nout vec4 color;\nvoid main() { color = texture(tex, uv); }\n";
    unsafe {
        let program = gl.create_program()?;
        for (kind, src) in [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, FRAG)] {
            let s = gl.create_shader(kind)?;
            gl.shader_source(s, src);
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                return Err(gl.get_shader_info_log(s));
            }
            gl.attach_shader(program, s);
        }
        gl.bind_attrib_location(program, 0, "a_Position");
        gl.bind_attrib_location(program, 1, "a_TexCoord");
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        Ok(program)
    }
}

/// Where the quad's bottom-left corner sits relative to the object's
/// origin, for its alignment.
fn anchor(alignment: &str, w: f32, h: f32) -> (f32, f32) {
    let a = alignment.to_ascii_lowercase();
    let x = if a.contains("left") {
        0.0
    } else if a.contains("right") {
        -w
    } else {
        -w / 2.0
    };
    let y = if a.contains("top") {
        -h
    } else if a.contains("bottom") {
        0.0
    } else {
        -h / 2.0
    };
    (x, y)
}

/// A canvas for scenes that size it to the screen: the biggest image layer,
/// else 1920×1080.
fn auto_canvas(scene: &Scene) -> [f32; 2] {
    scene
        .objects
        .iter()
        .filter(|o| matches!(o.kind, Kind::Image { .. }))
        .filter_map(|o| o.size)
        .max_by(|a, b| (a[0] * a[1]).total_cmp(&(b[0] * b[1])))
        .unwrap_or([1920.0, 1080.0])
}

unsafe fn set_uniform(gl: &glow::Context, l: &glow::UniformLocation, ty: &str, v: &[f32]) {
    let get = |i: usize| v.get(i).copied().unwrap_or_else(|| v.first().copied().unwrap_or(0.0));
    unsafe {
        match ty {
            "float" => gl.uniform_1_f32(Some(l), get(0)),
            "vec2" => gl.uniform_2_f32(Some(l), get(0), get(1)),
            "vec3" => gl.uniform_3_f32(Some(l), get(0), get(1), get(2)),
            "vec4" => gl.uniform_4_f32(Some(l), get(0), get(1), get(2), get(3)),
            "int" | "bool" => gl.uniform_1_i32(Some(l), get(0) as i32),
            _ => {}
        }
    }
}

unsafe fn set_blending(gl: &glow::Context, blending: Blending) {
    unsafe {
        match blending {
            Blending::Normal => gl.disable(glow::BLEND),
            Blending::Translucent => {
                gl.enable(glow::BLEND);
                gl.blend_func_separate(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            }
            Blending::Additive => {
                gl.enable(glow::BLEND);
                gl.blend_func_separate(glow::SRC_ALPHA, glow::ONE, glow::ZERO, glow::ONE);
            }
            Blending::Premultiplied => {
                gl.enable(glow::BLEND);
                gl.blend_func_separate(glow::ONE, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            }
        }
    }
}

/// A scene's projection onto a target `size`: the canvas covers it,
/// cropped to its shape, and `zoom` narrows the view about the centre.
///
/// A 2D scene with `perspectiveoverridefov` gets a perspective camera
/// placed so that the canvas plane (z = 0) fills the view exactly as the
/// orthographic projection would: flat layers look the same, and what's in
/// front of or behind the canvas (particles moving in depth, layers at
/// another z) gets perspective. The scene's camera eye is where the
/// editor's view was left and isn't used: scenes with an off-centre eye
/// match their previews without it.
fn projection(canvas: [f32; 2], size: [f32; 2], zoom: f32, perspective_fov: Option<f32>, far: f32) -> Mat4 {
    let ([cw, ch], [tw, th]) = (canvas, size);
    let scale = (tw / cw).max(th / ch) * zoom.clamp(0.01, 100.0);
    let (vw, vh) = (tw / scale, th / scale);
    let (x0, y0) = ((cw - vw) / 2.0, (ch - vh) / 2.0);
    match perspective_fov {
        Some(fov) => {
            let [ex, ey, d] = eye(canvas, fov);
            let fov_y = 2.0 * ((vh / 2.0) / d).atan();
            math::mul(&math::perspective(fov_y, vw / vh, d * 0.001, d + far.max(10000.0)), &math::translate(-ex, -ey, -d))
        }
        None => math::ortho(x0, x0 + vw, y0, y0 + vh, -10000.0, 10000.0),
    }
}

/// The canvas point (canvas units, y up) under a point on a target of
/// `size`, given as 0–1 from the top left: the inverse of [`projection`]
/// on the canvas plane.
fn canvas_point(canvas: [f32; 2], size: [f32; 2], zoom: f32, at: [f32; 2]) -> [f32; 2] {
    let ([cw, ch], [tw, th]) = (canvas, size);
    let scale = (tw / cw).max(th / ch) * zoom.clamp(0.01, 100.0);
    let (vw, vh) = (tw / scale, th / scale);
    let (x0, y0) = ((cw - vw) / 2.0, (ch - vh) / 2.0);
    [x0 + at[0] * vw, y0 + (1.0 - at[1]) * vh]
}

/// Where a perspective 2D scene's camera is: over the canvas's centre, at
/// the distance where the vertical field of view (degrees) spans its height.
fn eye(canvas: [f32; 2], fov: f32) -> [f32; 3] {
    let [cw, ch] = canvas;
    [cw / 2.0, ch / 2.0, (ch / 2.0) / (fov.to_radians() / 2.0).tan()]
}

/// Whether a vertex shader passes its position straight through
/// (`gl_Position = vec4(a_Position, 1.0)`) rather than through a matrix:
/// such shaders expect a quad already in clip space. Some declare
/// `g_ModelViewProjectionMatrix` without using it.
fn writes_clip_space(vertex: &str) -> bool {
    let mut any = false;
    for line in vertex.lines() {
        let Some(rest) = line.trim().strip_prefix("gl_Position") else { continue };
        let Some(value) = rest.trim_start().strip_prefix('=') else { continue };
        any = true;
        if value.contains("mul(") || value.contains("Matrix") {
            return false;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::{value_noise, writes_clip_space};

    #[test]
    fn value_noise_is_smooth_and_bounded() {
        let mut previous = value_noise(0.0, 1);
        for i in 1..2000 {
            let v = value_noise(i as f32 * 0.01, 1);
            assert!((-1.0..=1.0).contains(&v));
            assert!((v - previous).abs() < 0.05, "jump at {i}");
            previous = v;
        }
        assert_ne!(value_noise(3.5, 1), value_noise(3.5, 2));
    }

    #[test]
    fn perspective_matches_ortho_on_the_canvas() {
        use crate::math::{Mat4, mul};
        let clip = |m: &Mat4, p: [f32; 3]| {
            let v = mul(m, &[p[0], p[1], p[2], 1.0, 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0.]);
            [v[0] / v[3], v[1] / v[3]]
        };
        for (size, zoom) in [([1920.0, 1080.0], 1.0), ([1080.0, 1920.0], 1.0), ([2560.0, 1080.0], 1.05)] {
            let flat = super::projection([3840.0, 2160.0], size, zoom, None, 10000.0);
            let deep = super::projection([3840.0, 2160.0], size, zoom, Some(95.0), 10000.0);
            for p in [[0.0, 0.0, 0.0], [3840.0, 2160.0, 0.0], [1000.0, 300.0, 0.0]] {
                let (a, b) = (clip(&flat, p), clip(&deep, p));
                assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4, "{p:?}: {a:?} vs {b:?}");
            }
            // In front of the canvas, things look bigger.
            let near = clip(&deep, [0.0, 0.0, 300.0]);
            assert!(near[0] < clip(&deep, [0.0, 0.0, 0.0])[0]);
        }
        // The pointer maps back onto the canvas through the same view.
        for (size, zoom) in [([1920.0, 1080.0], 1.0), ([1080.0, 1920.0], 1.2)] {
            let flat = super::projection([3840.0, 2160.0], size, zoom, None, 10000.0);
            for at in [[0.0, 0.0], [0.25, 0.75], [1.0, 1.0]] {
                let [x, y] = super::canvas_point([3840.0, 2160.0], size, zoom, at);
                let c = clip(&flat, [x, y, 0.0]);
                // Clip space is y up; `at` is from the top left.
                assert!((c[0] - (at[0] * 2.0 - 1.0)).abs() < 1e-4 && (c[1] - (1.0 - at[1] * 2.0)).abs() < 1e-4, "{at:?}: {c:?}");
            }
        }
        // Zoom narrows the view: the canvas corner moves off screen.
        let zoomed = super::projection([3840.0, 2160.0], [1920.0, 1080.0], 1.05, None, 10000.0);
        assert!(clip(&zoomed, [0.0, 0.0, 0.0])[0] < -1.0);
    }

    #[test]
    fn clip_space_shaders() {
        assert!(writes_clip_space("void main() {\n\tgl_Position = vec4(a_Position, 1.0);\n}"));
        // Declared, not used (godrays_cast).
        assert!(writes_clip_space("uniform mat4 g_ModelViewProjectionMatrix;\nvoid main() {\n gl_Position = vec4(a_Position, 1.0);\n}"));
        assert!(!writes_clip_space("void main() {\n gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);\n}"));
        // Either, by combo (blur_precise_gaussian): decided on the lines a
        // variant keeps.
        let both = "void main() {\n#if VERTICAL\n gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);\n#else\n gl_Position = vec4(a_Position, 1.0);\n#endif\n}";
        let with = |v: i64| wescene::shader::active_lines(both, &[("VERTICAL".to_owned(), v)].into());
        assert!(writes_clip_space(&with(0)));
        assert!(!writes_clip_space(&with(1)));
        assert!(!writes_clip_space("void main() {\n gl_Position = mul(worldPos, M_VP);\n}"));
        assert!(!writes_clip_space("void main() {}"));
    }
}
