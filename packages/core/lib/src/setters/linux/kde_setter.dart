import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';

import '../../models/display_target.dart';
import '../wallpaper_setter.dart';
import 'plasma_shell.dart';

final _log = Logger('KdeSetter');

typedef ProcessRunner =
    Future<ProcessResult> Function(String executable, List<String> arguments);

/// A screen as Plasma's scripting API sees it (logical coordinates).
typedef PlasmaGeometry = ({int index, int x, int y, int width, int height});

/// A monitor as `kscreen-doctor -j` reports it.
final class KScreenOutput {
  const KScreenOutput({
    required this.name,
    required this.x,
    required this.y,
    required this.width,
    required this.height,
    this.isPrimary = false,
  });

  /// Connector name, e.g. `DP-1`.
  final String name;

  /// Logical position, matching Plasma's screen geometry.
  final int x;
  final int y;

  /// Physical pixels of the current mode, rotation applied.
  final int width;
  final int height;
  final bool isPrimary;
}

/// A Plasma screen index paired with the monitor it shows on.
final class PlasmaScreen {
  const PlasmaScreen({required this.index, required this.target});

  final int index;
  final DisplayTarget target;
}

/// Sets wallpapers on KDE Plasma 6: each monitor through Plasma's scripting
/// API over D-Bus, the lock screen through `kscreenlockerrc`.
class KdeSetter implements WallpaperSetter {
  /// [preferBlur] is asked on every apply (so a settings change counts
  /// straight away); when it says yes and [blurPlugin] is installed, screens
  /// are switched to it.
  KdeSetter({
    PlasmaShell? shell,
    ProcessRunner? runProcess,
    this._preferBlur,
    bool Function()? blurPluginInstalled,
  }) : _shell = shell ?? DBusPlasmaShell(),
       _run = runProcess ?? Process.run,
       _blurInstalled = blurPluginInstalled ?? isBlurPluginInstalled;

  static const lockTargetId = 'lock';

  /// "Blurred Wallpaper" (AUR `plasma6-wallpapers-blurredwallpaper`): an
  /// image wallpaper that blurs while a window is active.
  static const blurPlugin = 'a2n.blur';

  final PlasmaShell _shell;
  final ProcessRunner _run;
  final Future<bool> Function()? _preferBlur;
  final bool Function() _blurInstalled;

  /// Whether [blurPlugin] is installed, for the user or system-wide.
  bool get blurAvailable => _blurInstalled();

  /// Waywallen's wallpaper plugin (AUR `plasma-wallpaper-waywallen`): shows
  /// what the Waywallen daemon renders, such as Wallpaper Engine items.
  static const waywallenPlugin = 'org.waywallen.kde';

  /// Our own wallpaper plugin (`plasma/package` in this repository): plays
  /// images, videos, web pages and, through wallpaper-fetcher-renderer,
  /// Wallpaper Engine scenes.
  static const ownPlugin = 'dev.mcoombes.wallpaperfetcher';

  static bool isBlurPluginInstalled({Map<String, String>? environment}) =>
      isPluginInstalled(blurPlugin, environment: environment);

  /// Looks for a wallpaper plugin's package in the XDG data directories, the
  /// same places Plasma loads wallpaper plugins from.
  static bool isPluginInstalled(String pluginId, {Map<String, String>? environment}) {
    final env = environment ?? Platform.environment;
    final home = env['HOME'] ?? '';
    final dataHome = env['XDG_DATA_HOME'] ?? '$home/.local/share';
    // ';' on Windows, where paths contain ':' (only the tests run this there).
    final separator = Platform.isWindows ? ';' : ':';
    final dataDirs = (env['XDG_DATA_DIRS'] ?? '').split(separator).where((d) => d.isNotEmpty);
    final dirs = [dataHome, ...(dataDirs.isEmpty ? ['/usr/local/share', '/usr/share'] : dataDirs)];
    return dirs.any((d) => File('$d/plasma/wallpapers/$pluginId/metadata.json').existsSync());
  }

  @override
  String get name => 'KDE Plasma';

  @override
  Future<SetterCapabilities> capabilities() async => const SetterCapabilities(
    perTarget: true,
    lockScreen: true,
    fitModes: FitMode.perScreen,
  );

  @override
  Future<List<DisplayTarget>> targets() async {
    final monitors = [for (final s in await screens()) s.target];
    if (monitors.isEmpty) return const [];
    final primary = monitors.firstWhere((m) => m.isPrimary, orElse: () => monitors.first);
    return [
      ...monitors,
      DisplayTarget(
        id: lockTargetId,
        label: 'Lock screen',
        width: primary.width,
        height: primary.height,
        surface: TargetSurface.lock,
      ),
    ];
  }

