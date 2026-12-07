//! Whether the renderer can draw a scene as Wallpaper Engine would, and if
//! not, why: what the app asks before choosing our renderer over Waywallen.
//!
//! Strict by design. A feature the renderer doesn't know it supports counts
//! against the scene, so a scene only comes to us when everything it uses is
//! handled. Three sources:
//! - the survey (`wescene::survey`): object kinds and features from the
//!   scene's files;
//! - the renderer's own problems from building the scene and drawing one
//!   small frame (shaders that don't compile, unsupported particle parts,
//!   missing files);
//! - the project itself (not a scene, can't be read).

use std::path::Path;


use wescene::assets::Assets;
use wescene::project::Project;
use wescene::scene::{self, Scene};

use crate::context::Context;
use crate::gpu::Target;
use crate::scene::{FrameInfo, SceneRenderer};

/// Survey features the renderer handles fully.
const SUPPORTED_FEATURES: &[&str] = &[
    "animated textures",
    // The renderer records what the system plays (`crate::audio`).
    "audio response",
    "auto-sized projection",
    "bloom",
    // The plugin passes the pointer on (`Message::Pointer`).
    "camera parallax",
    // Its scale is a guess (`SceneRenderer::shake`).
    "camera shake",
    "camera zoom",
    "effect copy commands",
    "effect render targets",
    "fullscreen layer",
    // `g_PointerPosition` in shaders.
    "mouse position",
    "particle control points",
    "particle overrides",
    "particles following the pointer",
    "rope particles",
    "solid layer",
    "user properties",
    // Perspective for 2D scenes (`SceneRenderer::projection`).
    "2D perspective camera",
    // 3D scenes: `.mdl` models (`wescene::mdl`) through the scene's camera
    // and its paths (`SceneRenderer::camera`).
    "3D mesh",
    "perspective camera",
    // Skinned on the CPU (`wescene::mdl::skin`); a puppet the renderer
    // can't read is reported when the scene is built. Per-bone opacity
    // curves aren't applied.
    "puppet animation layers",
];

/// Survey features the renderer lacks but a scene looks right without.
const HARMLESS_FEATURES: &[&str] = &[
    // A fade in from black when the scene loads; ours just appears.
    "camera fade",
    // HDR scenes are drawn as Wallpaper Engine draws them unless the user
    // picks "Ultra post-processing": with the standard bloom
    // (`SceneRenderer::use_hdr`).
    "HDR",
    // A puppet's mesh in its rest pose is the image itself; it moves only
    // through animation layers ("puppet animation layers").
    "puppet warp",
];

/// Survey features the renderer decides for itself, more precisely:
/// SceneScript: the renderer runs the scripts, and reports their errors and
/// the API they reach that it lacks (`crate::script`).
const RENDERER_DECIDES: &[&str] = &["SceneScript"];

/// Script errors that are a scene's own: Wallpaper Engine runs the same
/// code on the same layers and throws too, and nothing drawn depends on
/// what the script would have done. Each was checked by reading the scene's
/// code, so this is a list, not a rule: an error in general may come from
/// API we lack or answer differently, and still turns a scene away.
/// (Workshop id, the script's label, text in the error.)
const OWN_SCRIPT_ERRORS: &[(&str, &str, &str)] = &[
    // Other World: the music player's script collects the "player" layers
    // that are visible as the scene starts. Every one of them starts hidden
    // (with "Music Players" off, the default), so the list is empty and
    // `playerLayers[0].alpha`, the update's last use of it, throws each
    // frame. Before that point it only loops over the empty list, and the
    // layer it sits on is hidden too.
    ("3195058405", "playerplay/alpha", "cannot read property 'alpha' of undefined"),
];

/// Whether [problem] is one of [`OWN_SCRIPT_ERRORS`] for the project with
/// that Workshop id.
fn own_script_error(workshop_id: Option<&str>, problem: &str) -> bool {
    let Some(id) = workshop_id else { return false };
    OWN_SCRIPT_ERRORS.iter().any(|(scene, label, text)| {
        *scene == id && problem.starts_with(&format!("SceneScript error in {label} (")) && problem.contains(text)
    })
}

/// Object kinds the renderer draws (`group` objects only hold others), or
/// the plugin plays (`sound`, see `crate::sounds`). Lights: point lights
/// light the layers that ask for lighting; the renderer reports other
/// kinds.
const SUPPORTED_OBJECTS: &[&str] = &["image", "particle", "group", "sound", "text", "light", "3D model"];

#[derive(Debug, Clone, PartialEq)]
pub struct Support {
    pub title: String,
    /// Why it can't be drawn faithfully; empty when it can.
    pub reasons: Vec<String>,
    /// Its sound objects, for the app's per-item sound switch.
    pub sounds: usize,
}

