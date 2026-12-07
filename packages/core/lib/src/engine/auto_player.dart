import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../models/display_target.dart';
import '../setters/wallpaper_setter.dart';
import 'builtin_player.dart';
import 'engine_player.dart';
import 'engine_properties.dart';
import 'engine_wallpaper.dart';

final _log = Logger('AutoPlayer');

/// KDE Plasma with both players: each item plays through our own plugin
/// when the renderer can draw it as Wallpaper Engine would, and through
/// Waywallen when it can't. Videos and web pages always play through ours.
///
/// Without our plugin everything goes to Waywallen; without Waywallen,
/// everything plays through ours, faithful or not, rather than not at all.
/// So do Workshop items the app downloaded itself, which Waywallen doesn't
/// have (it reads Steam's folders).
///
/// Opt-in for now (`WALLPAPER_FETCHER_ENGINE=auto`).
class KdeAutoPlayer implements EnginePlayer {
  KdeAutoPlayer(this._builtin, this._waywallen);

  final KdeBuiltinPlayer _builtin;
  final EnginePlayer _waywallen;

  /// The player each item last went to, by our key, with the item as that
  /// player knows it.
  final _routes = <String, ({EnginePlayer player, EngineRef ref})>{};

  /// Where each item last went, by key; for tests and diagnostics.
  Map<String, String> get played => {
    for (final MapEntry(:key, :value) in _routes.entries)
      key: identical(value.player, _builtin) ? 'builtin' : 'waywallen',
  };

  Future<bool> get _builtinReady async => await _builtin.availability() == EngineAvailability.ready;
  Future<bool> get _waywallenReady async {
    try {
      return await _waywallen.availability() == EngineAvailability.ready;
    } on Object catch (e) {
      _log.info('Waywallen not usable: $e');
      return false;
    }
  }

  @override
  Future<EngineAvailability> availability() async =>
      await _builtinReady ? EngineAvailability.ready : _waywallen.availability();

  @override
  Future<List<EngineWallpaper>> wallpapers() async =>
      await _builtinReady ? _builtin.wallpapers() : _waywallen.wallpapers();

  @override
  Future<void> start() => _waywallen.start();

  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async {
    if (assignments.isEmpty) return;
    for (final target in assignments.keys) {
      if (target.surface != TargetSurface.home) {
        throw WallpaperSetterException("Wallpaper Engine items can't go on the lock screen.");
      }
    }
    if (!await _builtinReady) {
      await _waywallen.play(assignments);
      for (final ref in assignments.values) {
        _routes[ref.key] = (player: _waywallen, ref: ref);
      }
      return;
    }

    final support = await _builtin.support(assignments.values.toSet());
    final ours = <DisplayTarget, EngineRef>{};
    final theirs = <DisplayTarget, EngineRef>{};
    bool? waywallenReady;
    for (final MapEntry(key: target, value: ref) in assignments.entries) {
      final s = support[ref.key];
      if (s == null || s.supported) {
        ours[target] = ref;
      } else if (await _waywallenHas(ref) && (waywallenReady ??= await _waywallenReady)) {
        _log.info('${ref.name} plays through Waywallen: ${s.reasons.join('; ')}');
        theirs[target] = ref;
      } else {
        _log.info(
          "${ref.name} plays through our renderer, though it may not look right, as Waywallen can't play it: "
          '${s.reasons.join('; ')}',
        );
        ours[target] = ref;
      }
    }

    // Each player leaves the other's screens alone. Try both, then report
    // the first failure.
    Object? failure;
    StackTrace? failureStack;
    for (final (player, part) in [(_builtin as EnginePlayer, ours), (_waywallen, theirs)]) {
      if (part.isEmpty) continue;
      try {
        final refs = identical(player, _waywallen) ? await _asWaywallenKnowsThem(part.values) : <String, EngineRef>{};
        await player.play({for (final MapEntry(:key, :value) in part.entries) key: refs[value.key] ?? value});
        for (final ref in part.values) {
          _routes[ref.key] = (player: player, ref: refs[ref.key] ?? ref);
        }
      } on Object catch (e, stack) {
        failure ??= e;
        failureStack ??= stack;
      }
    }
    if (failure != null) Error.throwWithStackTrace(failure, failureStack!);
  }

  /// Whether Waywallen can have [item]: not if it's a Workshop item only
  /// the app downloaded.
  Future<bool> _waywallenHas(EngineRef item) async =>
      item.workshopId == null || !await _builtin.library.onlyDownloaded(item.workshopId!);

