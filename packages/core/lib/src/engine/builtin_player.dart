import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../models/display_target.dart';
import '../settings/settings_store.dart';
import '../setters/linux/kde_setter.dart';
import '../setters/wallpaper_setter.dart';
import 'engine_library.dart';
import 'engine_player.dart';
import 'engine_properties.dart';
import 'engine_still.dart';
import 'engine_wallpaper.dart';
import 'scene_support.dart';

final _log = Logger('BuiltinPlayer');

/// Our Plasma wallpaper plugin and renderer, as shipped in the AppImage, and
/// their installed copies.
///
/// The AppImage holds them at `usr/lib/wallpaper-fetcher-plasma/<plugin id>/`
/// and `usr/lib/wallpaper-fetcher-renderer/wallpaper-fetcher-renderer`, next
/// to the app's and the command line's folders. They're copied out because
/// plasmashell loads the plugin from `~/.local/share/plasma/wallpapers`, and
/// the AppImage's mount path changes every run while the plugin needs a
/// fixed path to start the renderer from.
///
/// For development, `WALLPAPER_FETCHER_PLASMA_PACKAGE` (a built package,
/// from `plasma/build.sh`) and `WALLPAPER_FETCHER_RENDERER` override where
/// they're taken from.
class OwnPluginInstall {
  OwnPluginInstall({Map<String, String>? environment, String? executable, ProcessRunner? runProcess})
    : _env = environment ?? Platform.environment,
      _executable = executable ?? Platform.resolvedExecutable,
      _run = runProcess ?? Process.run;

  final Map<String, String> _env;
  final String _executable;
  final ProcessRunner _run;

  static const rendererName = 'wallpaper-fetcher-renderer';

  String get _dataHome => _env['XDG_DATA_HOME'] ?? p.join(_env['HOME'] ?? '', '.local', 'share');

  /// Where the plugin is installed for this user.
  String get installedPackage => p.join(_dataHome, 'plasma', 'wallpapers', KdeSetter.ownPlugin);

  /// Where the renderer is installed for this user.
  String get installedRenderer => p.join(_dataHome, 'wallpaper-fetcher', 'bin', rendererName);

  /// The shipped package and renderer, or null if this build has none.
  ({String package, String renderer})? get bundled {
    final package = _env['WALLPAPER_FETCHER_PLASMA_PACKAGE'];
    final renderer = _env['WALLPAPER_FETCHER_RENDERER'];
    if (package != null && renderer != null) return (package: package, renderer: renderer);
    // The app is at usr/lib/wallpaper-fetcher/, the command line at
    // usr/lib/wallpaper-fetcher-cli/bin/: look a few levels up.
    var dir = p.dirname(_executable);
    for (var i = 0; i < 3; i++) {
      final package = p.join(dir, 'wallpaper-fetcher-plasma', KdeSetter.ownPlugin);
      final renderer = p.join(dir, 'wallpaper-fetcher-renderer', rendererName);
      if (File(p.join(package, 'metadata.json')).existsSync() && File(renderer).existsSync()) {
        return (package: package, renderer: renderer);
      }
      dir = p.dirname(dir);
    }
    return null;
  }

  /// Whether the plugin can be used: shipped with this build, or installed.
  bool get available =>
      bundled != null ||
      (File(p.join(installedPackage, 'metadata.json')).existsSync() && File(installedRenderer).existsSync());

  /// Copies the shipped plugin and renderer into place where they differ
  /// from the installed ones, and returns the installed renderer's path.
  ///
  /// Each file is written beside its target and renamed over it, so a
  /// plasmashell that has the old module loaded keeps its copy intact.
  Future<String> install() async {
    final shipped = bundled;
    if (shipped == null) {
      if (available) return installedRenderer;
      throw WallpaperSetterException("This build doesn't include the built-in Wallpaper Engine player.");
    }
    final changed = await _syncDirectory(shipped.package, installedPackage);
    if (await _syncFile(File(shipped.renderer), File(installedRenderer))) {
      final chmod = await _run('chmod', ['755', installedRenderer]);
      if (chmod.exitCode != 0) throw WallpaperSetterException("Couldn't make the renderer executable: ${chmod.stderr}");
      changed.add(installedRenderer);
    }
    if (changed.isNotEmpty) _log.info('Installed ${changed.length} files of the Plasma plugin and renderer');
    return installedRenderer;
  }

