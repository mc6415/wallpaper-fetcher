//! werender: draws Wallpaper Engine scenes.
//!
//!   werender render PROJECT_DIR OUT.png [--width N] [--height N] [--time SECONDS] [--warmup SECONDS] [--layers] [--without TEXT]... [--pointer X,Y] [--tone HZ,...] [--daytime FRACTION] [--hdr] [--property KEY=VALUE]...
//!       Draws one frame of a scene. --without drops effects whose file
//!       contains TEXT, to find the one that goes wrong. --pointer puts the
//!       pointer there (0–1 across the frame from the top left) from the
//!       start, for parallax and pointer effects. --tone HZ,... plays those
//!       frequencies to scenes that respond to sound (nothing is recorded).
//!       --hdr draws HDR scenes as HDR (experimental: see
//!       `SceneRenderer::use_hdr`). --property sets a user property as the
//!       app would (VALUE is JSON, such as false, 0.5 or "1 0 0", or else
//!       text).
//!   werender shaders [PROJECT_DIR...]
//!       Compiles every shader the installed scenes use, with their combos.
//!   werender dmabuf-check
//!       Exports a rendered frame as a dmabuf, imports it back and compares.
//!   werender text-sizes [PROJECT_DIR...]
//!       Lays out the text objects' text and compares the sizes with the
//!       scenes' own, to check how text is measured.
//!   werender client-check PROJECT_DIR OUT.png [--socket PATH] [--frames N]
//!       Acts as a wallpaper plugin: asks the running renderer for a scene
//!       at 1280×720 and saves the Nth frame it shows.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use wescene::assets::Assets;
use wescene::pkg::Package;
use wescene::project::{self, Kind, Project};
use wescene::scene::{self, Effect, Material, Model, Scene};
use werender::context::Context;
use werender::program::Programs;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("shaders") => shaders(&args[1..]),
        Some("render") if args.len() >= 3 => render(&args[1..]),
        Some("dmabuf-check") => dmabuf_check(),
        Some("client-check") if args.len() >= 3 => client_check(&args[1..]),
        Some("text-sizes") => text_sizes(&args[1..]),
        _ => {
            eprintln!("usage: werender render PROJECT_DIR OUT.png [--width N] [--height N] [--time SECONDS] [--warmup SECONDS] [--layers] [--property KEY=VALUE]...\n       werender shaders [PROJECT_DIR...]\n       werender dmabuf-check");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("werender: {e}");
            ExitCode::FAILURE
        }
    }
}

fn steam() -> PathBuf {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".steam/steam")).unwrap_or_default()
}

fn scenes(dirs: &[String]) -> Vec<Project> {
    let projects = if dirs.is_empty() {
        project::find(&project::steam_roots(&steam()))
    } else {
        dirs.iter().map(Project::load).collect()
    };
    projects.into_iter().filter_map(Result::ok).filter(|p| p.kind == Kind::Scene).collect()
}

pub fn assets_for(project: &Project) -> wescene::Result<Assets> {
    let package = project.package_path().map(Package::open).transpose()?;
    Ok(Assets::new(package, &project.dir, project.default_assets_dir()))
}

/// Every (shader, combos) a scene's image layers and effects use.
fn shader_uses(assets: &Assets, scene: &Scene) -> Vec<(String, BTreeMap<String, i64>)> {
    let mut uses = Vec::new();
    let material = |path: &str, overrides: Option<&scene::PassOverride>, uses: &mut Vec<_>| {
        if let Ok(Some(json)) = assets.read_json(path) {
            for pass in Material::parse(&json).passes {
                let mut combos = pass.settings.combos.clone();
                if let Some(o) = overrides {
                    combos.extend(o.combos.clone());
                }
                uses.push((pass.shader, combos));
            }
        }
    };
    for object in &scene.objects {
        let scene::Kind::Image { model } = &object.kind else { continue };
        if let Ok(Some(json)) = assets.read_json(model)
            && let Some(m) = Model::parse(json).material
        {
            material(&m, None, &mut uses);
        }
        for effect in &object.effects {
            let Ok(Some(json)) = assets.read_json(&effect.file) else { continue };
            for (i, pass) in Effect::parse(json).passes.iter().enumerate() {
                if let Some(m) = &pass.material {
                    material(m, effect.passes.get(i), &mut uses);
                }
            }
        }
    }
    uses
}

