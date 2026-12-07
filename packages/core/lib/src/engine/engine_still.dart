import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../setters/linux/kde_setter.dart' show ProcessRunner;
import '../setters/linux/tools.dart' show onPath;
import '../util/app_paths.dart';
import 'engine_wallpaper.dart';

final _log = Logger('EngineStill');

/// A still image of a Wallpaper Engine item, for tools that take their
/// colours from the wallpaper (matugen and the like) and can't read a
/// scene or a video.
///
/// Videos give a full-size frame (with ffmpeg); scenes and web wallpapers
/// their Workshop preview, which is often small. An animated preview becomes
/// a PNG of its first frame. Made once, under the cache folder.
class EngineStills {
  EngineStills({ProcessRunner? runProcess, Map<String, String>? environment, this._directory})
    : _run = runProcess ?? Process.run,
      _env = environment ?? Platform.environment;

  final ProcessRunner _run;
  final Map<String, String> _env;
  final String? _directory;

  static const _videoTypes = {'.mp4', '.webm', '.mkv', '.mov', '.avi', '.m4v'};

  String get directory => _directory ?? p.join(AppPaths.cache(_env), 'engine-stills');

  bool get _ffmpeg => onPath('ffmpeg', _env);

  /// A still of [item], or null if there's none to be had.
  Future<String?> stillFor(EngineWallpaper item) async {
    final name = sha1.convert(utf8.encode(item.key)).toString().substring(0, 16);
    final resource = File(item.resource);
    if (_videoTypes.contains(p.extension(item.resource).toLowerCase()) && _ffmpeg && await resource.exists()) {
      final out = File(p.join(directory, '$name.jpg'));
      if (await _isNewer(out, resource)) return out.path;
      // A few seconds in, past any fade from black; short clips from the start.
      if (await _frame(resource.path, out, seek: '3') || await _frame(resource.path, out)) return out.path;
    }
    final preview = item.preview;
    if (preview == null || !await File(preview).exists()) return null;
    if (p.extension(preview).toLowerCase() != '.gif' || !_ffmpeg) return preview;
    final out = File(p.join(directory, '$name.png'));
    if (await _isNewer(out, File(preview))) return out.path;
    return await _frame(preview, out) ? out.path : preview;
  }

  Future<bool> _frame(String source, File out, {String? seek}) async {
    await out.parent.create(recursive: true);
    final result = await _run('ffmpeg', [
      '-y', '-loglevel', 'error', //
      if (seek != null) ...['-ss', seek],
      '-i', source,
      '-frames:v', '1',
      if (out.path.endsWith('.jpg')) ...['-q:v', '2'],
      out.path,
    ]);
    if (result.exitCode == 0 && await out.exists() && await out.length() > 0) return true;
    _log.info('No frame from $source${seek == null ? '' : ' at ${seek}s'}: ${'${result.stderr}'.trim()}');
    return false;
  }

  static Future<bool> _isNewer(File out, File source) async =>
      await out.exists() && (await out.lastModified()).isAfter(await source.lastModified());
}
