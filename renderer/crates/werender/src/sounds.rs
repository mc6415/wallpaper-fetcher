//! A scene's sound objects, for the wallpaper plugin to play.
//!
//! The renderer doesn't play sound itself: the plugin already has the
//! volume, mute and pause settings for videos, and QtMultimedia. The
//! renderer finds the sounds, copies their files out of `scene.pkg` into a
//! cache (the plugin can't read packages) and sends the list
//! ([`crate::protocol::Message::Sounds`]).
//!
//! Wallpaper Engine's modes: `loop` plays the files in order, over and
//! over; `random` the same, shuffled; `single` plays them once. A sound
//! that "starts silent" only plays when SceneScript starts it, so without
//! scripts it never plays and is left out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use wescene::assets::Assets;
use wescene::scene::{self, Kind, Scene};

#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    /// The sound layer's object id.
    pub id: i64,
    /// Whether it plays from the start.
    pub playing: bool,
    /// Paths within the project, in order.
    pub files: Vec<String>,
    /// 0–1.
    pub volume: f32,
    /// `loop`, `random` or `single`.
    pub mode: String,
}

/// The scene's sounds, whether each plays from the start, with the
/// project's user properties (`{"user": ..., "value": ...}` volumes)
/// applied. `started`: sounds that scripts started or stopped as the scene
/// started ([`crate::script::Scripts::sounds`]), by object id. Scripts may
/// start the others later.
pub fn sounds(scene: &Scene, properties: &BTreeMap<String, Value>, started: &BTreeMap<i64, bool>) -> Vec<Sound> {
    let mut out = Vec::new();
    for object in &scene.objects {
        if !matches!(object.kind, Kind::Sound) || !object.visible {
            continue;
        }
        let json = &object.json;
        let silent = json["startsilent"].as_bool() == Some(true);
        let playing = started.get(&object.id).copied().unwrap_or(!silent);
        let files: Vec<String> =
            json["sound"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
        if files.is_empty() {
            continue;
        }
        let volume = &json["volume"];
        let bound = volume["user"].as_str().and_then(|name| properties.get(name)).and_then(scene::number);
        let volume = bound.or_else(|| scene::number(volume)).unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        let mode = match json["playbackmode"].as_str() {
            Some(m @ ("random" | "single")) => m.to_owned(),
            _ => "loop".to_owned(),
        };
        out.push(Sound { id: object.id, playing, files, volume, mode });
    }
    out
}

/// Where a project's sound files are copied:
/// `$XDG_CACHE_HOME/wallpaper-fetcher/sounds/<hash of the project path>`.
pub fn cache_dir(project: &Path) -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    // FNV-1a: stable across builds, unlike the standard hasher.
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in project.as_os_str().as_encoded_bytes() {
        hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    cache.join("wallpaper-fetcher").join("sounds").join(format!("{hash:016x}"))
}

/// Each sound's files on disk, copied into `cache`: once, and again if
/// their size changes. Loose files are copied too, which keeps this simple
/// and costs a few megabytes.
pub fn extract(assets: &Assets, sounds: &[Sound], cache: &Path) -> Result<Vec<(Sound, Vec<PathBuf>)>, String> {
    let mut out = Vec::new();
    for sound in sounds {
        let mut paths = Vec::new();
        for file in &sound.files {
            let relative = Path::new(file);
            if relative.is_absolute() || relative.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                return Err(format!("sound file {file} is outside the project"));
            }
            let Some((bytes, _)) = assets.read(file).map_err(|e| e.to_string())? else {
                return Err(format!("sound file {file} not found"));
            };
            let target = cache.join(relative);
            let current = std::fs::metadata(&target).map(|m| m.len()).ok();
            if current != Some(bytes.len() as u64) {
                let parent = target.parent().unwrap_or(cache);
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                let temporary = target.with_extension(format!("new-{}", std::process::id()));
                std::fs::write(&temporary, &bytes).map_err(|e| format!("{}: {e}", temporary.display()))?;
                std::fs::rename(&temporary, &target).map_err(|e| format!("{}: {e}", target.display()))?;
            }
            paths.push(target);
        }
        out.push((sound.clone(), paths));
    }
    Ok(out)
}

