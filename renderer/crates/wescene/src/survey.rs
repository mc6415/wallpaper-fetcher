//! What a scene uses, to decide what the renderer has to support first.
//!
//! Walks `scene.json` and everything it points at (models, materials,
//! effects, shaders, particles, textures) and records object kinds, effects,
//! shaders, texture formats, and features such as scripts or audio response.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::assets::Assets;
use crate::error::Result;
use crate::project::Project;
use crate::tex::Texture;

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub title: String,
    pub workshop_id: Option<String>,
    /// Why the scene couldn't be read at all.
    pub error: Option<String>,
    pub objects: BTreeMap<String, usize>,
    pub effects: BTreeSet<String>,
    pub shaders: BTreeSet<String>,
    pub features: BTreeSet<String>,
    /// e.g. "Rgba8888/Png" → count.
    pub textures: BTreeMap<String, usize>,
    /// Files the scene points at that are nowhere.
    pub missing: BTreeSet<String>,
    /// Files that exist but couldn't be read.
    pub problems: Vec<String>,
}

pub fn survey(project: &Project, assets: &Assets) -> Report {
    let mut report = Report { title: project.title.clone(), workshop_id: project.workshop_id.clone(), ..Default::default() };
    let mut walker = Walker { assets, report: &mut report, seen: BTreeSet::new() };
    if let Err(e) = walker.scene(&project.file) {
        walker.report.error = Some(e.to_string());
    }
    report
}

struct Walker<'a> {
    assets: &'a Assets,
    report: &'a mut Report,
    /// Files already looked at.
    seen: BTreeSet<String>,
}