  /// Makes [to] hold exactly [from]'s files; returns the ones written.
  Future<List<String>> _syncDirectory(String from, String to) async {
    final written = <String>[];
    final wanted = <String>{};
    await for (final entry in Directory(from).list(recursive: true, followLinks: false)) {
      if (entry is! File) continue;
      final relative = p.relative(entry.path, from: from);
      wanted.add(relative);
      if (await _syncFile(entry, File(p.join(to, relative)))) written.add(relative);
    }
    // Files an older version had.
    if (!await Directory(to).exists()) return written;
    await for (final entry in Directory(to).list(recursive: true, followLinks: false)) {
      if (entry is File && !wanted.contains(p.relative(entry.path, from: to))) await entry.delete();
    }
    return written;
  }

  /// Copies [from] over [to] unless they're the same; true if it copied.
  static Future<bool> _syncFile(File from, File to) async {
    if (await to.exists() && await _same(from, to)) return false;
    await to.parent.create(recursive: true);
    final temporary = File('${to.path}.new-$pid');
    await from.copy(temporary.path);
    await temporary.rename(to.path);
    return true;
  }

  static Future<bool> _same(File a, File b) async {
    if (await a.length() != await b.length()) return false;
    final (x, y) = (await a.readAsBytes(), await b.readAsBytes());
    for (var i = 0; i < x.length; i++) {
      if (x[i] != y[i]) return false;
    }
    return true;
  }
}

/// KDE Plasma without Waywallen: our own wallpaper plugin plays videos and
/// web pages itself, and scenes through wallpaper-fetcher-renderer. Items
/// are found on disk ([EngineLibrary]).
///
/// On its own with `WALLPAPER_FETCHER_ENGINE=builtin`; otherwise
/// [KdeAutoPlayer] uses it for what the renderer draws faithfully (it
/// doesn't draw every scene yet, see docs/SCENE_RENDERER.md).
class KdeBuiltinPlayer implements EnginePlayer {
  KdeBuiltinPlayer(
    this._kde, {
    EngineLibrary? library,
    OwnPluginInstall? install,
    EngineStills? stills,
    SceneSupportChecker? checker,
    this._settings,
  }) : _library = library ?? EngineLibrary(),
       _install = install ?? OwnPluginInstall(),
       _stills = stills ?? EngineStills(),
       _checker = checker ?? SceneSupportChecker();

  final KdeSetter _kde;
  final EngineLibrary _library;
  final OwnPluginInstall _install;
  final EngineStills _stills;
  final SceneSupportChecker _checker;
  final SettingsStore? _settings;

  @override
  Future<EngineAvailability> availability() async =>
      _install.available ? EngineAvailability.ready : EngineAvailability.builtinMissing;

  /// Where its items come from.
  EngineLibrary get library => _library;

  @override
  Future<List<EngineWallpaper>> wallpapers() => _library.wallpapers();

  /// Nothing to start: the plugin starts the renderer when it needs it.
  @override
  Future<void> start() async {}

  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async {
    if (assignments.isEmpty) return;
    for (final target in assignments.keys) {
      if (target.surface != TargetSurface.home) {
        throw WallpaperSetterException("Wallpaper Engine items can't go on the lock screen.");
      }
    }
    final renderer = await _install.install();
    final screens = {for (final s in await _kde.screens()) s.target.id: s.index};
    final items = {for (final w in await _library.wallpapers()) w.key: w};
    final perScreen = <int, PluginWallpaper>{};
    final silenced = await _silenced();
    final chosen = await _chosen();
    for (final MapEntry(key: target, value: ref) in assignments.entries) {
      final index = screens[target.id] ?? (throw WallpaperSetterException('${target.label} is no longer connected.'));
      final item =
          items[ref.key] ?? (throw WallpaperSetterException("${ref.name} isn't in your Steam library any more."));
      final kind = switch (item.type) {
        EngineType.scene => 'scene',
        EngineType.video => 'video',
        EngineType.web => 'web',
        EngineType.other => throw WallpaperSetterException("${item.name} isn't a scene, video or web page."),
      };
      perScreen[index] = PluginWallpaper(
        kind: kind,
        source: item.resource,
        still: await _still(item),
        silent: silenced.contains(item.key),
        properties: chosen[item.key] ?? const {},
      );
    }
    final sound = await this.sound();
    await _kde.useOwnPlugin(
      perScreen,
      renderer: renderer,
      volume: sound.volume ?? 100,
      muted: sound.muted,
      audioResponse: await audioResponse() ?? true,
    );
  }

