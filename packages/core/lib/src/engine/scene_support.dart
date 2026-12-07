import 'dart:convert';
import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../setters/linux/kde_setter.dart';

final _log = Logger('SceneSupport');

/// Whether the built-in renderer can draw a scene as Wallpaper Engine would.
final class SceneSupport {
  const SceneSupport(this.reasons, {this.sounds = 0});

  /// Why it can't; empty when it can.
  final List<String> reasons;

  /// Its sound objects (0 from renderers too old to say).
  final int sounds;

  bool get supported => reasons.isEmpty;

  @override
  String toString() => supported ? 'supported' : 'unsupported (${reasons.join('; ')})';
}

/// Asks the renderer which scenes it can draw (`wallpaper-fetcher-renderer
/// check DIR...`, one JSON line per scene). The renderer is strict: a scene
/// passes only if everything it uses is handled.
///
/// Answers are kept until the scene's files or the renderer change. A failed
/// check counts as unsupported and isn't kept.
class SceneSupportChecker {
  SceneSupportChecker({ProcessRunner? runProcess}) : _run = runProcess ?? Process.run;

  final ProcessRunner _run;
  final _cache = <String, ({String stamp, SceneSupport support})>{};

  /// What the renderer at [renderer] says about each scene folder in [folders].
  Future<Map<String, SceneSupport>> check(String renderer, Iterable<String> folders) async {
    final out = <String, SceneSupport>{};
    final stamps = <String, String>{};
    final rendererStamp = await _modified(renderer);
    for (final folder in folders.toSet()) {
      final stamp =
          '$rendererStamp ${await _modified(p.join(folder, 'project.json'))} '
          '${await _modified(p.join(folder, 'scene.pkg'))} ${await _modified(p.join(folder, 'scene.json'))}';
      final cached = _cache[folder];
      if (cached != null && cached.stamp == stamp) {
        out[folder] = cached.support;
      } else {
        stamps[folder] = stamp;
      }
    }
    if (stamps.isEmpty) return out;

    final ProcessResult result;
    try {
      result = await _run(renderer, ['check', ...stamps.keys]);
    } on Object catch (e) {
      _log.warning("Couldn't run the scene check: $e");
      for (final folder in stamps.keys) {
        out[folder] = SceneSupport(["the renderer's check didn't run: $e"]);
      }
      return out;
    }
    final answers = <String, SceneSupport>{};
    if (result.exitCode == 0) {
      for (final line in LineSplitter.split('${result.stdout}')) {
        try {
          final json = jsonDecode(line);
          if (json is! Map<String, Object?> || json['project'] is! String) continue;
          answers[json['project']! as String] = SceneSupport(
            [for (final r in json['reasons'] as List? ?? const []) '$r'],
            sounds: switch (json['sounds']) {
              final int n => n,
              _ => 0,
            },
          );
        } on FormatException {
          continue;
        }
      }
    } else {
      _log.warning('The scene check failed (${result.exitCode}): ${result.stderr}');
    }
    for (final MapEntry(key: folder, value: stamp) in stamps.entries) {
      final answer = answers[folder];
      if (answer == null) {
        out[folder] = const SceneSupport(["the renderer's check gave no answer"]);
        continue;
      }
      _cache[folder] = (stamp: stamp, support: answer);
      out[folder] = answer;
    }
    return out;
  }

  static Future<String> _modified(String path) async {
    try {
      final stat = await File(path).stat();
      return stat.type == FileSystemEntityType.notFound ? '-' : '${stat.modified.microsecondsSinceEpoch}:${stat.size}';
    } on FileSystemException {
      return '-';
    }
  }
}