impl Walker<'_> {
    fn feature(&mut self, name: &str) {
        self.report.features.insert(name.to_owned());
    }

    fn json(&mut self, path: &str) -> Option<Value> {
        match self.assets.read_json(path) {
            Ok(Some(v)) => Some(v),
            Ok(None) => {
                self.report.missing.insert(path.to_owned());
                None
            }
            Err(e) => {
                self.report.problems.push(format!("{path}: {e}"));
                None
            }
        }
    }

    fn scene(&mut self, file: &str) -> Result<()> {
        let file = if file.is_empty() { "scene.json" } else { file };
        let Some(scene) = self.assets.read_json(file)? else {
            return crate::error::format_error(format!("{file} not found"));
        };
        let general = &scene["general"];
        for (key, feature) in [
            ("cameraparallax", "camera parallax"),
            ("bloom", "bloom"),
            ("hdr", "HDR"),
            ("camerashake", "camera shake"),
            ("camerafade", "camera fade"),
        ] {
            if truthy(&general[key]) {
                self.feature(feature);
            }
        }
        if general["orthogonalprojection"].is_null() {
            self.feature("perspective camera");
        } else if general.get("perspectiveoverridefov").is_some_and(|v| !v.is_null()) {
            self.feature("2D perspective camera");
        }
        if general.get("zoom").and_then(crate::scene::number).is_some_and(|z| z != 1.0) {
            self.feature("camera zoom");
        }
        if general["orthogonalprojection"]["auto"].as_bool() == Some(true) {
            self.feature("auto-sized projection");
        }
        let (scripts, user) = count_links(&scene);
        if scripts > 0 {
            self.feature("SceneScript");
        }
        if user > 0 {
            self.feature("user properties");
        }
        for object in scene["objects"].as_array().into_iter().flatten() {
            self.object(object);
        }
        Ok(())
    }

    fn object(&mut self, o: &Value) {
        let kind = if let Some(model) = o["image"].as_str() {
            if model.starts_with("models/util/") {
                self.feature(&format!("util layer: {}", model.trim_start_matches("models/util/").trim_end_matches(".json")));
            }
            self.model(model);
            "image"
        } else if let Some(particle) = o["particle"].as_str() {
            self.particle(particle);
            if o.get("instanceoverride").is_some_and(|v| v.is_object()) {
                self.feature("particle overrides");
            }
            "particle"
        } else if o.get("text").is_some_and(|v| !v.is_null()) {
            "text"
        } else if o.get("sound").is_some_and(|v| !v.is_null()) {
            "sound"
        } else if o.get("light").is_some_and(|v| !v.is_null()) {
            "light"
        } else if let Some(model) = o["model"].as_str() {
            self.model(model);
            "3D model"
        } else {
            "group"
        };
        *self.report.objects.entry(kind.to_owned()).or_default() += 1;
        if o.get("animationlayers").is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            self.feature("puppet animation layers");
        }
        for effect in o["effects"].as_array().into_iter().flatten() {
            if let Some(file) = effect["file"].as_str() {
                self.effect(file);
            }
            for pass in effect["passes"].as_array().into_iter().flatten() {
                self.textures(&pass["textures"]);
            }
        }
    }

    fn model(&mut self, path: &str) {
        if !self.seen.insert(path.to_owned()) {
            return;
        }
        if path.ends_with(".mdl") {
            self.feature("3D mesh");
            if !self.assets.exists(path) {
                self.report.missing.insert(path.to_owned());
            }
            return;
        }
        let Some(model) = self.json(path) else { return };
        if let Some(puppet) = model["puppet"].as_str() {
            self.feature("puppet warp");
            if !self.assets.exists(puppet) {
                self.report.missing.insert(puppet.to_owned());
            }
        }
        if truthy(&model["fullscreen"]) {
            self.feature("fullscreen layer");
        }
        if truthy(&model["solidlayer"]) {
            self.feature("solid layer");
        }
        if let Some(material) = model["material"].as_str() {
            self.material(material);
        }
    }

    fn particle(&mut self, path: &str) {
        if !self.seen.insert(path.to_owned()) {
            return;
        }
        let Some(p) = self.json(path) else { return };
        if let Some(material) = p["material"].as_str() {
            self.material(material);
        }
        for child in p["children"].as_array().into_iter().flatten() {
            if let Some(name) = child["name"].as_str() {
                self.particle(name);
            }
        }
        if p["renderer"].as_array().into_iter().flatten().any(|r| r["name"].as_str().is_some_and(|n| n.contains("rope"))) {
            self.feature("rope particles");
        }
        if p.get("controlpoint").is_some_and(|v| !v.is_null()) {
            self.feature("particle control points");
        }
        let follows_pointer = |cp: &Value| cp["flags"].as_f64().is_some_and(|f| (f as u32) & 1 != 0);
        if p["controlpoint"].as_array().into_iter().flatten().any(follows_pointer) {
            self.feature("particles following the pointer");
        }
    }

    fn effect(&mut self, path: &str) {
        let name = path.trim_start_matches("effects/").trim_end_matches("/effect.json").to_owned();
        self.report.effects.insert(name);
        if !self.seen.insert(path.to_owned()) {
            return;
        }
        let Some(effect) = self.json(path) else { return };
        for pass in effect["passes"].as_array().into_iter().flatten() {
            if let Some(material) = pass["material"].as_str() {
                self.material(material);
            }
            if pass["command"].as_str().is_some() {
                self.feature("effect copy commands");
            }
        }
        if effect["fbos"].as_array().is_some_and(|f| !f.is_empty()) {
            self.feature("effect render targets");
        }
    }

    fn material(&mut self, path: &str) {
        if !self.seen.insert(path.to_owned()) {
            return;
        }
        let Some(material) = self.json(path) else { return };
        for pass in material["passes"].as_array().into_iter().flatten() {
            if let Some(shader) = pass["shader"].as_str() {
                self.shader(shader);
            }
            self.textures(&pass["textures"]);
        }
    }

    fn shader(&mut self, name: &str) {
        if !self.report.shaders.insert(name.to_owned()) {
            return;
        }
        for ext in ["vert", "frag", "geom"] {
            let path = format!("shaders/{name}.{ext}");
            match self.assets.read(&path) {
                Ok(Some((bytes, _))) => {
                    let source = String::from_utf8_lossy(&bytes);
                    if source.contains("g_AudioSpectrum") {
                        self.feature("audio response");
                    }
                    // Particles have a path without one, which is what we
                    // draw with.
                    if ext == "geom" && !matches!(name, "genericparticle" | "genericropeparticle") {
                        self.feature("geometry shaders");
                    }
                    if source.contains("g_PointerPosition") {
                        self.feature("mouse position");
                    }
                }
                Ok(None) if ext == "geom" => {}
                Ok(None) => {
                    self.report.missing.insert(path);
                }
                Err(e) => self.report.problems.push(format!("{path}: {e}")),
            }
        }
    }

    fn textures(&mut self, list: &Value) {
        for name in list.as_array().into_iter().flatten().filter_map(Value::as_str) {
            // Render targets (`_rt_...`) are made while drawing.
            if name.starts_with("_rt_") || name.is_empty() {
                continue;
            }
            let path = format!("materials/{name}.tex");
            if !self.seen.insert(path.clone()) {
                continue;
            }
            match self.assets.read(&path) {
                Ok(Some((bytes, _))) => match Texture::parse(&bytes) {
                    Ok(t) => {
                        let key = format!("{:?}/{:?}{}", t.format, t.encoding, if t.is_animated() { " animated" } else { "" });
                        *self.report.textures.entry(key).or_default() += 1;
                        if t.is_animated() {
                            self.feature("animated textures");
                        }
                    }
                    Err(e) => self.report.problems.push(format!("{path}: {e}")),
                },
                Ok(None) => {
                    self.report.missing.insert(path);
                }
                Err(e) => self.report.problems.push(format!("{path}: {e}")),
            }
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        // A user-linked or scripted value: {"user": ..., "value": ...}.
        Value::Object(o) => o.get("value").is_some_and(truthy),
        _ => false,
    }
}

