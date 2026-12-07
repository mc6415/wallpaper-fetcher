//! wescene: look inside Wallpaper Engine scenes.
//!
//!   wescene survey [--json] [--steam DIR] [PROJECT_DIR...]
//!       What the installed scenes use, to decide what to build first.
//!   wescene ls PACKAGE
//!   wescene extract PROJECT_DIR FILE OUT
//!       A file from a scene (looked up like Wallpaper Engine does); a .tex
//!       comes out as a PNG of its first image.
//!   wescene mdl FILE...
//!       What a 3D model (`.mdl`) holds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use wescene::assets::Assets;
use wescene::pkg::Package;
use wescene::project::{self, Kind, Project};
use wescene::survey::{Report, survey};
use wescene::tex::Texture;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("survey") => run_survey(&args[1..]),
        Some("ls") if args.len() == 2 => list(Path::new(&args[1])),
        Some("extract") if args.len() == 4 => extract(Path::new(&args[1]), &args[2], Path::new(&args[3])),
        Some("mdl") if args.len() > 1 => models(&args[1..]),
        _ => {
            eprintln!("usage: wescene survey [--json] [--steam DIR] [PROJECT_DIR...]\n       wescene ls PACKAGE\n       wescene extract PROJECT_DIR FILE OUT\n       wescene mdl FILE...");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wescene: {e}");
            ExitCode::FAILURE
        }
    }
}

fn models(files: &[String]) -> wescene::Result<()> {
    for f in files {
        match wescene::mdl::parse(&std::fs::read(f)?) {
            Ok(m) => {
                println!("{f}: version {}", m.version);
                for mesh in &m.meshes {
                    println!("  {} flags {} vertices {} triangles {}", mesh.material, mesh.flags, mesh.vertices.len() / mesh.stride(), mesh.indices.len() / 3);
                }
                if !m.bones.is_empty() {
                    let moved = m.bones.iter().filter(|b| b.bind != b.local).count();
                    println!("  {} bones ({moved} bound apart from their rest pose)", m.bones.len());
                }
                for a in &m.animations {
                    println!("  animation {} {:?}: {:?}, {} frames at {} fps", a.id, a.name, a.mode, a.frames, a.fps);
                }
            }
            Err(e) => println!("{f}: {e}"),
        }
    }
    Ok(())
}

fn assets_for(project: &Project) -> wescene::Result<Assets> {
    let package = project.package_path().map(Package::open).transpose()?;
    Ok(Assets::new(package, &project.dir, project.default_assets_dir()))
}

fn run_survey(args: &[String]) -> wescene::Result<()> {
    let mut as_json = false;
    let mut steam = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".steam/steam"));
    let mut dirs = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => as_json = true,
            "--steam" => steam = it.next().map(PathBuf::from),
            dir => dirs.push(PathBuf::from(dir)),
        }
    }
    let projects: Vec<wescene::Result<Project>> = if dirs.is_empty() {
        project::find(&steam.map(|s| project::steam_roots(&s)).unwrap_or_default())
    } else {
        dirs.iter().map(Project::load).collect()
    };

    let mut reports = Vec::new();
    for p in projects {
        match p {
            Ok(p) if p.kind == Kind::Scene => {
                let report = match assets_for(&p) {
                    Ok(assets) => survey(&p, &assets),
                    Err(e) => Report { title: p.title.clone(), error: Some(e.to_string()), ..Default::default() },
                };
                reports.push(report);
            }
            Ok(_) => {}
            Err(e) => eprintln!("skipping a project: {e}"),
        }
    }
    if as_json {
        println!("{}", serde_json::to_string_pretty(&Value::Array(reports.iter().map(report_json).collect()))?);
    } else {
        print_summary(&reports);
    }
    Ok(())
}

fn report_json(r: &Report) -> Value {
    json!({
        "title": r.title, "workshop_id": r.workshop_id, "error": r.error,
        "objects": r.objects, "effects": r.effects, "shaders": r.shaders, "features": r.features,
        "textures": r.textures, "missing": r.missing, "problems": r.problems,
    })
}

