//! wallpaper-fetcher-renderer: draws scenes for the desktop.
//!
//!   wallpaper-fetcher-renderer [--socket PATH] [--idle-exit SECONDS] [--replace]
//!   wallpaper-fetcher-renderer check PROJECT_DIR...
//!
//! `check` says, one JSON line per project, whether this renderer draws
//! the scene faithfully, and if not why (see `werender::support`).
//!
//! Listens on a Unix socket (by default
//! `$XDG_RUNTIME_DIR/wallpaper-fetcher/renderer.sock`) for wallpaper
//! plugins, one connection per screen. Each says which scene to show and at
//! what size; the renderer draws it into dmabufs it shares with the plugin
//! and tells it which to show. See `werender::protocol`.
//!
//! One process and one OpenGL context serve every screen. It runs outside
//! plasmashell so that a crash or GPU hang here leaves the desktop alone.
//!
//! The wallpaper plugin starts it when it can't connect, so it's normally
//! running only while a scene is on screen: it exits once no plugin has been
//! connected for `--idle-exit` seconds (60 by default; 0 never exits). Only
//! one runs at a time: a second one finds the first on the socket and exits.
//! With `--replace` it takes the socket instead: the plugin asks for that
//! when the running renderer speaks an older protocol (after an update).
//! The old one keeps the screens it has, if any, and exits once idle,
//! leaving the socket to its successor.
//!
//! Scenes that respond to sound get it by recording what the system plays,
//! while they're drawn (`werender::audio`), if the plugin's hello allows it
//! (the app's setting). `WALLPAPER_FETCHER_AUDIO=0` in the environment keeps
//! every scene deaf whatever the plugin says.

use std::collections::HashMap;
use std::io::IoSlice;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{
    AddressFamily, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketType, accept, bind, listen,
    recv, sendmsg, socket,
};
use wescene::assets::Assets;
use wescene::project::Project;
use wescene::scene::{self, Scene};
use werender::context::Context;
use werender::gpu::Target;
use werender::protocol::{self, BufferLayout, Message};
use werender::scene::{FrameInfo, SceneRenderer};

/// Buffers per screen: one shown, one waiting, one being drawn.
const BUFFERS: usize = 3;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("check") {
        return check(&args[1..]);
    }
    let mut path = protocol::socket_path();
    let mut idle_exit = Some(Duration::from_secs(60));
    let mut replace = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--replace" {
            replace = true;
            continue;
        }
        let value = it.next();
        match (a.as_str(), value) {
            ("--socket", Some(v)) => path = PathBuf::from(v),
            ("--idle-exit", Some(v)) if v.parse::<u64>().is_ok() => {
                let secs: u64 = v.parse().unwrap();
                idle_exit = (secs > 0).then(|| Duration::from_secs(secs));
            }
            _ => {
                eprintln!("usage: wallpaper-fetcher-renderer [--socket PATH] [--idle-exit SECONDS] [--replace]");
                return ExitCode::from(2);
            }
        }
    }
    match serve(&path, idle_exit, replace) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wallpaper-fetcher-renderer: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Screen {
    socket: OwnedFd,
    /// None until the plugin says hello.
    scene: Option<Showing>,
    /// This screen's plugin plays the scene's sounds.
    playing_sounds: bool,
}

struct Showing {
    /// The project folder, as the plugin gave it.
    project: String,
    /// The scene's sounds for the plugin (`Message::Sounds`), if any: as
    /// last sent, the files, and where scripts last left them.
    sounds: Option<String>,
    sound_files: Vec<(werender::sounds::Sound, Vec<std::path::PathBuf>)>,
    sound_states: std::collections::BTreeMap<i64, werender::script::SoundState>,
    renderer: SceneRenderer,
    targets: Vec<Target>,
    /// Buffers the plugin isn't showing, which we may draw into.
    free: Vec<bool>,
    interval: Duration,
    started: Instant,
    next: Instant,
    last: Option<f32>,
    /// Where the plugin last said the pointer is, and the left button.
    pointer: Option<[f32; 2]>,
    pointer_down: bool,
}