/// How many values are driven by scripts (`{"script": ...}`) and by user
/// properties (`{"user": ...}`) anywhere in `v`.
fn count_links(v: &Value) -> (usize, usize) {
    match v {
        Value::Object(o) => {
            let mut counts = (
                o.get("script").is_some_and(Value::is_string) as usize,
                o.get("user").is_some_and(|u| u.is_string() || u.is_object()) as usize,
            );
            for child in o.values() {
                let (s, u) = count_links(child);
                counts = (counts.0 + s, counts.1 + u);
            }
            counts
        }
        Value::Array(a) => a.iter().map(count_links).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1)),
        _ => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkg::build;

    #[test]
    fn finds_what_a_scene_uses() {
        let dir = std::env::temp_dir().join(format!("wescene-survey-{}", std::process::id()));
        let shared = dir.join("assets");
        std::fs::create_dir_all(shared.join("shaders/effects")).unwrap();
        std::fs::write(shared.join("shaders/genericimage2.vert"), "void main() {}").unwrap();
        std::fs::write(shared.join("shaders/genericimage2.frag"), "uniform float g_AudioSpectrum16Left[16];").unwrap();
        std::fs::write(dir.join("project.json"), r#"{"title": "Test", "type": "scene", "file": "scene.json", "workshopid": 42}"#).unwrap();
        let scene = br#"{
            "general": {"cameraparallax": true, "orthogonalprojection": {"width": 1920, "height": 1080}},
            "objects": [
                {"image": "models/bg.json", "visible": {"user": "show", "value": true},
                 "effects": [{"file": "effects/shake/effect.json", "passes": [{"textures": [null, "masks/m"]}]}]},
                {"particle": "particles/snow.json"},
                {"text": {"value": "hi"}, "alpha": {"script": "export function update(v) { return v; }", "value": 1}},
                {"name": "folder"}
            ]
        }"#;
        let tex = crate::tex::build(0, 2, -1, &[(1, 1, &[1, 2, 3, 4])], false, &[]);
        let pkg = build("PKGV0019", &[
            ("scene.json", scene),
            ("models/bg.json", br#"{"material": "materials/bg.json", "puppet": "models/bg.mdl"}"#),
            ("materials/bg.json", br#"{"passes": [{"shader": "genericimage2", "textures": ["bg"]}]}"#),
            ("materials/bg.tex", &tex),
            ("effects/shake/effect.json", br#"{"passes": [{"material": "materials/effects/shake.json"}]}"#),
            ("particles/snow.json", br#"{"material": "materials/snow.json",}"#),
        ]);
        std::fs::write(dir.join("scene.pkg"), pkg).unwrap();

        let project = Project::load(&dir).unwrap();
        let package = crate::pkg::Package::open(project.package_path().unwrap()).unwrap();
        let report = survey(&project, &Assets::new(Some(package), &dir, Some(shared)));

        assert_eq!(report.error, None);
        assert_eq!(report.workshop_id.as_deref(), Some("42"));
        assert_eq!(
            report.objects,
            [("group", 1), ("image", 1), ("particle", 1), ("text", 1)].map(|(k, v)| (k.to_owned(), v)).into()
        );
        assert_eq!(report.effects, ["shake".to_owned()].into());
        assert_eq!(report.shaders, ["genericimage2".to_owned()].into());
        for f in ["camera parallax", "puppet warp", "audio response", "SceneScript", "user properties"] {
            assert!(report.features.contains(f), "{f}: {:?}", report.features);
        }
        assert_eq!(report.textures, [("Rgba8888/Raw".to_owned(), 1)].into());
        assert!(report.missing.contains("materials/effects/shake.json"));
        assert!(report.missing.contains("materials/masks/m.tex"));
        assert!(report.missing.contains("models/bg.mdl"));
        assert!(report.missing.contains("materials/snow.json"), "trailing comma is fine; its material isn't there");
    }
}