  Future<List<PlasmaScreen>> screens() async =>
      matchScreens(await _plasmaScreens(), await _kscreenOutputs());

  @override
  Future<void> apply(List<Assignment> assignments) async {
    if (assignments.isEmpty) return;
    for (final a in assignments) {
      if (!File(a.imagePath).existsSync()) {
        throw WallpaperSetterException('The image file is missing: ${a.imagePath}');
      }
    }
    final home = [for (final a in assignments) if (a.target.surface == TargetSurface.home) a];
    final lock = [for (final a in assignments) if (a.target.surface == TargetSurface.lock) a];

    if (home.isNotEmpty) {
      final byId = {for (final s in await screens()) s.target.id: s.index};
      final perScreen = <int, Assignment>{};
      for (final a in home) {
        final index = byId[a.target.id] ??
            (throw WallpaperSetterException('${a.target.label} is no longer connected.'));
        perScreen[index] = a;
      }
      final blur = (await _preferBlur?.call() ?? false) && _blurInstalled();
      final output = await _eval(buildApplyScript(perScreen, plugin: blur ? blurPlugin : null));
      final applied = _decodeObject(output)['applied'];
      if (applied is! int || applied < perScreen.length) {
        throw WallpaperSetterException(
          'Plasma only updated ${applied ?? 0} of ${perScreen.length} screens.',
        );
      }
      _log.info('Set wallpaper on screens ${perScreen.keys.join(', ')}');
    }
    if (lock.isNotEmpty) await _applyLockScreen(lock.last);
  }

  /// Plasma's image wallpaper `FillMode` values (Qt's Image.FillMode).
  static int fillModeFor(FitMode fit) => switch (fit) {
    FitMode.stretch => 0,
    FitMode.fit => 1,
    FitMode.fill => 2,
    FitMode.centre => 6,
    FitMode.span => 2,
  };

  /// Wallpaper plugins that store the picture under the same `Image` and
  /// `FillMode` keys as Plasma's own image plugin, so a screen already using
  /// one keeps it. `a2n.blur` is "Blurred Wallpaper" (blurs when a window is
  /// active). Any other plugin is replaced by `org.kde.image`.
  static const imagePlugins = ['org.kde.image', 'a2n.blur'];

  /// A Plasma script that sets each listed screen's wallpaper. Every desktop
  /// on that screen is updated (one per activity). Prints how many screens it
  /// updated. A [plugin] (one of [imagePlugins]) is used on every screen;
  /// without one, each screen keeps its plugin if it's in [imagePlugins].
  static String buildApplyScript(Map<int, Assignment> perScreen, {String? plugin}) {
    assert(plugin == null || imagePlugins.contains(plugin));
    final config = {
      for (final MapEntry(key: index, value: a) in perScreen.entries)
        '$index': {
          'image': Uri.file(a.imagePath).toString(),
          'fill': fillModeFor(a.fit),
        },
    };
    return '''
var assignments = ${jsonEncode(config)};
var imagePlugins = ${jsonEncode(imagePlugins)};
var forcedPlugin = ${jsonEncode(plugin)};
var desktopList = desktops();
var updated = {};
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  var a = assignments[String(d.screen)];
  if (!a) continue;
  var plugin = forcedPlugin ||
      (imagePlugins.indexOf(d.wallpaperPlugin) >= 0 ? d.wallpaperPlugin : "org.kde.image");
  if (d.wallpaperPlugin != plugin) d.wallpaperPlugin = plugin;
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  d.writeConfig("Image", a.image);
  d.writeConfig("FillMode", a.fill);
  updated[d.screen] = true;
}
print(JSON.stringify({applied: Object.keys(updated).length}));
''';
  }

  /// Puts Waywallen's plugin on the given screens (index -> display name), so
  /// Waywallen can draw on them. Returns the screens that changed (switched
  /// plugin or display name): their Waywallen display reconnects, and
  /// Waywallen then puts back whatever it last showed there.
  Future<Set<int>> useWaywallen(Map<int, String> displayNames) async {
    if (displayNames.isEmpty) return const {};
    final json = _decodeObject(await _eval(buildWaywallenScript(displayNames)));
    final screens = json['screens'];
    if (screens is! int || screens < displayNames.length) {
      throw WallpaperSetterException(
        'Plasma only switched ${screens ?? 0} of ${displayNames.length} screens to Waywallen.',
      );
    }
    return {for (final i in json['changed'] as List? ?? const []) (i as num).toInt()};
  }

