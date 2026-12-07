//! Wallpaper Engine projects: a folder with a `project.json`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Scene,
    Video,
    Web,
    Application,
    Other(String),
}

#[derive(Debug, Clone)]
pub struct Project {
    pub dir: PathBuf,
    pub title: String,
    pub kind: Kind,
    /// The entry file (`scene.json` for scenes).
    pub file: String,
    pub preview: Option<PathBuf>,
    pub workshop_id: Option<String>,
    pub json: Value,
}

impl Project {
    pub fn load(dir: impl AsRef<Path>) -> Result<Project> {
        let dir = dir.as_ref().to_path_buf();
        let json: Value = serde_json::from_slice(&std::fs::read(dir.join("project.json"))?)?;
        let text = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_owned);
        let kind = match text("type").unwrap_or_default().to_ascii_lowercase().as_str() {
            "scene" => Kind::Scene,
            "video" => Kind::Video,
            "web" => Kind::Web,
            "application" => Kind::Application,
            other => Kind::Other(other.to_owned()),
        };
        let workshop_id = match json.get("workshopid") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        Ok(Project {
            title: text("title").unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned()),
            file: text("file").unwrap_or_default(),
            preview: text("preview").map(|p| dir.join(p)),
            kind,
            workshop_id,
            dir,
            json,
        })
    }

    /// The scene package, if the project has one (`scene.pkg`, else any `.pkg`).
    pub fn package_path(&self) -> Option<PathBuf> {
        let preferred = self.dir.join("scene.pkg");
        if preferred.is_file() {
            return Some(preferred);
        }
        let mut pkgs: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pkg")))
            .collect();
        pkgs.sort();
        pkgs.into_iter().next()
    }

    /// Wallpaper Engine's shared `assets` folder: the one in the project's
    /// own Steam library (`steamapps/common/wallpaper_engine/assets`) or,
    /// when that library has no Wallpaper Engine (an item SteamCMD
    /// downloaded on its own), the one in the user's Steam libraries.
    pub fn default_assets_dir(&self) -> Option<PathBuf> {
        let own = self
            .dir
            .ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == "steamapps"))
            .map(|steamapps| steamapps.join(ASSETS));
        own.filter(|a| a.is_dir()).or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from)?;
            let data = std::env::var_os("XDG_DATA_HOME")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"));
            installed_assets_dir(&home, &data)
        })
    }
}

const ASSETS: &str = "common/wallpaper_engine/assets";

/// The `assets` folder of an installed Wallpaper Engine: one installed
/// through Steam (in any library of the usual Steam folders, native or
/// Flatpak, as their `libraryfolders.vdf` list them), else the one
/// Wallpaper Fetcher installed with SteamCMD in its data folder. `data` is
/// `$XDG_DATA_HOME`, or `~/.local/share`.
pub fn installed_assets_dir(home: &Path, data: &Path) -> Option<PathBuf> {
    let steams = [
        home.join(".steam/steam"),
        home.join(".steam/root"),
        data.join("Steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
    ];
    let mut libraries: Vec<PathBuf> = Vec::new();
    for steam in steams {
        let vdf = std::fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
        libraries.push(steam);
        libraries.extend(library_paths(&vdf));
    }
    let in_steam = libraries.into_iter().map(|l| l.join("steamapps").join(ASSETS)).find(|a| a.is_dir());
    in_steam.or_else(|| {
        // The app writes the marker once SteamCMD has finished installing.
        let steamcmd = data.join("dev.mcoombes.wallpaperfetcher/steamcmd");
        let assets = steamcmd.join("home/Steam/steamapps").join(ASSETS);
        (steamcmd.join("wallpaper_engine.installed").is_file() && assets.is_dir()).then_some(assets)
    })
}

/// The `"path"` entries of a `libraryfolders.vdf`.
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            // `"path"		"/mnt/games/SteamLibrary"`: the quoted words.
            let mut quoted = line.split('"').skip(1).step_by(2);
            if quoted.next()? != "path" {
                return None;
            }
            quoted.next().map(|p| PathBuf::from(p.replace("\\\\", "\\")))
        })
        .collect()
}

/// Every project directly inside each of `roots` (a Workshop content folder,
/// or Wallpaper Engine's `projects/defaultprojects`), by folder.
pub fn find(roots: &[PathBuf]) -> Vec<Result<Project>> {
    let mut dirs: Vec<PathBuf> = roots
        .iter()
        .flat_map(|root| std::fs::read_dir(root).into_iter().flatten())
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|d| d.join("project.json").is_file())
        .collect();
    dirs.sort();
    dirs.into_iter().map(Project::load).collect()
}

/// Where Wallpaper Engine keeps projects in the Steam library at `steam`
/// (`~/.steam/steam`): Workshop items and its own.
pub fn steam_roots(steam: &Path) -> Vec<PathBuf> {
    [
        "steamapps/workshop/content/431960",
        "steamapps/common/wallpaper_engine/projects/defaultprojects",
        "steamapps/common/wallpaper_engine/projects/myprojects",
    ]
    .iter()
    .map(|p| steam.join(p))
    .filter(|p| p.is_dir())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_installed_assets_for_a_project_outside_steam() {
        let home = std::env::temp_dir().join(format!("wescene-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let library = home.join("games/SteamLibrary");
        let assets = library.join("steamapps").join(ASSETS);
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::create_dir_all(home.join(".local/share/Steam/steamapps")).unwrap();
        std::fs::write(
            home.join(".local/share/Steam/steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t\t\"label\"\t\t\"\"\n\t}}\n}}\n",
                library.display()
            ),
        )
        .unwrap();
        let data = home.join(".local/share");
        assert_eq!(installed_assets_dir(&home, &data), Some(assets.clone()));
        let nowhere = home.join("nowhere");
        assert_eq!(installed_assets_dir(&nowhere, &nowhere.join("data")), None);

        // With none in Steam, the one the app installed, once it's finished.
        std::fs::remove_dir_all(&assets).unwrap();
        let steamcmd = data.join("dev.mcoombes.wallpaperfetcher/steamcmd");
        let ours = steamcmd.join("home/Steam/steamapps").join(ASSETS);
        std::fs::create_dir_all(&ours).unwrap();
        assert_eq!(installed_assets_dir(&home, &data), None);
        std::fs::write(steamcmd.join("wallpaper_engine.installed"), "").unwrap();
        assert_eq!(installed_assets_dir(&home, &data), Some(ours));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