  /// Whether each of [items] would play as Wallpaper Engine plays it, by
  /// key. Videos and web pages always do; the renderer checks scenes.
  Future<Map<String, SceneSupport>> support(Iterable<EngineRef> items) async {
    final library = {for (final w in await _library.wallpapers()) w.key: w};
    final out = <String, SceneSupport>{};
    final scenes = <String, String>{};
    for (final ref in items) {
      final item = library[ref.key];
      if (item == null) {
        out[ref.key] = const SceneSupport(["it isn't in the Steam library"]);
      } else if (item.type == EngineType.scene) {
        scenes[ref.key] = item.resource;
      } else {
        out[ref.key] = SceneSupport([if (item.type == EngineType.other) "it isn't a scene, video or web page"]);
      }
    }
    if (scenes.isNotEmpty) {
      final answers = await _checker.check(await _install.install(), scenes.values);
      for (final MapEntry(key: key, value: folder) in scenes.entries) {
        out[key] = answers[folder] ?? const SceneSupport(["the renderer's check gave no answer"]);
      }
    }
    return out;
  }

  Future<String?> _still(EngineWallpaper item) async {
    try {
      return await _stills.stillFor(item);
    } on Object catch (e) {
      _log.info('No still for ${item.name}: $e');
      return null;
    }
  }

  /// Everything plays here; the reasons say why one may not look as in
  /// Wallpaper Engine.
  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async => {
    for (final MapEntry(:key, :value) in (await support(items)).entries)
      key: (renderer: EngineRenderer.builtin, reasons: value.reasons),
  };

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() => kdeScreenRenderers(_kde);

  @override
  Future<EngineSound> sound() async {
    final volume = int.tryParse(await _settings?.get(SettingsKeys.builtinEngineVolume) ?? '') ?? 100;
    // Muted until asked otherwise, as Wallpaper Engine starts.
    final muted = (await _settings?.get(SettingsKeys.builtinEngineMuted) ?? 'true') == 'true';
    return EngineSound(muted: muted, volume: volume);
  }

  @override
  Future<void> setVolume(int percent) async {
    percent = percent.clamp(0, 100);
    await _settings?.set(SettingsKeys.builtinEngineVolume, '$percent');
    await _kde.setOwnPluginSound(volume: percent, muted: (await sound()).muted);
  }

  @override
  Future<void> setMuted(bool muted) async {
    await _settings?.set(SettingsKeys.builtinEngineMuted, '$muted');
    await _kde.setOwnPluginSound(volume: (await sound()).volume ?? 100, muted: muted);
  }

  @override
  Future<bool?> audioResponse() async =>
      (await _settings?.get(SettingsKeys.builtinEngineAudioResponse) ?? 'true') == 'true';

  /// Applies to the screens now on our plugin (their scenes start again,
  /// to pick it up) and to those it's put on later.
  @override
  Future<void> setAudioResponse(bool on) async {
    await _settings?.set(SettingsKeys.builtinEngineAudioResponse, '$on');
    await _kde.setOwnPluginSettings({'AudioResponse': on});
  }

  /// Videos and web pages may have sound (it isn't known which until they
  /// play); scenes have a switch only if they have sound objects.
  @override
  Future<bool?> playsSound(EngineRef item) async {
    final found = await _item(item);
    if (found == null) return null;
    final hasSound = switch (found.type) {
      EngineType.video || EngineType.web => true,
      EngineType.scene => ((await support([item]))[item.key]?.sounds ?? 0) > 0,
      EngineType.other => false,
    };
    return hasSound ? !(await _silenced()).contains(item.key) : null;
  }