  /// See [useWaywallen]. The display name is written before the plugin is
  /// switched, so the plugin starts with it rather than renaming itself
  /// straight afterwards (each rename reconnects the display).
  static String buildWaywallenScript(Map<int, String> displayNames) => '''
var names = ${jsonEncode({for (final MapEntry(key: i, value: n) in displayNames.entries) '$i': n})};
var plugin = ${jsonEncode(waywallenPlugin)};
var seen = {};
var changed = {};
var desktopList = desktops();
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  var name = names[String(d.screen)];
  if (name === undefined) continue;
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  if (d.readConfig("DisplayName") != name) {
    d.writeConfig("DisplayName", name);
    changed[d.screen] = true;
  }
  if (d.wallpaperPlugin != plugin) {
    d.wallpaperPlugin = plugin;
    changed[d.screen] = true;
  }
  seen[d.screen] = true;
}
print(JSON.stringify({screens: Object.keys(seen).length, changed: Object.keys(changed).map(Number)}));
''';

  /// Records in each screen's Waywallen settings (as `Image`, the key image
  /// wallpapers use) a still of what it plays, so tools that take colours
  /// from the wallpaper image have one. Waywallen itself ignores the key.
  /// Screens not on Waywallen are left alone. [images] are file paths by
  /// Plasma screen index.
  Future<void> setWaywallenImages(Map<int, String> images) async {
    if (images.isEmpty) return;
    await _eval(buildWaywallenImageScript(images));
  }

  /// See [setWaywallenImages]. Unchanged values aren't written again, which
  /// would wake config watchers for nothing.
  static String buildWaywallenImageScript(Map<int, String> images) => '''
var images = ${jsonEncode({for (final MapEntry(key: i, value: path) in images.entries) '$i': Uri.file(path).toString()})};
var plugin = ${jsonEncode(waywallenPlugin)};
var written = [];
var desktopList = desktops();
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  var image = images[String(d.screen)];
  if (image === undefined || d.wallpaperPlugin != plugin) continue;
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  if (d.readConfig("Image") != image) {
    d.writeConfig("Image", image);
    written.push(d.screen);
  }
}
print(JSON.stringify({written: written}));
''';

  /// Puts our own plugin on the given screens (Plasma screen index ->
  /// what to show), with the settings it plays from. [renderer] is the
  /// renderer it starts for scenes; [volume] (0–100) and [muted] are for
  /// videos and web pages, and [audioResponse] lets scenes listen to what
  /// the computer plays.
  Future<void> useOwnPlugin(
    Map<int, PluginWallpaper> perScreen, {
    required String renderer,
    required int volume,
    required bool muted,
    bool audioResponse = true,
  }) async {
    if (perScreen.isEmpty) return;
    final json = _decodeObject(
      await _eval(
        buildOwnPluginScript(perScreen, renderer: renderer, volume: volume, muted: muted, audioResponse: audioResponse),
      ),
    );
    final screens = json['screens'];
    if (screens is! int || screens < perScreen.length) {
      throw WallpaperSetterException('Plasma only switched ${screens ?? 0} of ${perScreen.length} screens.');
    }
  }

  /// See [useOwnPlugin]. Settings are written before the plugin is switched,
  /// so it starts with them; unchanged values aren't written again, which
  /// would make it reload for nothing.
  static String buildOwnPluginScript(
    Map<int, PluginWallpaper> perScreen, {
    required String renderer,
    required int volume,
    required bool muted,
    bool audioResponse = true,
  }) => '''
var wallpapers = ${jsonEncode({for (final MapEntry(key: i, value: w) in perScreen.entries) '$i': w.toConfig()})};
var shared = ${jsonEncode({'Renderer': renderer, 'Volume': volume.clamp(0, 100), 'Muted': muted, 'AudioResponse': audioResponse})};
var plugin = ${jsonEncode(ownPlugin)};
var seen = 0;
var desktopList = desktops();
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  var w = wallpapers[String(d.screen)];
  if (w === undefined) continue;
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  var settings = [w, shared];
  for (var j = 0; j < settings.length; j++) {
    for (var key in settings[j]) {
      if (String(d.readConfig(key)) != String(settings[j][key])) d.writeConfig(key, settings[j][key]);
    }
  }
  if (d.wallpaperPlugin != plugin) d.wallpaperPlugin = plugin;
  seen++;
}
print(JSON.stringify({screens: seen}));
''';

