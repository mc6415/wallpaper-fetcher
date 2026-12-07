# Our own Wallpaper Engine renderer

Wallpaper Fetcher plays Wallpaper Engine items through [Waywallen](https://github.com/waywallen/waywallen)
today. That needs a second app, its Plasma plugin and its open-wallpaper-engine add-on.
The goal is for the AppImage to do it all: install, choose and play every kind of item.
Waywallen stays as the backend until ours plays a scene as well as it does, and then it
becomes optional.

This is a long project. Scenes are a whole engine: layered images, a shader effect stack,
particles, sound, audio response, scripts and 3D. So it's built one feature at a time,
in the order the scenes people actually have need them.

## What scenes use

`renderer/` holds the `wescene` crate, which reads scene packages, textures and the JSON
that ties them together. `wescene survey` walks every installed scene and counts what it
uses. On 2026-12-06 it gave this for 80 scenes (66 packaged and 14 loose; all 80 read, every
texture decoded, no files missing):

| Feature | Scenes | Notes |
|---|---|---|
| Image layers | 93% | `genericimage2` in 63 scenes; `composelayer`, `passthrough`, `flat` |
| Particles | 77% | 571 systems; control points 73%, per-instance overrides 68%, ropes 23% |
| Animated textures (sprite sheets) | 52% | frame timings in the `.tex` |
| Audio response | 47% | `g_AudioSpectrum*` uniforms |
| Effect render targets | 45% | multi-pass effects (godrays, shine, blur) |
| Sound objects | 37% | looping or random playlists |
| User properties | 38% | values the user can change; defaults are enough at first |
| SceneScript | 31% | JavaScript on properties; needs a JS engine |
| Bloom | 26% | scene-wide |
| Text | 22% | clocks, dates, lyrics |
| Perspective camera | 17% | most scenes are orthographic |
| Camera parallax | 11% | follows the mouse |
| 3D models, lights | 10%, 5% | `.mdl` meshes |
| Puppet warp | 4% | skinned 2D meshes, some with animation layers |

Notes on reading the numbers:

- "Camera fade" (86%) is a default flag, not a feature to build.
- "Geometry shaders" (76%) is `genericparticle.geom`, which expands particles into quads.
  Instanced drawing replaces it, so it's part of particles.
- 99 kinds of effect show up. Ten of them cover most scenes: pulse 27, waterripple 25,
  shake 23, waterwaves 23, godrays 19, foliagesway 13, shine 13, waterflow 13, opacity 12
  and blur 9.

Texture storage, counted per texture: raw RGBA 478, PNG 287, R8 202, RG88 118, DXT5 65,
JPEG 28, DXT1 8, one MP4. Animated: 99. `wescene` reads all of them.

Run it again with `cargo run --release -p wescene -- survey` (add `--json` for per-scene detail).

## Formats

All of these were worked out from the files and checked against every installed scene.
Details are in the code's doc comments.

- **`scene.pkg`**: a header (`PKGV00nn`, then name, offset and length for each file) and
  the files' bytes. Versions 0001–0024 share one layout.
- **`.tex`**:
  - `TEXV0005` / `TEXI0001` header: pixel format, flags, the stored size and the image size.
  - `TEXB0001`–`0004`: images, each with its mips. A mip is raw pixels, LZ4-compressed
    raw pixels, or an embedded PNG, JPEG or MP4.
  - `TEXS0002`/`0003` (flag 4): sprite-sheet frames.
  - Flag 32: the mip is an MP4. A video texture: H.264, played looping from the scene's
    start. The renderer decodes it with OpenH264, built in (`werender::video`).
- **Lookup order** for a file a scene refers to:
  1. The package.
  2. The project folder.
  3. Wallpaper Engine's shared `assets` folder, which holds the built-in shaders,
     effects, materials and particles.

  Case is ignored, because scenes are made on Windows.
- **Shaders** are GLSL with Wallpaper Engine's own macros (`texSample2D`, `CAST2`, …) and
  `// [COMBO]` and `// {"material": ...}` annotations that declare variants and uniforms.

The built-in shaders and effects are read from the user's own Wallpaper Engine install,
like the Workshop items are. We never ship them, so owning Wallpaper Engine stays a
requirement, as it is now.

## Architecture

```
Wallpaper Fetcher (Flutter) ──commands──▶ wallpaper-fetcher-renderer (Rust, in the AppImage)
        │                                      │ one process per desktop session
        │ installs and configures              │ renders each screen's scene with OpenGL
        ▼                                      │ into dmabuf-backed textures
Plasma wallpaper plugin  ◀──frames (dmabuf fds over a Unix socket)──┘
  video: QtMultimedia, web: QtWebEngine, scene: shows the renderer's frames
```

- **The renderer runs in its own process**, not inside plasmashell. A crash or a GPU
  hang there must not take the panel and desktop down with it. Waywallen is built this
  way for the same reason.
- **OpenGL (via `glow`, EGL without a window)** rather than wgpu. Wallpaper Engine's
  shaders are old-style GLSL with macros. OpenGL takes them with a small prelude, while
  wgpu's GLSL front end only takes GLSL 450 and would mean rewriting each one.
- **Frames go to the plugin as dmabufs**, the way Waywallen sends them, so nothing is
  copied through the CPU. That needs a small compiled QML module in the plugin to wrap
  each dmabuf as a texture. This is the part that ties us to the system's Qt (see the
  open questions).