fn shaders(dirs: &[String]) -> Result<(), String> {
    let context = Context::headless()?;
    println!("{}", context.renderer());
    let (mut ok, mut failed) = (0, BTreeMap::<String, (String, usize)>::new());
    let mut scenes_ok = 0;
    let projects = scenes(dirs);
    for project in &projects {
        let assets = assets_for(project).map_err(|e| e.to_string())?;
        let Ok(scene) = Scene::load(&assets, &project.file) else { continue };
        let mut programs = Programs::default();
        let mut all = true;
        for (shader, combos) in shader_uses(&assets, &scene) {
            match programs.get(&context.gl, &assets, &shader, &combos) {
                Ok(_) => ok += 1,
                Err(e) => {
                    all = false;
                    let first = e.lines().take(3).collect::<Vec<_>>().join(" | ");
                    failed.entry(shader).or_insert((first, 0)).1 += 1;
                }
            }
        }
        scenes_ok += all as usize;
    }
    println!("{ok} compiled, {} failed; {scenes_ok} of {} scenes compile fully", failed.values().map(|f| f.1).sum::<usize>(), projects.len());
    for (shader, (error, n)) in &failed {
        println!("  {shader} ×{n}: {error}");
    }
    Ok(())
}

fn render(args: &[String]) -> Result<(), String> {
    let (dir, out) = (&args[0], &args[1]);
    let mut width = 1920u32;
    let mut height: Option<u32> = None;
    let mut time = 0.0f32;
    let mut warmup = 0.0f32;
    let mut list = false;
    let mut hdr = false;
    let mut without: Vec<String> = Vec::new();
    let mut pointer: Option<[f32; 2]> = None;
    let mut tones: Vec<f32> = Vec::new();
    // Time of day as a fraction (0.5 noon): fixed, so renders repeat.
    let mut daytime = 0.5f32;
    let mut overrides: Vec<(String, serde_json::Value)> = Vec::new();
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        if a == "--layers" {
            list = true;
            continue;
        }
        if a == "--hdr" {
            hdr = true;
            continue;
        }
        let value = it.next().ok_or(format!("{a} needs a value"))?;
        match a.as_str() {
            "--width" => width = value.parse().map_err(|_| "bad --width")?,
            "--height" => height = Some(value.parse().map_err(|_| "bad --height")?),
            "--time" => time = value.parse().map_err(|_| "bad --time")?,
            "--warmup" => warmup = value.parse().map_err(|_| "bad --warmup")?,
            "--without" => without.push(value.clone()),
            "--daytime" => daytime = value.parse().map_err(|_| "bad --daytime")?,
            "--property" => {
                let (key, v) = value.split_once('=').ok_or("--property KEY=VALUE")?;
                let v = serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_owned()));
                overrides.push((key.to_owned(), v));
            }
            "--tone" => tones = value.split(',').map(|t| t.parse().map_err(|_| "bad --tone")).collect::<Result<_, _>>()?,
            "--pointer" => {
                let (x, y) = value.split_once(',').ok_or("--pointer X,Y")?;
                pointer = Some([x.parse().map_err(|_| "bad --pointer")?, y.parse().map_err(|_| "bad --pointer")?]);
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    let project = Project::load(dir).map_err(|e| e.to_string())?;
    let assets = assets_for(&project).map_err(|e| e.to_string())?;
    let mut properties = scene::user_properties(&project.json);
    properties.extend(overrides);
    let mut scene = Scene::load(&assets, &project.file).and_then(|s| s.with_user_properties(&properties)).map_err(|e| e.to_string())?;
    // For finding which effect goes wrong.
    for object in &mut scene.objects {
        object.effects.retain(|e| !without.iter().any(|w| e.file.contains(w.as_str())));
    }
    let context = Context::headless()?;
    let started = std::time::Instant::now();
    let mut renderer = werender::scene::SceneRenderer::new(context.gl.clone(), assets, scene, properties);
    // A picture of one moment: every video on its frame for it.
    renderer.exact_video = true;
    if hdr {
        renderer.use_hdr();
    }
    if !tones.is_empty() {
        let rate = werender::audio::RATE as f32;
        let frames = (0..werender::audio::WINDOW)
            .map(|i| {
                let v: f32 = tones.iter().map(|f| (std::f32::consts::TAU * f * i as f32 / rate).sin()).sum::<f32>() * 0.5 / tones.len() as f32;
                [v, v]
            })
            .collect();
        renderer.play_test_audio(frames);
    }
    let [cw, ch] = renderer.canvas;
    // Without --height, the canvas's own shape.
    let height = height.unwrap_or(((width as f32) * ch / cw).round() as u32);
    let target = werender::gpu::Target::new(&context.gl, width, height);
    // Effects that keep state between frames (simulations, motion blur)
    // need the frames before this one: --warmup S draws S seconds of them
    // at 30 fps first.
    let step = 1.0 / 30.0;
    let first = (time - warmup).max(0.0);
    let mut t = first;
    // How long the warmup's frames take, after the first (which loads
    // things), up to the GPU finishing them.
    let (mut drawn, mut drawing) = (0u32, None);
    while t + step < time {
        renderer.draw(&target, werender::scene::FrameInfo { time: t, frametime: step, pointer, daytime, ..Default::default() });
        if drawing.is_none() {
            unsafe { glow::HasContext::finish(&*context.gl) };
            drawing = Some(std::time::Instant::now());
        } else {
            drawn += 1;
        }
        t += step;
    }
    let drawing = drawing.map(|d| {
        unsafe { glow::HasContext::finish(&*context.gl) };
        d.elapsed()
    });
    renderer.draw(&target, werender::scene::FrameInfo { time, frametime: step, pointer, daytime, ..Default::default() });
    target.read().save(out).map_err(|e| e.to_string())?;
    println!("{} → {out} ({width}×{height}, canvas {cw}×{ch}, {:.0} ms)", project.title, started.elapsed().as_secs_f64() * 1000.0);
    if let Some(d) = drawing.filter(|_| drawn > 0) {
        println!("  frames: {:.2} ms each, CPU and GPU, over {drawn}", d.as_secs_f64() * 1000.0 / drawn as f64);
    }
    if let (total, frames @ 1..) = renderer.script_time {
        println!("  scripts: {:.2} ms a frame over {frames} frames", total.as_secs_f64() * 1000.0 / frames as f64);
    }
    if list {
        for l in renderer.describe() {
            println!("  {l}");
        }
    }
    for (what, n) in &renderer.skipped {
        println!("  not drawn yet: {what} ×{n}");
    }
    for p in &renderer.problems {
        println!("  problem: {p}");
    }
    Ok(())
}