/// What the plugin gets: `{"sounds": [{"files": [...], "volume": v, "mode": m}]}`.
///
/// Each sound is `playing`, `paused` or `stopped`, as `states` (from the
/// scripts) has it, else as it starts; `starts` counts the times scripts
/// started it from the beginning, so the plugin restarts it when that
/// grows.
pub fn to_json(sounds: &[(Sound, Vec<PathBuf>)], states: &BTreeMap<i64, crate::script::SoundState>) -> String {
    let list: Vec<Value> = sounds
        .iter()
        .map(|(s, paths)| {
            let (state, starts) = match states.get(&s.id) {
                Some(st) => (st.playback.name(), st.starts),
                None => (if s.playing { "playing" } else { "stopped" }, 0),
            };
            serde_json::json!({
                "id": s.id,
                "files": paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
                "volume": s.volume,
                "mode": s.mode,
                "state": state,
                "starts": starts,
            })
        })
        .collect();
    serde_json::json!({ "sounds": list }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_sounds_that_play_at_start() {
        let objects = json!([
            {"id": 1, "name": "rain", "sound": ["sounds/rain.ogg"], "playbackmode": "loop", "volume": 0.5, "startsilent": false},
            {"id": 2, "name": "music", "sound": ["sounds/a.mp3", "sounds/b.mp3"], "playbackmode": "random",
             "volume": {"user": "music_volume", "value": 0.3}},
            {"id": 3, "name": "click", "sound": ["sounds/click.wav"], "playbackmode": "single", "startsilent": true},
            {"id": 4, "name": "off", "sound": ["sounds/off.wav"], "visible": false},
            {"id": 5, "name": "image", "image": "models/x.json"},
        ]);
        let scene = Scene::parse(json!({"objects": objects})).unwrap();
        let properties = BTreeMap::from([("music_volume".to_owned(), json!(0.8))]);
        let rain = Sound { id: 1, playing: true, files: vec!["sounds/rain.ogg".into()], volume: 0.5, mode: "loop".into() };
        let music = Sound { id: 2, playing: true, files: vec!["sounds/a.mp3".into(), "sounds/b.mp3".into()], volume: 0.8, mode: "random".into() };
        let click = Sound { id: 3, playing: false, files: vec!["sounds/click.wav".into()], volume: 1.0, mode: "single".into() };
        assert_eq!(sounds(&scene, &properties, &BTreeMap::new()), [rain.clone(), music.clone(), click.clone()]);
        // Scripts stopped the rain and started the click as the scene started.
        let started = sounds(&scene, &properties, &BTreeMap::from([(1, false), (3, true)]));
        assert_eq!(started.iter().map(|s| (s.id, s.playing)).collect::<Vec<_>>(), [(1, false), (2, true), (3, true)]);
        // For the plugin: as they start, then as scripts leave them.
        use crate::script::{Playback, SoundState};
        let files = vec![(rain, vec![PathBuf::from("/c/rain.ogg")]), (click, vec![PathBuf::from("/c/click.wav")])];
        let states = |j: String| -> Vec<(String, u64)> {
            let v: Value = serde_json::from_str(&j).unwrap();
            v["sounds"].as_array().unwrap().iter().map(|s| (s["state"].as_str().unwrap().to_owned(), s["starts"].as_u64().unwrap())).collect()
        };
        assert_eq!(states(to_json(&files, &BTreeMap::new())), [("playing".into(), 0), ("stopped".into(), 0)]);
        let later = BTreeMap::from([(3, SoundState { playback: Playback::Playing, starts: 2 })]);
        assert_eq!(states(to_json(&files, &later)), [("playing".into(), 0), ("playing".into(), 2)]);
    }

    #[test]
    fn cache_dirs_differ_by_project() {
        assert_ne!(cache_dir(Path::new("/a")), cache_dir(Path::new("/b")));
        assert_eq!(cache_dir(Path::new("/a")), cache_dir(Path::new("/a")));
    }
}