  /// Waywallen's own refs for [items] that aren't from the Workshop, by our
  /// key. Those are keyed by path, and the paths differ: ours is the project
  /// folder with links resolved, Waywallen's its scene file as Steam's path
  /// has it. Workshop items share a key and need nothing.
  Future<Map<String, EngineRef>> _asWaywallenKnowsThem(Iterable<EngineRef> items) async {
    final byPath = {
      for (final ref in items)
        if (ref.workshopId == null && ref.file != null) _projectFolder(ref.file!): ref,
    };
    if (byPath.isEmpty) return {};
    final out = <String, EngineRef>{};
    for (final w in await _waywallen.wallpapers()) {
      if (w.workshopId != null) continue;
      if (byPath[_projectFolder(w.resource)] case final ours?) out[ours.key] = w.ref;
    }
    return out;
  }

  /// The project folder [path] is or is in, with links resolved.
  static String _projectFolder(String path) {
    final folder = FileSystemEntity.isFileSync(path) ? p.dirname(path) : path;
    try {
      return Directory(folder).resolveSymbolicLinksSync();
    } on FileSystemException {
      return p.normalize(folder);
    }
  }

  bool get _anyOnWaywallen => _routes.values.any((r) => identical(r.player, _waywallen));

  /// Waywallen's sound while something it plays makes sound, ours otherwise.
  @override
  Future<EngineSound> sound() async {
    if (_anyOnWaywallen && await _waywallenReady) {
      final theirs = await _waywallen.sound();
      if (theirs.playing) return theirs;
    }
    return _builtin.sound();
  }

  @override
  Future<void> setVolume(int percent) async {
    await _builtin.setVolume(percent);
    if (_anyOnWaywallen && await _waywallenReady) await _waywallen.setVolume(percent);
  }

  @override
  Future<void> setMuted(bool muted) async {
    await _builtin.setMuted(muted);
    if (_anyOnWaywallen && await _waywallenReady) await _waywallen.setMuted(muted);
  }

  /// Where [item]'s own settings live: the player it last played through,
  /// or, before it has played (since the app started), the one [play] would
  /// choose for it now.
  Future<({EnginePlayer player, EngineRef ref})> _routeFor(EngineRef item) async {
    if (_routes[item.key] case final route?) return route;
    final toWaywallen = (await routes([item]))[item.key]?.renderer == EngineRenderer.waywallen;
    if (!toWaywallen) return (player: _builtin, ref: item);
    return (player: _waywallen, ref: (await _asWaywallenKnowsThem([item]))[item.key] ?? item);
  }

  /// As [play] would send them now: to the built-in player when it draws
  /// them faithfully, or when Waywallen isn't there or doesn't have them
  /// (reasons say what may look wrong); to Waywallen otherwise (reasons say
  /// why).
  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async {
    if (!await _builtinReady) {
      return {
        for (final item in items)
          item.key: (renderer: EngineRenderer.waywallen, reasons: const ["the built-in player isn't available"]),
      };
    }
    final support = await _builtin.support(items);
    bool? waywallenReady;
    final out = <String, EngineRoute>{};
    for (final item in items) {
      final s = support[item.key];
      if (s == null || s.supported) {
        out[item.key] = (renderer: EngineRenderer.builtin, reasons: const <String>[]);
      } else if (await _waywallenHas(item) && (waywallenReady ??= await _waywallenReady)) {
        out[item.key] = (renderer: EngineRenderer.waywallen, reasons: s.reasons);
      } else {
        out[item.key] = (renderer: EngineRenderer.builtin, reasons: s.reasons);
      }
    }
    return out;
  }

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() => _builtin.screenRenderers();

  @override
  Future<bool?> playsSound(EngineRef item) async {
    final route = await _routeFor(item);
    return route.player.playsSound(route.ref);
  }

  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async {
    final route = await _routeFor(item);
    return route.player.setPlaysSound(route.ref, on);
  }

  @override
  Future<List<EngineProperty>> properties(EngineRef item) async {
    final route = await _routeFor(item);
    return route.player.properties(route.ref);
  }

  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async {
    final route = await _routeFor(item);
    return route.player.setProperties(route.ref, values);
  }

  /// The built-in player's; scenes on Waywallen always listen.
  @override
  Future<bool?> audioResponse() => _builtin.audioResponse();

  @override
  Future<void> setAudioResponse(bool on) => _builtin.setAudioResponse(on);
}