  /// Sets the sound of videos and web pages on every screen showing our
  /// plugin. Screens on other plugins are left alone.
  Future<void> setOwnPluginSound({required int volume, required bool muted}) async {
    await _eval(buildOwnPluginSoundScript(volume: volume, muted: muted));
  }

  static String buildOwnPluginSoundScript({required int volume, required bool muted}) =>
      buildOwnPluginSettingsScript({'Volume': volume.clamp(0, 100), 'Muted': muted});

  /// Writes plugin settings (`main.xml` keys) on every screen showing our
  /// plugin, or only those showing [source]. Screens on other plugins are
  /// left alone.
  Future<void> setOwnPluginSettings(Map<String, Object> settings, {String? source}) async {
    await _eval(buildOwnPluginSettingsScript(settings, source: source));
  }

  static String buildOwnPluginSettingsScript(Map<String, Object> settings, {String? source}) => '''
var settings = ${jsonEncode(settings)};
var plugin = ${jsonEncode(ownPlugin)};
var source = ${jsonEncode(source)};
var desktopList = desktops();
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  if (d.wallpaperPlugin != plugin) continue;
  d.currentConfigGroup = ["Wallpaper", plugin, "General"];
  if (source !== null && String(d.readConfig("Source")) != source) continue;
  for (var key in settings) {
    if (String(d.readConfig(key)) != String(settings[key])) d.writeConfig(key, settings[key]);
  }
}
''';

  static const screensScript = '''
var s = [];
for (var i = 0; i < screenCount; i++) {
  var g = screenGeometry(i);
  s.push({i: i, x: g.x, y: g.y, w: g.width, h: g.height});
}
print(JSON.stringify(s));
''';

  /// Each screen's wallpaper plugin, by screen index.
  static const pluginsScript = '''
var plugins = {};
var desktopList = desktops();
for (var i = 0; i < desktopList.length; i++) {
  var d = desktopList[i];
  if (d.screen >= 0) plugins[d.screen] = d.wallpaperPlugin;
}
print(JSON.stringify({plugins: plugins}));
''';

  /// The wallpaper plugin each screen uses now, by target id.
  Future<Map<String, String>> wallpaperPlugins() async {
    final plugins = _decodeObject(await _eval(pluginsScript))['plugins'];
    if (plugins is! Map) return const {};
    return {
      for (final s in await screens())
        if (plugins['${s.index}'] case final String plugin) s.target.id: plugin,
    };
  }

  static List<PlasmaGeometry> parsePlasmaScreens(String json) => [
    for (final s in (jsonDecode(json) as List).cast<Map<String, Object?>>())
      (
        index: s['i']! as int,
        x: s['x']! as int,
        y: s['y']! as int,
        width: s['w']! as int,
        height: s['h']! as int,
      ),
  ];

  static List<KScreenOutput> parseKScreenOutputs(String json) {
    final data = jsonDecode(json) as Map<String, Object?>;
    final outputs = <KScreenOutput>[];
    for (final o in (data['outputs'] as List? ?? const []).cast<Map<String, Object?>>()) {
      if (o['enabled'] != true || o['connected'] != true) continue;
      final pos = (o['pos'] as Map).cast<String, Object?>();
      final size = (o['size'] as Map).cast<String, Object?>();
      var (w, h) = (size['width']! as int, size['height']! as int);
      // Rotated 90° (2 = left, 8 = right): the screen is taller than wide.
      if (o['rotation'] == 2 || o['rotation'] == 8) (w, h) = (h, w);
      outputs.add(
        KScreenOutput(
          name: o['name']! as String,
          x: pos['x']! as int,
          y: pos['y']! as int,
          width: w,
          height: h,
          isPrimary: o['priority'] == 1,
        ),
      );
    }
    return outputs;
  }

  /// Pairs Plasma's screens with kscreen's monitors by position, and names
  /// them by where they sit ("Left monitor (DP-1)").
  static List<PlasmaScreen> matchScreens(
    List<PlasmaGeometry> plasma,
    List<KScreenOutput> outputs,
  ) {
    final sorted = [...plasma]
      ..sort((a, b) => a.x != b.x ? a.x.compareTo(b.x) : a.y.compareTo(b.y));
    final stackedVertically = sorted.length == 2 && sorted[0].x == sorted[1].x;
    final positions = switch (sorted.length) {
      1 => const [''],
      2 when stackedVertically => const ['Top ', 'Bottom '],
      2 => const ['Left ', 'Right '],
      3 => const ['Left ', 'Centre ', 'Right '],
      _ => null,
    };
    return [
      for (final (i, s) in sorted.indexed)
        _screen(
          s,
          outputs.where((o) => o.x == s.x && o.y == s.y).firstOrNull,
          positions == null ? 'Monitor ${i + 1}' : '${positions[i]}monitor',
        ),
    ];
  }