fn serve(path: &std::path::Path, idle_exit: Option<Duration>, replace: bool) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let address = SocketAddrUnix::new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Another renderer already serving: leave it be. Plugins on several
    // screens may each start one at the same moment.
    let probe = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).map_err(|e| format!("socket: {e}"))?;
    if rustix::net::connect(&probe, &address).is_ok() {
        if !replace {
            eprintln!("another renderer is serving {}", path.display());
            return Ok(());
        }
        eprintln!("replacing the renderer serving {}", path.display());
    }
    drop(probe);
    // A socket left by a previous run that ended badly, or the one we
    // replace (its renderer keeps its connections).
    let _ = std::fs::remove_file(path);
    let listener = socket(AddressFamily::UNIX, SocketType::SEQPACKET, None).map_err(|e| format!("socket: {e}"))?;
    bind(&listener, &address).map_err(|e| format!("bind {}: {e}", path.display()))?;
    listen(&listener, 16).map_err(|e| format!("listen: {e}"))?;
    let inode = |p: &std::path::Path| std::fs::metadata(p).ok().map(|m| std::os::unix::fs::MetadataExt::ino(&m));
    let ours = inode(path);

    let context = Context::headless()?;
    eprintln!("listening on {} ({})", path.display(), context.renderer());

    let mut screens: HashMap<u64, Screen> = HashMap::new();
    let mut next_id = 0u64;
    let mut idle_since = Some(Instant::now());
    loop {
        if screens.is_empty() {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if idle_exit.is_some_and(|limit| since.elapsed() >= limit) {
                eprintln!("no screens for {} s; exiting", since.elapsed().as_secs());
                // Only remove the socket if it's still ours, not a newer
                // renderer's that replaced it.
                if inode(path) == ours {
                    let _ = std::fs::remove_file(path);
                }
                return Ok(());
            }
        } else {
            idle_since = None;
        }
        // Sleep until a message arrives or the next frame is due.
        let now = Instant::now();
        let due = screens.values().filter_map(|s| s.scene.as_ref()).filter(|s| s.free.iter().any(|f| *f)).map(|s| s.next).min();
        let wake = if screens.is_empty() { idle_exit.unwrap_or(Duration::from_secs(60)) } else { Duration::from_secs(60) };
        let timeout = due.map(|d| d.saturating_duration_since(now)).unwrap_or(wake);
        let timeout = Timespec { tv_sec: timeout.as_secs() as _, tv_nsec: timeout.subsec_nanos() as _ };
        let ids: Vec<u64> = screens.keys().copied().collect();
        let readable: Vec<bool> = {
            let mut fds = vec![PollFd::new(&listener, PollFlags::IN)];
            for id in &ids {
                fds.push(PollFd::new(&screens[id].socket, PollFlags::IN));
            }
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(format!("poll: {e}")),
            }
            fds.iter().map(|f| !f.revents().is_empty()).collect()
        };
        if readable[0] {
            match accept(&listener) {
                Ok(socket) => {
                    next_id += 1;
                    screens.insert(next_id, Screen { socket, scene: None, playing_sounds: false });
                }
                Err(e) => eprintln!("accept: {e}"),
            }
        }
        for (i, id) in ids.iter().enumerate() {
            if readable[i + 1] && !handle_message(&context, screens.get_mut(id).unwrap()) {
                screens.remove(id);
            }
        }
        assign_sounds(&mut screens);
        // Draw the screens that are due and have a buffer to draw into.
        let now = Instant::now();
        let mut gone = Vec::new();
        for (id, screen) in screens.iter_mut() {
            let Some(s) = screen.scene.as_mut() else { continue };
            if now < s.next {
                continue;
            }
            let Some(buffer) = s.free.iter().position(|f| *f) else { continue };
            let time = (now - s.started).as_secs_f32();
            let frametime = s.last.map_or(1.0 / 30.0, |l| (time - l).max(0.0));
            let frame = FrameInfo { time, frametime, daytime: werender::daytime::now(), pointer: s.pointer, pointer_down: s.pointer_down };
            s.renderer.draw(&s.targets[buffer], frame);
            // Sounds scripts played, paused or stopped: the plugin playing
            // them hears at once; another taking over gets them as they are.
            if !s.sound_files.is_empty() {
                let states = s.renderer.sound_states();
                if states != s.sound_states {
                    let json = werender::sounds::to_json(&s.sound_files, &states);
                    if screen.playing_sounds {
                        let _ = send(&screen.socket, &Message::Sounds { json: json.clone() }, &[]);
                    }
                    s.sounds = Some(json);
                    s.sound_states = states;
                }
            }
            // The plugin reads the buffer as soon as it hears of it.
            unsafe { glow::HasContext::finish(&*context.gl) };
            s.free[buffer] = false;
            s.last = Some(time);
            s.next += s.interval;
            if s.next < now {
                // Fell behind (or the plugin held every buffer): don't catch up.
                s.next = now + s.interval;
            }
            if send(&screen.socket, &Message::Frame { buffer: buffer as u32 }, &[]).is_err() {
                gone.push(*id);
            }
        }
        for id in gone {
            screens.remove(&id);
        }
    }
}