fn print_summary(reports: &[Report]) {
    let n = reports.len();
    let failed: Vec<&Report> = reports.iter().filter(|r| r.error.is_some()).collect();
    println!("{n} scenes, {} read", n - failed.len());
    for r in &failed {
        println!("  could not read {}: {}", r.title, r.error.as_deref().unwrap_or_default());
    }

    let mut objects = BTreeMap::<&str, (usize, usize)>::new();
    let mut features = BTreeMap::<&str, usize>::new();
    let mut effects = BTreeMap::<&str, usize>::new();
    let mut shaders = BTreeMap::<&str, usize>::new();
    let mut textures = BTreeMap::<&str, usize>::new();
    let mut missing = BTreeMap::<&str, usize>::new();
    for r in reports {
        for (k, v) in &r.objects {
            let e = objects.entry(k).or_default();
            e.0 += v;
            e.1 += 1;
        }
        for f in &r.features {
            *features.entry(f).or_default() += 1;
        }
        for f in &r.effects {
            *effects.entry(f).or_default() += 1;
        }
        for s in &r.shaders {
            *shaders.entry(s).or_default() += 1;
        }
        for (t, c) in &r.textures {
            *textures.entry(t).or_default() += c;
        }
        for m in &r.missing {
            *missing.entry(m).or_default() += 1;
        }
    }
    let pct = |c: usize| (c * 100).checked_div(n).unwrap_or(0);

    println!("\nObjects (total, in how many scenes):");
    for (k, (total, scenes)) in &objects {
        println!("  {k:<12} {total:>5}  {scenes:>3} scenes ({}%)", pct(*scenes));
    }
    println!("\nFeatures (scenes using them):");
    for (k, c) in sorted(&features, usize::MAX) {
        println!("  {c:>3} ({:>3}%)  {k}", pct(c));
    }
    println!("\nEffects ({} kinds; scenes using each):", effects.len());
    for (k, c) in sorted(&effects, 40) {
        println!("  {c:>3}  {k}");
    }
    println!("\nShaders ({} kinds; scenes using each):", shaders.len());
    for (k, c) in sorted(&shaders, 30) {
        println!("  {c:>3}  {k}");
    }
    println!("\nTextures (format/storage, count):");
    for (k, c) in sorted(&textures, usize::MAX) {
        println!("  {c:>5}  {k}");
    }
    let problems: Vec<String> =
        reports.iter().flat_map(|r| r.problems.iter().map(move |p| format!("{}: {p}", r.title))).collect();
    println!("\nUnreadable files: {}", problems.len());
    for p in problems.iter().take(20) {
        println!("  {p}");
    }
    println!("\nMissing files ({} kinds; scenes):", missing.len());
    for (k, c) in sorted(&missing, 20) {
        println!("  {c:>3}  {k}");
    }
}

fn sorted<'a>(map: &BTreeMap<&'a str, usize>, limit: usize) -> Vec<(&'a str, usize)> {
    let mut v: Vec<(&str, usize)> = map.iter().map(|(k, c)| (*k, *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.truncate(limit);
    v
}

fn list(path: &Path) -> wescene::Result<()> {
    let pkg = Package::open(path)?;
    println!("{} ({} files)", pkg.version, pkg.entries().len());
    for e in pkg.entries() {
        println!("{:>10}  {}", e.len, e.name);
    }
    Ok(())
}

fn extract(project_dir: &Path, file: &str, out: &Path) -> wescene::Result<()> {
    let project = Project::load(project_dir)?;
    let assets = assets_for(&project)?;
    let Some((bytes, source)) = assets.read(file)? else {
        return Err(wescene::Error::Format(format!("{file} isn't in the scene or the shared assets")));
    };
    if file.ends_with(".tex") {
        let tex = Texture::parse(&bytes)?;
        let img = tex.rgba(0, 0)?;
        img.save(out)?;
        println!(
            "{file} ({source:?}): {:?}/{:?} {}×{} (image {}×{}), {} mips{} → {}",
            tex.format,
            tex.encoding,
            img.width(),
            img.height(),
            tex.image_width,
            tex.image_height,
            tex.images[0].len(),
            tex.animation.as_ref().map(|a| format!(", {} frames", a.frames.len())).unwrap_or_default(),
            out.display()
        );
    } else {
        std::fs::write(out, &bytes)?;
        println!("{file} ({source:?}): {} bytes → {}", bytes.len(), out.display());
    }
    Ok(())
}