  static PlasmaScreen _screen(PlasmaGeometry s, KScreenOutput? out, String place) {
    final label = place[0].toUpperCase() + place.substring(1);
    return PlasmaScreen(
      index: s.index,
      target: DisplayTarget(
        id: out?.name ?? 'screen-${s.index}',
        label: out == null ? label : '$label (${out.name})',
        width: out?.width ?? s.width,
        height: out?.height ?? s.height,
        isPrimary: out?.isPrimary ?? s.index == 0,
      ),
    );
  }

  Future<List<PlasmaGeometry>> _plasmaScreens() async {
    final output = await _eval(screensScript);
    try {
      return parsePlasmaScreens(output);
    } on Object catch (e) {
      throw WallpaperSetterException('Plasma sent an unexpected screen list.', cause: e);
    }
  }

  /// Monitor names and physical sizes. Empty if kscreen-doctor isn't
  /// available; screens then get generic names and logical sizes.
  Future<List<KScreenOutput>> _kscreenOutputs() async {
    try {
      final result = await _run('kscreen-doctor', ['-j']);
      if (result.exitCode != 0) {
        _log.warning('kscreen-doctor failed: ${result.stderr}');
        return const [];
      }
      return parseKScreenOutputs(result.stdout as String);
    } on ProcessException catch (e) {
      _log.warning('kscreen-doctor not available: $e');
    } on Object catch (e) {
      _log.warning('Unreadable kscreen-doctor output: $e');
    }
    return const [];
  }

  Future<void> _applyLockScreen(Assignment a) async {
    final url = Uri.file(a.imagePath).toString();
    const greeter = ['--file', 'kscreenlockerrc', '--group', 'Greeter'];
    const image = [...greeter, '--group', 'Wallpaper', '--group', 'org.kde.image', '--group', 'General'];
    await _kwrite([...greeter, '--key', 'WallpaperPlugin', 'org.kde.image']);
    await _kwrite([...image, '--key', 'Image', url]);
    await _kwrite([...image, '--key', 'PreviewImage', url]);
    await _kwrite([...image, '--key', 'FillMode', '${fillModeFor(a.fit)}']);
    _log.info('Set lock screen wallpaper');
  }

  Future<void> _kwrite(List<String> args) async {
    final ProcessResult result;
    try {
      result = await _run('kwriteconfig6', args);
    } on ProcessException catch (e) {
      throw WallpaperSetterException(
        "Couldn't find kwriteconfig6, which is needed to set the lock screen.",
        cause: e,
      );
    }
    if (result.exitCode != 0) {
      throw WallpaperSetterException('kwriteconfig6 failed: ${result.stderr}'.trim());
    }
  }

  Future<String> _eval(String script) async {
    try {
      return await _shell.evaluateScript(script);
    } on Object catch (e) {
      throw WallpaperSetterException(
        "Couldn't talk to Plasma. Is plasmashell running?",
        cause: e,
      );
    }
  }

  static Map<String, Object?> _decodeObject(String json) {
    try {
      final value = jsonDecode(json);
      return value is Map ? value.cast<String, Object?>() : const {};
    } on FormatException {
      return const {};
    }
  }
}

/// What our own plugin shows on one screen.
final class PluginWallpaper {
  const PluginWallpaper({required this.kind, required this.source, this.still, this.silent = false, this.properties = const {}});

  /// `image`, `video`, `web` or `scene`.
  final String kind;

  /// The image, video or web page file, or the scene's project folder.
  final String source;

  /// An image shown until [source] plays, and on the lock screen.
  final String? still;

  /// Its own sound is kept off, whatever the plugin's volume and mute say.
  final bool silent;

  /// The user's values for its own settings, over its project.json's.
  final Map<String, Object?> properties;

  Map<String, Object> toConfig() => {
    'Kind': kind,
    'Source': source,
    'Image': still ?? '',
    'Silent': silent,
    'Properties': properties.isEmpty ? '' : jsonEncode(properties),
  };

  @override
  bool operator ==(Object other) =>
      other is PluginWallpaper &&
      other.kind == kind &&
      other.source == source &&
      other.still == still &&
      other.silent == silent &&
      jsonEncode(other.properties) == jsonEncode(properties);

  @override
  int get hashCode => Object.hash(kind, source, still, silent, jsonEncode(properties));

  @override
  String toString() => 'PluginWallpaper($kind, $source)';
}
