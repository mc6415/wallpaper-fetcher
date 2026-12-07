import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../setters/linux/kde_setter.dart' show ProcessRunner;
import '../setters/linux/tools.dart' show onPath;

final _log = Logger('RendererAudio');

/// One Waywallen renderer's sound, as the sound server sees it.
final class RendererStream {
  const RendererStream({required this.index, required this.volume, this.muted = false});

  /// The sound server's id for it (`pactl` sink-input index).
  final int index;

  /// Percent, as the desktop's volume control shows it (100 is full).
  final int volume;
  final bool muted;

  @override
  String toString() => 'RendererStream($index, $volume%${muted ? ', muted' : ''})';
}

/// The sound Waywallen's renderers make. Each plays through PipeWire (or
/// PulseAudio) as app id [appId], whatever it is playing; WirePlumber keeps
/// that app's last level and gives it to the next renderer. Its level goes
/// through `pactl`, like the desktop's own volume control.
class RendererAudio {
  RendererAudio({ProcessRunner? runProcess, Map<String, String>? environment})
    : _run = runProcess ?? Process.run,
      _env = environment ?? Platform.environment;

  static const appId = 'org.waywallen.renderer';

  final ProcessRunner _run;
  final Map<String, String> _env;

  bool get available => onPath('pactl', _env);

  /// The renderers making sound now.
  Future<List<RendererStream>> streams() async {
    if (!available) return const [];
    final result = await _run('pactl', ['-f', 'json', 'list', 'sink-inputs']);
    if (result.exitCode != 0) {
      _log.warning('pactl list failed: ${'${result.stderr}'.trim()}');
      return const [];
    }
    final Object? json;
    try {
      json = jsonDecode('${result.stdout}');
    } on FormatException catch (e) {
      _log.warning('pactl sent something unexpected: $e');
      return const [];
    }
    return [
      if (json is List)
        for (final s in json.whereType<Map<Object?, Object?>>())
          if (s['properties'] case {'application.id': appId})
            if (s['index'] case final num index)
              RendererStream(index: index.toInt(), volume: _percent(s['volume']), muted: s['mute'] == true),
    ];
  }

  /// Sets every renderer in [streams] to [percent].
  Future<void> setVolume(Iterable<RendererStream> streams, int percent) async {
    for (final s in streams) {
      await _pactl(['set-sink-input-volume', '${s.index}', '$percent%']);
    }
  }

  Future<void> unmute(Iterable<RendererStream> streams) async {
    for (final s in streams) {
      await _pactl(['set-sink-input-mute', '${s.index}', '0']);
    }
  }

  /// The level WirePlumber will give the next renderer, from its saved
  /// state; null if it has none.
  Future<int?> remembered() async {
    final stateHome = _env['XDG_STATE_HOME'] ?? p.join(_env['HOME'] ?? '', '.local', 'state');
    final file = File(p.join(stateHome, 'wireplumber', 'stream-properties'));
    try {
      if (!await file.exists()) return null;
      return rememberedIn(await file.readAsString());
    } on FileSystemException {
      return null;
    }
  }

  /// [remembered] from the text of WirePlumber's `stream-properties`, whose
  /// line for the renderers reads like
  /// `Output/Audio:application.id:org.waywallen.renderer={"mute":false,
  /// "volume":1.0, "channelVolumes":[0.125, 0.125], ...}`. Volumes there are
  /// linear: the cube of the fraction the volume control shows.
  static int? rememberedIn(String state) {
    const prefix = 'Output/Audio:application.id:$appId=';
    for (final line in const LineSplitter().convert(state)) {
      if (!line.startsWith(prefix)) continue;
      try {
        final json = jsonDecode(line.substring(prefix.length));
        if (json is! Map) return null;
        final volume = (json['volume'] as num?)?.toDouble() ?? 1;
        final channels = [for (final c in json['channelVolumes'] as List? ?? const []) if (c is num) c.toDouble()];
        final linear = volume * (channels.isEmpty ? 1 : channels.reduce(max));
        return (pow(linear, 1 / 3) * 100).round();
      } on Object {
        return null;
      }
    }
    return null;
  }

  // {"front-left": {"value": 65536, "value_percent": "100%", ...}, ...}
  static int _percent(Object? volume) {
    final values = [
      if (volume is Map)
        for (final channel in volume.values)
          if (channel case {'value': final num value}) value / 65536 * 100,
    ];
    return values.isEmpty ? 100 : values.reduce(max).round();
  }

  Future<void> _pactl(List<String> arguments) async {
    final result = await _run('pactl', arguments);
    // A renderer can stop between listing and changing it; nothing to do.
    if (result.exitCode != 0) _log.info('pactl ${arguments.join(' ')}: ${'${result.stderr}'.trim()}');
  }
}