impl Support {
    pub fn supported(&self) -> bool {
        self.reasons.is_empty()
    }

    pub fn to_json(&self, project: &str) -> serde_json::Value {
        serde_json::json!({
            "project": project,
            "title": self.title,
            "supported": self.supported(),
            "reasons": self.reasons,
            "sounds": self.sounds,
        })
    }
}

/// What the survey says the renderer lacks; the renderer isn't needed.
pub fn survey_reasons(report: &wescene::survey::Report) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Some(e) = &report.error {
        reasons.push(format!("can't read the scene: {e}"));
    }
    for (kind, count) in &report.objects {
        if !SUPPORTED_OBJECTS.contains(&kind.as_str()) {
            reasons.push(format!("{kind} objects ({count})"));
        }
    }
    for feature in &report.features {
        // Utility layers are image layers with a built-in model; whether
        // they draw right shows up in the renderer's problems.
        if feature.starts_with("util layer: ") {
            continue;
        }
        let f = feature.as_str();
        if !SUPPORTED_FEATURES.contains(&f) && !HARMLESS_FEATURES.contains(&f) && !RENDERER_DECIDES.contains(&f) {
            reasons.push(feature.clone());
        }
    }
    for file in &report.missing {
        reasons.push(format!("missing file {file}"));
    }
    reasons
}

/// Checks a project, drawing one small frame with `context`.
pub fn check(context: &Context, dir: &Path) -> Support {
    let project = match Project::load(dir) {
        Ok(p) => p,
        Err(e) => return Support { title: String::new(), reasons: vec![format!("can't read the project: {e}")], sounds: 0 },
    };
    let mut support = Support { title: project.title.clone(), reasons: Vec::new(), sounds: 0 };
    if project.kind != wescene::project::Kind::Scene {
        support.reasons.push(format!("not a scene ({:?})", project.kind));
        return support;
    }
    let assets = match Assets::for_project(&project) {
        Ok(a) => a,
        Err(e) => {
            support.reasons.push(format!("can't open its files: {e}"));
            return support;
        }
    };
    support.reasons = survey_reasons(&wescene::survey::survey(&project, &assets));
    let properties = scene::user_properties(&project.json);
    let scene = match Scene::load(&assets, &project.file).and_then(|s| s.with_user_properties(&properties)) {
        Ok(s) => s,
        Err(e) => {
            support.reasons.push(format!("can't load the scene: {e}"));
            return support;
        }
    };
    let mut renderer = SceneRenderer::new(context.gl.clone(), assets, scene, properties);
    let sounds = renderer.sounds();
    support.sounds = sounds.len();
    for sound in sounds {
        for file in &sound.files {
            if !matches!(renderer.assets.read(file), Ok(Some(_))) {
                support.reasons.push(format!("sound file {file} not found"));
            }
        }
    }
    let target = Target::new(&context.gl, 320, 180);
    renderer.draw(&target, FrameInfo::default());
    for reason in renderer.problems.iter().cloned() {
        if own_script_error(project.workshop_id.as_deref(), &reason) {
            continue;
        }
        if !support.reasons.contains(&reason) {
            support.reasons.push(reason);
        }
    }
    support
}

#[cfg(test)]
mod tests {
    use super::*;
    use wescene::survey::Report;

    #[test]
    fn only_listed_script_errors_count_as_a_scenes_own() {
        let error = "SceneScript error in playerplay/alpha (update): TypeError: cannot read property 'alpha' of undefined\n    at update (script19:86:21)";
        assert!(own_script_error(Some("3195058405"), error));
        assert!(!own_script_error(Some("123"), error), "another scene");
        assert!(!own_script_error(None, error));
        assert!(!own_script_error(Some("3195058405"), &error.replace("playerplay/alpha", "clock/text")), "another script");
        assert!(!own_script_error(Some("3195058405"), &error.replace("'alpha'", "'origin'")), "another error");
    }

    #[test]
    fn survey_reasons_are_strict() {
        let mut report = Report::default();
        report.objects.insert("image".into(), 3);
        report.objects.insert("sound".into(), 1);
        report.objects.insert("light".into(), 1);
        report.objects.insert("model".into(), 2);
        report.features.insert("animated textures".into());
        report.features.insert("util layer: composelayer".into());
        report.features.insert("bloom".into());
        report.features.insert("HDR".into());
        report.features.insert("something new".into());
        report.features.insert("camera fade".into());
        report.features.insert("audio response".into());
        // The renderer decides this one.
        report.features.insert("SceneScript".into());
        report.missing.insert("materials/x.json".into());
        assert_eq!(survey_reasons(&report), ["model objects (2)", "something new", "missing file materials/x.json"]);
        assert!(survey_reasons(&Report::default()).is_empty());
    }
}