fn dmabuf_check() -> Result<(), String> {
    use glow::HasContext;
    let context = werender::context::Context::headless()?;
    let gl = context.gl.clone();
    let (w, h) = (257u32, 129u32);
    // A picture that shows orientation and channel order: red rising
    // left to right, green rising bottom to top, blue on the top half.
    let source = werender::gpu::Target::exportable(&gl, w, h);
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            pixels.extend_from_slice(&[(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, if y >= h / 2 { 255 } else { 0 }, 255]);
        }
    }
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(source.texture));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&pixels)));
        gl.finish();
    }
    let buf = context.export_dmabuf(source.texture, w, h)?;
    println!(
        "exported {}×{}: fourcc {} ({:#x}), modifier {:#x}, stride {}, offset {}",
        buf.width,
        buf.height,
        werender::dmabuf::fourcc_name(buf.fourcc),
        buf.fourcc,
        buf.modifier,
        buf.stride,
        buf.offset
    );
    let imported = context.import_dmabuf(&buf)?;
    let mut back = vec![0u8; pixels.len()];
    unsafe {
        let fb = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(imported), 0);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut back)));
    }
    if back == pixels {
        println!("imported back: identical");
        Ok(())
    } else {
        let differ = back.iter().zip(&pixels).filter(|(a, b)| a != b).count();
        Err(format!("imported back: {differ} of {} bytes differ", pixels.len()))
    }
}

