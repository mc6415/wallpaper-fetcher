import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import 'engine_wallpaper.dart';
import 'steamcmd.dart';

final _log = Logger('EngineLibrary');

/// Wallpaper Engine items found on disk: Steam Workshop subscriptions, the
/// built-in projects and your own, in every Steam library folder, and the
/// Workshop items the app downloaded itself ([SteamCmd]).
///
/// What Waywallen's library gives the Waywallen player, for the built-in
/// player, which doesn't need Waywallen.
class EngineLibrary {
  EngineLibrary({Map<String, String>? environment, this._steamDirs, this._downloadDirs, this._steamcmdRoot})
    : _env = environment ?? Platform.environment;

  final Map<String, String> _env;
  final List<String>? _steamDirs;
  final List<String>? _downloadDirs;
  final String? _steamcmdRoot;

  String get _steamcmd => _steamcmdRoot ?? SteamCmd.defaultRoot(_env);

  /// Where the app installs Wallpaper Engine itself ([SteamCmd.engineDir]).
  String get appEngineDir => SteamCmd.engineDirIn(_steamcmd);

  /// Folders of Workshop items downloaded by the app, each in a folder
  /// named by its id.
  List<String> get downloadDirs => _downloadDirs ?? [SteamCmd.contentDirIn(SteamCmd.defaultRoot(_env))];

  static const appId = '431960';

  /// Where Steam usually lives: native, the Debian/Ubuntu symlink, Flatpak.
  List<String> get steamDirs {
    if (_steamDirs case final dirs?) return dirs;
    final home = _env['HOME'] ?? '';
    final data = _env['XDG_DATA_HOME'] ?? p.join(home, '.local', 'share');
    return [
      p.join(data, 'Steam'),
      p.join(home, '.steam', 'steam'),
      p.join(home, '.var', 'app', 'com.valvesoftware.Steam', '.local', 'share', 'Steam'),
    ];
  }

  /// Every Steam library folder: the Steam folders themselves and the ones
  /// listed in their `libraryfolders.vdf`, each once.
  Future<List<String>> libraries() async {
    final seen = <String>{};
    final out = <String>[];
    Future<void> add(String dir) async {
      if (!await Directory(dir).exists()) return;
      final real = await Directory(dir).resolveSymbolicLinks();
      if (seen.add(real)) out.add(real);
    }

    for (final steam in steamDirs) {
      await add(steam);
      final vdf = File(p.join(steam, 'steamapps', 'libraryfolders.vdf'));
      if (!await vdf.exists()) continue;
      for (final path in parseLibraryFolders(await vdf.readAsString())) {
        await add(path);
      }
    }
    return out;
  }

  /// Whether Workshop item [workshopId] is only among the app's own
  /// downloads, in no Steam library, so Waywallen (which reads Steam's)
  /// doesn't have it.
  Future<bool> onlyDownloaded(String workshopId) async {
    if (!downloadDirs.any((d) => Directory(p.join(d, workshopId)).existsSync())) return false;
    for (final library in await libraries()) {
      if (await Directory(p.join(library, 'steamapps', 'workshop', 'content', appId, workshopId)).exists()) return false;
    }
    return true;
  }

  /// The installed Wallpaper Engine whose shared assets scenes use: one in
  /// a Steam library first, else the one the app installed; null if none.
  Future<({String dir, bool byApp})?> installedEngine() async {
    for (final library in await libraries()) {
      final dir = p.join(library, 'steamapps', 'common', 'wallpaper_engine');
      if (await Directory(p.join(dir, 'assets')).exists()) return (dir: dir, byApp: false);
    }
    final ours = appEngineDir;
    if (await File(SteamCmd.engineMarkerIn(_steamcmd)).exists() && await Directory(p.join(ours, 'assets')).exists()) {
      return (dir: ours, byApp: true);
    }
    return null;
  }

  /// The `"path"` entries of a `libraryfolders.vdf`.
  static List<String> parseLibraryFolders(String vdf) => [
    for (final m in RegExp(r'"path"\s+"((?:[^"\\]|\\.)*)"').allMatches(vdf)) m.group(1)!.replaceAll(r'\\', r'\'),
  ];

  /// Every item, by name. An item in both Steam's folders and the app's
  /// downloads is listed once, from Steam's.
  Future<List<EngineWallpaper>> wallpapers() async {
    final out = <EngineWallpaper>[];
    final keys = <String>{};
    final roots = <String, bool>{
      for (final library in await libraries()) ...{
        p.join(library, 'steamapps', 'workshop', 'content', appId): true,
        p.join(library, 'steamapps', 'common', 'wallpaper_engine', 'projects', 'defaultprojects'): false,
        p.join(library, 'steamapps', 'common', 'wallpaper_engine', 'projects', 'myprojects'): false,
      },
      for (final dir in downloadDirs) dir: true,
      // Wallpaper Engine's own, when the app installed it.
      p.join(appEngineDir, 'projects', 'defaultprojects'): false,
    };
    for (final MapEntry(key: root, value: workshop) in roots.entries) {
      final dir = Directory(root);
      if (!await dir.exists()) continue;
      await for (final entry in dir.list(followLinks: false)) {
        if (entry is! Directory) continue;
        final item = await read(entry.path, workshopId: workshop ? p.basename(entry.path) : null);
        if (item != null && keys.add(item.key)) out.add(item);
      }
    }
    out.sort((a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()));
    return out;
  }

  /// The item in [folder], from its `project.json`; null if there's no
  /// usable one. Wallpaper Engine writes these on Windows, so they may carry
  /// a byte order mark, and file names may differ in case.
  static Future<EngineWallpaper?> read(String folder, {String? workshopId}) async {
    final file = File(p.join(folder, 'project.json'));
    if (!await file.exists()) return null;
    try {
      var text = await file.readAsString();
      if (text.startsWith('﻿')) text = text.substring(1);
      final json = jsonDecode(text);
      if (json is! Map<String, Object?>) return null;
      final type = EngineType.parse(json['type'] as String?);
      final main = json['file'] is String ? await _find(folder, json['file']! as String) : null;
      // Scenes play from their folder (the renderer loads scene.pkg or the
      // loose files); videos and web pages from their file.
      final resource = switch (type) {
        EngineType.scene => folder,
        EngineType.video || EngineType.web => main,
        EngineType.other => null,
      };
      if (resource == null) return null;
      final preview = json['preview'] is String ? await _find(folder, json['preview']! as String) : null;
      final title = '${json['title'] ?? ''}'.trim();
      return EngineWallpaper(
        id: workshopId != null ? '${EngineRef.workshopPrefix}$workshopId' : '${EngineRef.filePrefix}$resource',
        name: title.isEmpty ? 'Untitled' : title,
        type: type,
        resource: resource,
        workshopId: workshopId,
        preview: preview,
        tags: [for (final t in (json['tags'] as List? ?? const [])) '$t'],
        description: '${json['description'] ?? ''}'.trim(),
        folder: folder,
      );
    } on Object catch (e) {
      _log.fine('Skipping $folder: $e');
      return null;
    }
  }

  /// [name] in [folder], matching case if the exact name isn't there.
  static Future<String?> _find(String folder, String name) async {
    final exact = File(p.join(folder, name));
    if (await exact.exists()) return exact.path;
    if (name.contains('/') || name.contains(r'\')) return null;
    await for (final entry in Directory(folder).list()) {
      if (p.basename(entry.path).toLowerCase() == name.toLowerCase()) return entry.path;
    }
    return null;
  }
}
