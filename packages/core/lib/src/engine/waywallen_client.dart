import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';

import '../setters/linux/kde_setter.dart' show ProcessRunner;
import '../setters/linux/tools.dart' show onPath;
import '../setters/wallpaper_setter.dart';
import 'engine_wallpaper.dart';

final _log = Logger('Waywallen');

/// A Waywallen failure, worded for the user.
class WaywallenException extends WallpaperSetterException {
  WaywallenException(super.message, {super.cause, this.notRunning = false, this.notRegistered = false});

  /// The daemon isn't running (or isn't answering).
  final bool notRunning;

  /// The display id named was gone: displays re-register with a new id
  /// whenever their screen reconnects.
  final bool notRegistered;
}

/// A screen Waywallen can draw on.
final class WaywallenDisplay {
  const WaywallenDisplay({required this.id, required this.name, this.width = 0, this.height = 0});

  /// Changes every time the screen reconnects; look it up each time.
  final String id;
  final String name;
  final int width;
  final int height;

  @override
  String toString() => 'WaywallenDisplay($id, $name)';
}

/// Talks to the Waywallen daemon through its `waywallen-switch` command.
class WaywallenClient {
  WaywallenClient({ProcessRunner? runProcess, Map<String, String>? environment, this.executable = 'waywallen-switch'})
    : _run = runProcess ?? Process.run,
      _env = environment ?? Platform.environment;

  final ProcessRunner _run;
  final Map<String, String> _env;
  final String executable;

  /// Whether `waywallen-switch` is installed.
  bool get installed => executable.startsWith('/') ? File(executable).existsSync() : onPath(executable, _env);

  /// Whether the daemon answers.
  Future<bool> running() async {
    try {
      await _call(['status']);
      return true;
    } on WaywallenException catch (e) {
      if (!e.notRunning) _log.warning('Waywallen status failed: $e');
      return false;
    }
  }

  /// The Wallpaper Engine items in Waywallen's library, by name.
  Future<List<EngineWallpaper>> wallpapers() async {
    const pageSize = 1000;
    final items = <EngineWallpaper>[];
    for (var page = 0; ; page++) {
      final json = _object(await _call(['wallpaper', 'list', '--page', '$page', '--page-size', '$pageSize']));
      final list = (json['wallpapers'] as List? ?? const []).cast<Map<String, Object?>>();
      for (final entry in list) {
        final resource = '${entry['resource'] ?? ''}';
        if (EngineWallpaper.isFromWallpaperEngine(resource)) items.add(EngineWallpaper.fromWaywallen(entry));
      }
      final total = (json['count'] as num?)?.toInt() ?? 0;
      if (list.length < pageSize || (page + 1) * pageSize >= total) break;
    }
    items.sort((a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()));
    return items;
  }

  Future<List<WaywallenDisplay>> displays() async {
    final json = _object(await _call(['display', 'list']));
    return [
      for (final d in (json['displays'] as List? ?? const []).cast<Map<String, Object?>>())
        WaywallenDisplay(
          id: '${d['id']}',
          name: '${d['name'] ?? ''}',
          width: (d['width'] as num?)?.toInt() ?? 0,
          height: (d['height'] as num?)?.toInt() ?? 0,
        ),
    ];
  }

  /// Plays [item] on the displays with [displayIds].
  Future<void> apply(EngineRef item, List<String> displayIds) async {
    final which = switch ((item.workshopId, item.file)) {
      (final id?, _) => ['--external-id', id],
      (_, final file?) => ['--file', file],
      _ => throw WaywallenException('"${item.name}" has no Workshop id or file to play.'),
    };
    await _call(['wallpaper', 'apply', ...which, for (final id in displayIds) ...['--display', id]]);
    _log.info('Playing ${item.key} on displays ${displayIds.join(', ')}');
  }

  /// Whether Waywallen's own mute (all wallpaper sound) is on.
  Future<bool> muted() async => _object(await _call(['status']))['muted'] == true;

  Future<void> setMuted(bool muted) async {
    await _call([if (muted) 'mute' else 'unmute']);
    _log.info(muted ? 'Muted' : 'Unmuted');
  }

  /// A wallpaper's settings: what each one is (with its default `value`), and
  /// the ones changed from it. [wallpaperId] is Waywallen's id.
  Future<({Map<String, Object?> schema, Map<String, Object?> overrides})> properties(String wallpaperId) async {
    final json = _object(await _call(['property', 'list', wallpaperId]));
    return (schema: _embedded(json['schema_json']), overrides: _embedded(json['overrides_json']));
  }

  /// Changes one of a wallpaper's settings. Values are strings (`"false"`).
  Future<void> setProperty(String wallpaperId, String key, String value) async {
    await _call(['property', 'set', wallpaperId, key, value]);
    _log.info('Wallpaper $wallpaperId: $key = $value');
  }

  /// Puts one of a wallpaper's settings back to its default.
  Future<void> resetProperty(String wallpaperId, String key) async {
    await _call(['property', 'reset', wallpaperId, key]);
    _log.info('Wallpaper $wallpaperId: $key reset');
  }

  /// Opens Waywallen (its daemon and window), detached from this app.
  Future<void> start() async {
    try {
      await Process.start('waywallen', const [], mode: ProcessStartMode.detached);
    } on ProcessException catch (e) {
      throw WaywallenException("Couldn't start Waywallen. Is it installed?", cause: e);
    }
  }

  // Exit codes from `waywallen-switch --help`: 0 success, 2 usage,
  // 3 connection/protocol, 4 daemon error, 5 timeout.
  Future<String> _call(List<String> arguments) async {
    final ProcessResult result;
    try {
      result = await _run(executable, ['--json', ...arguments]);
    } on ProcessException catch (e) {
      throw WaywallenException("Couldn't run $executable. Is Waywallen installed?", cause: e);
    }
    if (result.exitCode == 0) return '${result.stdout}';
    final detail = '${result.stderr}'.trim().replaceFirst(RegExp(r'^waywallen-switch:\s*'), '');
    throw switch (result.exitCode) {
      3 => WaywallenException(
        "Waywallen isn't running. Open it from your app menu, then try again.",
        notRunning: true,
        cause: detail,
      ),
      5 => WaywallenException("Waywallen didn't answer in time.", cause: detail),
      _ => WaywallenException(
        'Waywallen: ${detail.isEmpty ? 'failed (exit code ${result.exitCode})' : detail}',
        notRegistered: detail.contains('not registered'),
      ),
    };
  }

  /// A JSON object Waywallen sends as a string inside its JSON; empty when
  /// there's none.
  static Map<String, Object?> _embedded(Object? json) {
    if (json is! String || json.trim().isEmpty) return const {};
    try {
      final value = jsonDecode(json);
      if (value is Map) return value.cast<String, Object?>();
    } on FormatException {
      // Treated as none.
    }
    return const {};
  }

  static Map<String, Object?> _object(String json) {
    try {
      final value = jsonDecode(json);
      if (value is Map) return value.cast<String, Object?>();
    } on FormatException catch (e) {
      throw WaywallenException('Waywallen sent something unexpected.', cause: e);
    }
    throw WaywallenException('Waywallen sent something unexpected.', cause: json);
  }
}
