//! Finding a scene's files the way Wallpaper Engine does: the scene's
//! package first, then loose files in its folder, then Wallpaper Engine's
//! shared `assets` folder (built-in shaders, effects, materials). Built-in
//! effects keep their materials and shaders in their own folders
//! (`assets/effects/pulse/materials/...`), which count as part of it.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::pkg::{Package, normalize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Package,
    Folder,
    Shared,
}

#[derive(Debug)]
pub struct Assets {
    pub package: Option<Package>,
    pub folder: PathBuf,
    pub shared: Option<PathBuf>,
    /// `shared/effects/*` and `shared/presets/*`, searched after `shared`.
    effect_dirs: Vec<PathBuf>,
}

impl Assets {
    pub fn new(package: Option<Package>, folder: impl Into<PathBuf>, shared: Option<PathBuf>) -> Assets {
        // Effects and particle presets each live in their own folder, with
        // their materials and shaders, and scenes name them without it.
        let mut effect_dirs: Vec<PathBuf> = Vec::new();
        for group in ["effects", "presets"] {
            let mut dirs: Vec<PathBuf> = shared
                .as_ref()
                .and_then(|s| std::fs::read_dir(s.join(group)).ok())
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            effect_dirs.extend(dirs);
        }
        Assets { package, folder: folder.into(), shared, effect_dirs }
    }

    /// A project's files: its package, its folder, then the shared assets
    /// of the Wallpaper Engine install it belongs to.
    pub fn for_project(project: &crate::project::Project) -> Result<Assets> {
        let package = project.package_path().map(Package::open).transpose()?;
        Ok(Assets::new(package, &project.dir, project.default_assets_dir()))
    }

    fn shared_file(&self, path: &str) -> Option<PathBuf> {
        let shared = self.shared.as_ref()?;
        find_file(shared, path).or_else(|| self.effect_dirs.iter().find_map(|d| find_file(d, path)))
    }

    /// A file's bytes and where they came from, or None if it's nowhere.
    pub fn read(&self, path: &str) -> Result<Option<(Vec<u8>, Source)>> {
        let path = normalize(path);
        if let Some(pkg) = &self.package
            && let Some(bytes) = pkg.read(&path)?
        {
            return Ok(Some((bytes, Source::Package)));
        }
        if let Some(file) = find_file(&self.folder, &path) {
            return Ok(Some((std::fs::read(file)?, Source::Folder)));
        }
        if let Some(file) = self.shared_file(&path) {
            return Ok(Some((std::fs::read(file)?, Source::Shared)));
        }
        Ok(None)
    }

    pub fn read_json(&self, path: &str) -> Result<Option<serde_json::Value>> {
        match self.read(path)? {
            Some((bytes, _)) => Ok(Some(crate::json::parse(&bytes)?)),
            None => Ok(None),
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        let path = normalize(path);
        self.package.as_ref().is_some_and(|p| p.entry(&path).is_some())
            || find_file(&self.folder, &path).is_some()
            || self.shared_file(&path).is_some()
    }
}

/// `path` (lower-case, `/`) under `root`, matching case-insensitively the
/// way Windows does, since scenes are made there.
fn find_file(root: &Path, path: &str) -> Option<PathBuf> {
    let exact = root.join(path);
    if exact.is_file() {
        return Some(exact);
    }
    let mut dir = root.to_path_buf();
    for part in path.split('/') {
        let entry = std::fs::read_dir(&dir).ok()?.filter_map(|e| e.ok()).find(|e| {
            e.file_name().to_string_lossy().eq_ignore_ascii_case(part)
        })?;
        dir = entry.path();
    }
    dir.is_file().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_then_folder_then_shared() {
        let root = std::env::temp_dir().join(format!("wescene-assets-{}", std::process::id()));
        let (folder, shared) = (root.join("project"), root.join("assets"));
        std::fs::create_dir_all(folder.join("Materials")).unwrap();
        std::fs::create_dir_all(shared.join("shaders")).unwrap();
        std::fs::create_dir_all(shared.join("effects/pulse/materials/effects")).unwrap();
        std::fs::write(shared.join("effects/pulse/materials/effects/pulse.json"), b"effect's own").unwrap();
        std::fs::write(folder.join("Materials/Bg.json"), b"folder").unwrap();
        std::fs::write(folder.join("scene.json"), b"folder scene").unwrap();
        std::fs::write(shared.join("shaders/genericimage2.frag"), b"shared").unwrap();
        let pkg_path = folder.join("scene.pkg");
        std::fs::write(&pkg_path, crate::pkg::build("PKGV0019", &[("scene.json", b"packaged scene")])).unwrap();

        let assets = Assets::new(Some(Package::open(&pkg_path).unwrap()), &folder, Some(shared));
        let read = |p: &str| assets.read(p).unwrap().map(|(b, s)| (String::from_utf8(b).unwrap(), s));
        assert_eq!(read("scene.json"), Some(("packaged scene".into(), Source::Package)));
        assert_eq!(read("materials/bg.json"), Some(("folder".into(), Source::Folder)), "any case");
        assert_eq!(read("shaders/genericimage2.frag"), Some(("shared".into(), Source::Shared)));
        assert_eq!(read("materials/effects/pulse.json"), Some(("effect's own".into(), Source::Shared)));
        assert_eq!(read("nope"), None);
        assert!(assets.exists("SHADERS/genericimage2.frag"));
    }
}