- **Video and web wallpapers don't need the renderer.** The same plugin plays them with
  QtMultimedia and QtWebEngine. Both are already installed with Plasma.
- **Sound**: the renderer plays scene sound itself as a PipeWire stream with its own
  application id, so the existing volume and mute controls keep working. Audio response
  reads the default output's monitor, runs an FFT, and fills the 16/32/64-band uniforms.
- **The app picks a backend per item.** The survey's per-scene report becomes a support
  check: a scene goes to our renderer once every feature it uses is supported. Until
  then it goes to Waywallen, if Waywallen is installed. The share of your scenes that
  play on our renderer is the measure of progress.

## Milestones

Each one ends with something that runs, and tests to keep it working.

0. **Formats and survey.** Done: packages, all texture formats, lenient JSON, asset
   lookup and `wescene survey`. 15 tests.
1. **Our own plugin, video and web.** Mostly done (2026-12-07): the plugin
   (`plasma/`) plays images, videos, web pages and scenes in a nested Plasma
   session (`plasma/test/nested.sh`). The app installs and uses it behind
   `WALLPAPER_FETCHER_ENGINE=builtin` or `auto`.
   - Settle the plugin-loading question below with a spike. Done.
   - Ship the plugin in the AppImage and install it from the app. Done (CI not yet run).
   - Play video and web items in it, with sound controls and stills as now. Done,
     with a per-item sound switch, except that audio listeners get silence.
   - A per-scene support check, so each item goes to the player that draws it
     faithfully (`auto`). Done: all 80 installed scenes pass (2026-12-07), and
     every shader in all 80 compiles.
   - From here, video and web items no longer need Waywallen.
2. **Static scenes.**
   - `wescene render SCENE --out frame.png`: an offscreen render for tests and comparisons.
   - Image layers, the orthographic camera, blending modes, all texture formats, alpha
     and visibility, default user properties.
   - Then the renderer process and frames sent to the plugin. Done:
     `wallpaper-fetcher-renderer`, dmabufs over a Unix socket
     (`werender::protocol`).
   - Scenes with nothing else (there are some) play on our renderer.
3. **Effects.**
   - The shader prelude and combos, effect passes and render targets, and the time and
     texture uniforms.
   - The ten most-used effects first, then the rest of the built-in ones in order of use.
   - Animated textures.
4. **Particles.** Emitters, initializers, operators, sprite and rope renderers, control
   points and instance overrides. This is the biggest milestone, and the one that brings
   the most scenes over.
5. **Sound and audio response.** Sound objects, then the spectrum uniforms. Done
   (2026-12-07). The plugin plays sound objects; the renderer extracts and lists them.
   For audio response, the renderer records the default output's monitor while such a
   scene is drawn (`werender::audio`, through `libpulse-simple`). It fills the
   16/32/64-band uniforms and scripts' audio buffers. A button on the Engine tab turns it
   off (the plugin's `AudioResponse`, passed in the protocol's hello);
   `WALLPAPER_FETCHER_AUDIO=0` keeps every scene deaf whatever it says.