/// Gives each scene's sounds to one screen showing it: the same scene on
/// two screens shouldn't play twice. When that screen goes, another one
/// showing the scene takes over.
fn assign_sounds(screens: &mut HashMap<u64, Screen>) {
    let mut ids: Vec<u64> = screens.keys().copied().collect();
    ids.sort();
    let playing: std::collections::HashSet<String> = screens
        .values()
        .filter(|s| s.playing_sounds)
        .filter_map(|s| s.scene.as_ref().map(|x| x.project.clone()))
        .collect();
    let mut given = std::collections::HashSet::new();
    for id in ids {
        let screen = screens.get_mut(&id).unwrap();
        let Some(showing) = &screen.scene else { continue };
        let Some(json) = &showing.sounds else { continue };
        if screen.playing_sounds || playing.contains(&showing.project) || !given.insert(showing.project.clone()) {
            continue;
        }
        if send(&screen.socket, &Message::Sounds { json: json.clone() }, &[]).is_ok() {
            screen.playing_sounds = true;
        }
    }
}

/// Reads one message; false when the plugin has gone.
fn handle_message(context: &Context, screen: &mut Screen) -> bool {
    let mut buf = vec![0u8; 65536];
    let n = match recv(&screen.socket, &mut buf[..], RecvFlags::empty()) {
        Ok((n, _)) if n > 0 => n,
        _ => return false,
    };
    let message = match Message::decode(&buf[..n]) {
        Ok(m) => m,
        Err(e) => {
            let _ = send(&screen.socket, &Message::Error { message: e }, &[]);
            return false;
        }
    };
    match message {
        Message::Hello { version, width, height, fps, flags, project, properties } => {
            if version != protocol::VERSION {
                let message = format!("the plugin speaks version {version}, the renderer {}", protocol::VERSION);
                let _ = send(&screen.socket, &Message::Error { message }, &[]);
                return false;
            }
            let listen = flags & protocol::HELLO_AUDIO != 0;
            match start(context, &screen.socket, width, height, fps, listen, &project, &properties) {
                Ok(showing) => {
                    screen.scene = Some(showing);
                    screen.playing_sounds = false;
                    true
                }
                Err(e) => {
                    eprintln!("{project}: {e}");
                    let _ = send(&screen.socket, &Message::Error { message: e }, &[]);
                    false
                }
            }
        }
        Message::Release { buffer } => {
            if let Some(s) = screen.scene.as_mut()
                && let Some(f) = s.free.get_mut(buffer as usize)
            {
                *f = true;
            }
            true
        }
        Message::Pointer { x, y, buttons } => {
            if let Some(s) = screen.scene.as_mut()
                && x.is_finite()
                && y.is_finite()
            {
                s.pointer = Some([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
                s.pointer_down = buttons & 1 != 0;
            }
            true
        }
        _ => true,
    }
}

/// Loads a scene for a screen and shares its buffers with the plugin.
#[allow(clippy::too_many_arguments)]
fn start(
    context: &Context,
    socket: &OwnedFd,
    width: u32,
    height: u32,
    fps: u32,
    listen: bool,
    project: &str,
    overrides: &str,
) -> Result<Showing, String> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!("bad size {width}×{height}"));
    }
    let dir = project;
    let project = Project::load(dir).map_err(|e| e.to_string())?;
    let assets = Assets::for_project(&project).map_err(|e| e.to_string())?;
    let mut properties = scene::user_properties(&project.json);
    // The user's choices (the app's), over the project's defaults.
    if !overrides.trim().is_empty() {
        match serde_json::from_str::<serde_json::Value>(overrides) {
            Ok(serde_json::Value::Object(o)) => properties.extend(o),
            _ => eprintln!("{}: ignoring user properties that aren't a JSON object", project.title),
        }
    }
    let scene = Scene::load(&assets, &project.file).and_then(|s| s.with_user_properties(&properties)).map_err(|e| e.to_string())?;
    let mut renderer = SceneRenderer::new(context.gl.clone(), assets, scene, properties);
    // Sounds are a nicety: without them the scene still shows. Scripts may
    // start or stop some as the scene starts, so they come after.
    let found = renderer.sounds();
    let sound_states = renderer.sound_states();
    let sound_files = if found.is_empty() {
        Vec::new()
    } else {
        match werender::sounds::extract(&renderer.assets, &found, &werender::sounds::cache_dir(std::path::Path::new(dir))) {
            Ok(files) => files,
            Err(e) => {
                eprintln!("{}: no sound: {e}", project.title);
                Vec::new()
            }
        }
    };
    let sounds = (!sound_files.is_empty()).then(|| werender::sounds::to_json(&sound_files, &sound_states));
    // Recording starts only if the scene asks for sound (`audio`).
    let listen = listen && std::env::var("WALLPAPER_FETCHER_AUDIO").as_deref() != Ok("0");
    if listen {
        renderer.listen_to_audio();
    }
    let targets: Vec<Target> = (0..BUFFERS).map(|_| Target::exportable(&context.gl, width, height)).collect();
    let bufs = targets.iter().map(|t| context.export_dmabuf(t.texture, width, height)).collect::<Result<Vec<_>, _>>()?;
    let first = &bufs[0];
    let message = Message::Buffers {
        width,
        height,
        fourcc: first.fourcc,
        modifier: first.modifier,
        buffers: bufs.iter().map(|b| BufferLayout { stride: b.stride, offset: b.offset }).collect(),
    };
    let fds: Vec<_> = bufs.iter().map(|b| b.fd.as_fd()).collect();
    send(socket, &message, &fds).map_err(|e| format!("sending buffers: {e}"))?;
    eprintln!("showing {} at {width}×{height}, {fps} fps, audio response {}", project.title, if listen { "allowed" } else { "off" });
    let interval = Duration::from_secs_f64(1.0 / fps.clamp(1, 240) as f64);
    let now = Instant::now();
    Ok(Showing {
        project: dir.to_owned(),
        sounds,
        sound_files,
        sound_states,
        renderer,
        targets,
        free: vec![true; BUFFERS],
        interval,
        started: now,
        next: now,
        last: None,
        pointer: None,
        pointer_down: false,
    })
}

fn send(socket: &OwnedFd, message: &Message, fds: &[std::os::fd::BorrowedFd<'_>]) -> Result<(), String> {
    let bytes = message.encode();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(BUFFERS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err("too many fds".into());
    }
    sendmsg(socket, &[IoSlice::new(&bytes)], &mut control, SendFlags::NOSIGNAL).map_err(|e| e.to_string())?;
    Ok(())
}

fn check(dirs: &[String]) -> ExitCode {
    let context = match Context::headless() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("wallpaper-fetcher-renderer: {e}");
            return ExitCode::FAILURE;
        }
    };
    for dir in dirs {
        let support = werender::support::check(&context, std::path::Path::new(dir));
        println!("{}", support.to_json(dir));
    }
    ExitCode::SUCCESS
}