  /// Kept for whenever [item] plays, and applied now to screens showing it.
  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async {
    final found = await _item(item);
    if (found == null) throw WallpaperSetterException("${item.name} isn't in your Steam library any more.");
    final silenced = await _silenced();
    on ? silenced.remove(item.key) : silenced.add(item.key);
    await _settings?.set(SettingsKeys.builtinEngineSilent, jsonEncode(silenced.toList()..sort()));
    await _kde.setOwnPluginSettings({'Silent': !on}, source: found.resource);
  }

  /// From the item's project.json. Videos have none that our plugin uses.
  @override
  Future<List<EngineProperty>> properties(EngineRef item) async {
    final found = await _item(item);
    final folder = found?.folder;
    if (found == null || folder == null || found.type == EngineType.video || found.type == EngineType.other) {
      return const [];
    }
    final general = await _general(folder);
    final schema = general['properties'];
    if (schema is! Map<String, Object?>) return const [];
    return parseEngineProperties(
      schema,
      overrides: (await _chosen())[item.key] ?? const {},
      localization: _english(general['localization']),
    );
  }

  /// Kept for whenever [item] plays, and given now to screens showing it
  /// (a scene starts again with it; a web page is told).
  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async {
    if (values.isEmpty) return;
    final found = await _item(item);
    if (found == null) throw WallpaperSetterException("${item.name} isn't in your Steam library any more.");
    final all = await _chosen();
    final mine = {...?all[item.key]};
    final authors = {for (final p in await properties(item)) p.key: p.defaultValue};
    for (final MapEntry(:key, :value) in values.entries) {
      if (value == null || (authors.containsKey(key) && sameEngineValue(value, authors[key]))) {
        mine.remove(key);
      } else {
        mine[key] = value;
      }
    }
    if (mine.isEmpty) {
      all.remove(item.key);
    } else {
      all[item.key] = mine;
    }
    await _settings?.set(SettingsKeys.builtinEngineProperties, jsonEncode(all));
    await _kde.setOwnPluginSettings({'Properties': mine.isEmpty ? '' : jsonEncode(mine)}, source: found.resource);
  }

  /// project.json's `general`, or nothing.
  static Future<Map<String, Object?>> _general(String folder) async {
    try {
      var text = await File(p.join(folder, 'project.json')).readAsString();
      if (text.startsWith('\uFEFF')) text = text.substring(1);
      final json = jsonDecode(text);
      final general = json is Map ? json['general'] : null;
      return general is Map<String, Object?> ? general : const {};
    } on Object catch (e) {
      _log.info('No settings in $folder: $e');
      return const {};
    }
  }

  /// The project's English words for its `ui_` labels.
  static Map<String, Object?> _english(Object? localization) {
    if (localization is! Map) return const {};
    for (final MapEntry(:key, :value) in localization.entries) {
      if ('$key'.toLowerCase() == 'en-us' && value is Map<String, Object?>) return value;
    }
    return const {};
  }

  /// The user's values for items' settings, by item key.
  Future<Map<String, Map<String, Object?>>> _chosen() async {
    try {
      final json = jsonDecode(await _settings?.get(SettingsKeys.builtinEngineProperties) ?? '{}');
      if (json is! Map) return {};
      return {
        for (final MapEntry(:key, :value) in json.entries)
          if (value is Map<String, Object?>) '$key': value,
      };
    } on FormatException {
      return {};
    }
  }

  Future<EngineWallpaper?> _item(EngineRef ref) async {
    for (final w in await _library.wallpapers()) {
      if (w.key == ref.key) return w;
    }
    return null;
  }

  /// Keys of the items whose own sound is off.
  Future<Set<String>> _silenced() async {
    try {
      final json = jsonDecode(await _settings?.get(SettingsKeys.builtinEngineSilent) ?? '[]');
      return {if (json is List) for (final k in json) '$k'};
    } on FormatException {
      return {};
    }
  }
}