6. **Camera.** Bloom, HDR, the perspective camera, shake and parallax. Done
   (2026-12-07): bloom without HDR, zoom, shake (scale guessed), the perspective camera
   for 2D scenes (`perspectiveoverridefov`), and parallax with the pointer, which the plugin now
   passes on (`PointerWatcher.qml`, protocol version 3). HDR scenes are drawn with the
   standard bloom, as Wallpaper Engine draws them unless the user picks "Ultra
   post-processing". Real HDR is built but off: its bloom's maths is unknown (see the
   log).
7. **Text and SceneScript.**
   - Text uses system fonts and the fonts a scene ships, with opaque backgrounds. Done
     (2026-12-07), except complex-script shaping.
   - Scripts run in an embedded JavaScript engine (QuickJS through `rquickjs`), with the
     part of Wallpaper Engine's script API that the installed scenes use. Property
     scripts done (2026-12-07): values on layers, effects and shader settings, timers,
     other layers through `thisScene`, the pointer's position and button, and audio
     buffers; cursor events on layers, puppets' animation layers, creating, destroying and
     sorting layers, sounds played, paused and stopped as the scene runs, texture
     animations, and moving a 3D scene's camera. Timeline animations, single animations and
     moving a 2D scene's camera are still missing, and turn a scene away.
   - User properties become editable in the app. Done (2026-12-07), for Waywallen
     and our renderer alike: an item's sheet has its settings, shown as their
     conditions say.
8. **3D, lights and puppet warp.** These are rare, so they come last. Point lights done
   (2026-12-07), without shadows; spot, directional and tube lights aren't. 3D models and
   scenes done (2026-12-07): `.mdl` versions 4–26, the scene camera and its paths, depth,
   planar reflections. Puppets done (2026-12-07): skinned on the CPU, with blended and
   additive animation layers that scripts can drive; per-bone opacity curves aren't
   applied.

After milestone 4, most scenes should play on our renderer. After milestone 7, nearly
all of them should. Waywallen then becomes an optional fallback for the few that still
need it.

## Open questions

- **Loading the compiled QML module from a user-installed plugin.**
  - A plugin in `~/.local/share/plasma/wallpapers` can only import modules on
    plasmashell's import path, and `~/.local` isn't on it by default.
  - **Answered (2026-12-07): option 1 works.** A module built with
    `qt_add_qml_module`, copied into the package (`contents/ui/WeScene/` with its
    `qmldir`, `.so` and `.qmltypes`) and imported as `import "WeScene"`, loads
    its C++ types. Checked with Qt 6.12.1's `qml` runtime and in `plasmoidviewer`
    (Plasma 6.8.3), which loads packages the way plasmashell does. No logout and
    no import path are needed. The other options are kept for the record:
    1. A directory import with a `qmldir` that names the plugin library, inside the
       wallpaper package.
    2. `QML_IMPORT_PATH` set from `~/.config/plasma-workspace/env/`. This needs one
       logout.
    3. No compiled module: frames shared some other way that pure QML can show, which
       is slower.
  - The module must be built against the oldest Qt 6 we support, using only public API,
    so that one build loads into newer Qt versions.
- **The mouse.** Parallax and cursor effects need the pointer position. The wallpaper
  plugin sees the pointer while it's over the desktop, and that may be enough.
- **Other desktops.** This design is for KDE Plasma. A wlr-layer-shell background
  surface from the renderer process could serve Hyprland, Sway and other wlroots
  desktops later, with no plugin at all.
- **Which layers start their effects from the scene behind them.** Wallpaper
  Engine's `effectcomposebackground` lays a layer over the scene inside its effect
  buffer. We do that for text with effects in version-3 scenes, which is what Other
  World's edge_glow text needs. Whether older scenes' text, or other layers, get it
  too isn't known (see the log, 2026-12-07 morning).
- **The H.264 patent licence.** OpenH264 is compiled into the renderer from source.
  Cisco's patent licence covers only its own binaries. The `openh264` crate can
  instead load Cisco's binary at run time (its `libloading` feature), downloaded on
  first use.