fn client_check(args: &[String]) -> Result<(), String> {
    use glow::HasContext;
    use rustix::net::{AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketAddrUnix, SocketType, connect, recvmsg, send, socket, SendFlags};
    use std::io::IoSliceMut;
    use std::mem::MaybeUninit;
    use werender::protocol::{self, Message};

    let (project, out) = (&args[0], &args[1]);
    let mut path = protocol::socket_path();
    let mut frames = 30;
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value"))?;
        match a.as_str() {
            "--socket" => path = PathBuf::from(v),
            "--frames" => frames = v.parse().map_err(|_| "bad --frames")?,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let sock = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).map_err(|e| e.to_string())?;
    connect(&sock, &SocketAddrUnix::new(&path).map_err(|e| e.to_string())?).map_err(|e| format!("connect {}: {e}", path.display()))?;
    let hello = Message::Hello { version: protocol::VERSION, width: 1280, height: 720, fps: 30, flags: 0, project: project.clone(), properties: String::new() };
    send(&sock, &hello.encode(), SendFlags::empty()).map_err(|e| e.to_string())?;

    let context = Context::headless()?;
    let gl = context.gl.clone();
    let mut textures = Vec::new();
    let started = std::time::Instant::now();
    let mut shown = 0;
    loop {
        let mut bytes = vec![0u8; 4096];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(8))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let r = recvmsg(&sock, &mut [IoSliceMut::new(&mut bytes)], &mut control, RecvFlags::empty()).map_err(|e| e.to_string())?;
        if r.bytes == 0 {
            return Err("the renderer hung up".into());
        }
        let mut fds = Vec::new();
        for m in control.drain() {
            if let RecvAncillaryMessage::ScmRights(f) = m {
                fds.extend(f);
            }
        }
        match Message::decode(&bytes[..r.bytes])? {
            Message::Buffers { width, height, fourcc, modifier, buffers } => {
                println!("{} buffers {width}×{height} {} modifier {modifier:#x}, {} fds", buffers.len(), werender::dmabuf::fourcc_name(fourcc), fds.len());
                for (b, fd) in buffers.iter().zip(fds) {
                    let buf = werender::dmabuf::Dmabuf { fd, width, height, fourcc, modifier, stride: b.stride, offset: b.offset };
                    textures.push((context.import_dmabuf(&buf)?, width, height));
                }
            }
            Message::Frame { buffer } => {
                shown += 1;
                if shown == frames {
                    let (t, w, h) = textures[buffer as usize];
                    let mut px = vec![0u8; (w * h * 4) as usize];
                    unsafe {
                        let fb = gl.create_framebuffer()?;
                        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
                        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
                        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
                        gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
                    }
                    // Bottom row first, as GL keeps it.
                    let rows: Vec<u8> = px.chunks((w * 4) as usize).rev().flatten().copied().collect();
                    image::RgbaImage::from_raw(w, h, rows).ok_or("size")?.save(out).map_err(|e| e.to_string())?;
                    let secs = started.elapsed().as_secs_f64();
                    println!("frame {shown} (buffer {buffer}) after {secs:.2} s ({:.1} fps) → {out}", shown as f64 / secs);
                    return Ok(());
                }
                send(&sock, &Message::Release { buffer }.encode(), SendFlags::empty()).map_err(|e| e.to_string())?;
            }
            Message::Error { message } => return Err(format!("renderer: {message}")),
            Message::Sounds { json } => println!("sounds: {json}"),
            other => println!("unexpected {other:?}"),
        }
    }
}

fn text_sizes(dirs: &[String]) -> Result<(), String> {
    use werender::text::{self, Fonts, Style};
    for project in scenes(dirs) {
        let assets = assets_for(&project).map_err(|e| e.to_string())?;
        let Ok(scene) = Scene::load(&assets, &project.file) else { continue };
        for o in &scene.objects {
            let j = &o.json;
            let Some(t) = j.get("text") else { continue };
            if t.is_null() {
                continue;
            }
            let font_name = j["font"].as_str().unwrap_or("");
            let data = if font_name.starts_with("systemfont_") {
                text::system_font(font_name).and_then(|p| std::fs::read(p).ok())
            } else {
                assets.read(font_name).ok().flatten().map(|(b, _)| b)
            };
            let Some(font) = data.and_then(|d| Fonts::parse(d).ok()) else {
                println!("{} / {}: font {font_name} not found", project.title, o.name);
                continue;
            };
            let fonts = Fonts { list: vec![font] };
            let content = scene::plain(t).as_str().unwrap_or("");
            let style = Style {
                pointsize: scene::number(&j["pointsize"]).unwrap_or(32.0) as f32,
                padding: scene::numbers(&j["padding"]).first().copied().unwrap_or(0.0) as f32,
                horizontal: "center".into(),
                vertical: "center".into(),
                max_width: None,
                max_rows: None,
                ellipsis: false,
                size: None,
            };
            let picture = text::draw(&fonts, content, &style);
            let stored = o.size.unwrap_or([0.0, 0.0]);
            println!(
                "{:28} {:24} {:?} pt {:5} pad {:3} | ours {:5}x{:<5} scene {:7.1}x{:<7.1} | script {}",
                project.title.chars().take(28).collect::<String>(),
                o.name.chars().take(24).collect::<String>(),
                content.chars().take(16).collect::<String>(),
                style.pointsize,
                style.padding,
                picture.width,
                picture.height,
                stored[0],
                stored[1],
                t.get("script").is_some(),
            );
        }
    }
    Ok(())
}
