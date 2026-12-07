import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:logging/logging.dart';

import '../models/display_target.dart';
import '../settings/settings_store.dart';
import '../setters/linux/kde_setter.dart';
import '../setters/wallpaper_setter.dart';
import 'auto_player.dart';
import 'builtin_player.dart';
import 'engine_properties.dart';
import 'engine_still.dart';
import 'engine_wallpaper.dart';
import 'renderer_audio.dart';
import 'waywallen_client.dart';

final _log = Logger('EnginePlayer');

/// Whether Wallpaper Engine items can be played, and if not, why not.
/// Which player draws a Wallpaper Engine item.
enum EngineRenderer {
  /// Our own plugin and renderer.
  builtin('Built-in player'),

  /// Waywallen's.
  waywallen('Waywallen');

  const EngineRenderer(this.label);

  final String label;

  /// The player whose Plasma plugin [plugin] is, if either's.
  static EngineRenderer? ofPlugin(String plugin) => switch (plugin) {
    KdeSetter.ownPlugin => builtin,
    KdeSetter.waywallenPlugin => waywallen,
    _ => null,
  };
}

/// Where an item plays, and anything worth saying about it: why it goes to
/// Waywallen rather than the built-in player, or why the built-in player
/// may not draw it as Wallpaper Engine would. No reasons, nothing to say.
typedef EngineRoute = ({EngineRenderer renderer, List<String> reasons});

/// The player each screen uses now, by target id, from its Plasma plugin.
/// Screens on neither player's plugin are left out.
Future<Map<String, EngineRenderer>> kdeScreenRenderers(KdeSetter kde) async => {
  for (final MapEntry(:key, :value) in (await kde.wallpaperPlugins()).entries) key: ?EngineRenderer.ofPlugin(value),
};

enum EngineAvailability {
  ready(null),
  notInstalled(
    "Waywallen isn't installed. Wallpaper Engine items play through it: install waywallen and "
    'plasma-wallpaper-waywallen, add the open-wallpaper-engine plugin in Waywallen, and add your '
    'Steam folder as a Waywallen library.',
  ),
  pluginMissing(
    "Waywallen's Plasma wallpaper plugin isn't installed. Install plasma-wallpaper-waywallen "
    '(the plugin that shows Waywallen on your desktop).',
  ),
  notRunning("Waywallen isn't running. Open it, then try again."),
  builtinMissing(
    "This build doesn't include the built-in Wallpaper Engine player, and it isn't installed. "
    'Use a release AppImage, or set WALLPAPER_FETCHER_ENGINE=waywallen to play through Waywallen.',
  );

  const EngineAvailability(this.problem);

  /// What's wrong, for the user. Null when [ready].
  final String? problem;
}

/// Wallpaper Engine sound: one level and one mute for every item.
final class EngineSound {
  const EngineSound({required this.muted, this.volume, this.playing = false});

  /// All Wallpaper Engine sound is muted.
  final bool muted;

  /// 0–100, as the desktop's volume control shows it; null if unknown.
  final int? volume;

  /// Something is making sound now. Otherwise [volume] is what the next item
  /// that has sound gets.
  final bool playing;

  @override
  bool operator ==(Object other) =>
      other is EngineSound && other.muted == muted && other.volume == volume && other.playing == playing;

  @override
  int get hashCode => Object.hash(muted, volume, playing);

  @override
  String toString() => 'EngineSound(${muted ? 'muted, ' : ''}$volume%${playing ? ', playing' : ''})';
}

/// Plays Wallpaper Engine items on monitors.
abstract interface class EnginePlayer {
  Future<EngineAvailability> availability();

  /// Every Wallpaper Engine item that can be played, by name.
  Future<List<EngineWallpaper>> wallpapers();

  /// Opens the program that plays them (Waywallen).
  Future<void> start();

  /// Plays each item on its monitor. Lock screens aren't supported.
  Future<void> play(Map<DisplayTarget, EngineRef> assignments);

  Future<EngineSound> sound();

  /// Sets the level of all Wallpaper Engine sound, 0–100. Set while nothing
  /// is making sound, it goes to the next item that does.
  Future<void> setVolume(int percent);

  Future<void> setMuted(bool muted);

  /// Whether [item] plays its own sound; null if it has no switch for that.
  Future<bool?> playsSound(EngineRef item);

  Future<void> setPlaysSound(EngineRef item, bool on);

  /// Where each of [items] plays, by key.
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items);

  /// The player each screen uses now, by target id; see
  /// [kdeScreenRenderers].
  Future<Map<String, EngineRenderer>> screenRenderers();

  /// Whether scenes that respond to sound (moving with music) may listen to
  /// what the computer plays; null where that can't be switched.
  Future<bool?> audioResponse();

  Future<void> setAudioResponse(bool on);

  /// [item]'s own settings, as its author made them, with their values now
  /// (see [visibleEngineProperties] for which to show). Empty if it has none
  /// that can be changed here.
  Future<List<EngineProperty>> properties(EngineRef item);

  /// Sets [item]'s settings, by key; a null value puts that one back to the
  /// author's. All at once, so a scene on screen restarts only once.
  Future<void> setProperties(EngineRef item, Map<String, Object?> values);
}

/// The Wallpaper Engine player for [setter]'s desktop, or null where they
/// can't be played yet (only KDE Plasma so far). [settings] keeps a volume
/// chosen while nothing played.
///
/// Our own plugin and renderer play what the renderer can draw faithfully,
/// and Waywallen, if it's installed, the rest ([KdeAutoPlayer]).
/// `WALLPAPER_FETCHER_ENGINE` can pick one player for everything instead:
/// `builtin` ([KdeBuiltinPlayer]) or `waywallen` ([KdeWaywallenPlayer]).
EnginePlayer? createEnginePlayer(WallpaperSetter setter, {SettingsStore? settings, Map<String, String>? environment}) {
  if (setter is! KdeSetter) return null;
  KdeWaywallenPlayer waywallen() =>
      KdeWaywallenPlayer(setter, WaywallenClient(), audio: RendererAudio(), settings: settings);
  return switch ((environment ?? Platform.environment)['WALLPAPER_FETCHER_ENGINE']) {
    'builtin' => KdeBuiltinPlayer(setter, settings: settings),
    'waywallen' => waywallen(),
    _ => KdeAutoPlayer(KdeBuiltinPlayer(setter, settings: settings), waywallen()),
  };
}

/// KDE Plasma: switches screens to Waywallen's Plasma plugin, then asks the
/// Waywallen daemon to play items on them.
///
/// Each screen's Waywallen display is named after its label ("Right monitor
/// (DP-2)") so it can be found again even with two identical monitors.
/// Switching a screen, or renaming its display, reconnects the display with a
/// new id, and about two seconds later Waywallen puts back what it last
/// showed there. Playing anything before then would be undone, so after a
/// change the player waits [recallGrace] first.
class KdeWaywallenPlayer implements EnginePlayer {
  KdeWaywallenPlayer(
    this._kde,
    this._client, {
    this.recallGrace = const Duration(milliseconds: 3500),
    this.connectTimeout = const Duration(seconds: 15),
    this.pollInterval = const Duration(milliseconds: 250),
    this.soundTimeout = const Duration(seconds: 10),
    Future<void> Function(Duration)? sleep,
    bool Function()? pluginInstalled,
    RendererAudio? audio,
    EngineStills? stills,
    this._settings,
  }) : _sleep = sleep ?? Future<void>.delayed,
       _pluginInstalled = pluginInstalled ?? (() => KdeSetter.isPluginInstalled(KdeSetter.waywallenPlugin)),
       _audio = audio ?? RendererAudio(),
       _stills = stills ?? EngineStills();

  final KdeSetter _kde;
  final WaywallenClient _client;
  final RendererAudio _audio;
  final EngineStills _stills;
  final SettingsStore? _settings;

  /// How long after playing to wait for its sound, to give it a level chosen
  /// while nothing played.
  final Duration soundTimeout;
  final Duration recallGrace;
  final Duration connectTimeout;
  final Duration pollInterval;
  final Future<void> Function(Duration) _sleep;
  final bool Function() _pluginInstalled;

  static const _attempts = 3;

  /// The per-wallpaper setting for an item's own sound (scenes and videos).
  static const _audioKey = 'waywallen.enable_audio';

  Future<void>? _volumeCatchUp;

  /// Giving the item just played a level chosen while nothing played, if
  /// that's happening; for tests.
  Future<void>? get volumeCatchUp => _volumeCatchUp;

  static String displayNameFor(DisplayTarget target) => target.label;

  @override
  Future<EngineAvailability> availability() async {
    if (!_client.installed) return EngineAvailability.notInstalled;
    if (!_pluginInstalled()) return EngineAvailability.pluginMissing;
    if (!await _client.running()) return EngineAvailability.notRunning;
    return EngineAvailability.ready;
  }

  @override
  Future<List<EngineWallpaper>> wallpapers() => _client.wallpapers();

  @override
  Future<void> start() => _client.start();

  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async {
    if (assignments.isEmpty) return;
    for (final target in assignments.keys) {
      if (target.surface != TargetSurface.home) {
        throw WallpaperSetterException("Wallpaper Engine items can't go on the lock screen.");
      }
    }
    if (!_client.installed) throw WaywallenException(EngineAvailability.notInstalled.problem!);
    if (!_pluginInstalled()) throw WaywallenException(EngineAvailability.pluginMissing.problem!);

    final screens = {for (final s in await _kde.screens()) s.target.id: s.index};
    final names = <int, String>{};
    for (final target in assignments.keys) {
      final index = screens[target.id] ?? (throw WallpaperSetterException('${target.label} is no longer connected.'));
      names[index] = displayNameFor(target);
    }

    final changed = await _kde.useWaywallen(names);
    if (changed.isNotEmpty) {
      final waiting = {for (final i in changed) names[i]!};
      _log.info('Waiting for Waywallen to pick up ${waiting.join(', ')}');
      await _waitForDisplays(waiting);
      await _sleep(recallGrace);
    }

    // Same item on several screens: one request, so they start together.
    final byItem = <EngineRef, List<DisplayTarget>>{};
    for (final MapEntry(key: target, value: item) in assignments.entries) {
      (byItem[item] ??= []).add(target);
    }
    for (var attempt = 1; ; attempt++) {
      try {
        final ids = await _displayIds({for (final t in assignments.keys) displayNameFor(t)});
        for (final MapEntry(key: item, value: targets) in byItem.entries) {
          await _client.apply(item, [for (final t in targets) ids[displayNameFor(t)]!]);
        }
        if (await _pendingVolume() != null) _volumeCatchUp ??= _giveVolume().whenComplete(() => _volumeCatchUp = null);
        await _recordStills({
          for (final MapEntry(key: target, value: item) in assignments.entries) screens[target.id]!: item,
        });
        return;
      } on WaywallenException catch (e) {
        // A display reconnected under a new id between looking and asking.
        if (!e.notRegistered || attempt == _attempts) rethrow;
        _log.info('Display went away, looking again ($e)');
        await _sleep(const Duration(milliseconds: 500));
      }
    }
  }

  /// Puts a still of what each screen now plays in its Plasma settings, for
  /// tools that colour things after the wallpaper. Never fails the play.
  Future<void> _recordStills(Map<int, EngineRef> byScreen) async {
    try {
      final items = {for (final w in await _client.wallpapers()) w.key: w};
      final images = <int, String>{};
      for (final MapEntry(key: screen, value: ref) in byScreen.entries) {
        final item = items[ref.key];
        if (item == null) continue;
        if (await _stills.stillFor(item) case final still?) images[screen] = still;
      }
      await _kde.setWaywallenImages(images);
    } on Object catch (e, stack) {
      _log.warning("Couldn't record a still of what's playing", e, stack);
    }
  }

  @override
  Future<EngineSound> sound() async {
    final streams = await _audio.streams();
    final muted = await _client.muted() || (streams.isNotEmpty && streams.every((s) => s.muted));
    if (streams.isNotEmpty) {
      return EngineSound(muted: muted, volume: streams.map((s) => s.volume).reduce(max), playing: true);
    }
    return EngineSound(muted: muted, volume: await _pendingVolume() ?? await _audio.remembered());
  }

  @override
  Future<void> setVolume(int percent) async {
    percent = percent.clamp(0, 100);
    final streams = await _audio.streams();
    if (streams.isEmpty) {
      // WirePlumber only keeps a level set on a renderer; keep it until one plays.
      await _settings?.set(SettingsKeys.engineVolume, '$percent');
      _log.info('Volume $percent%, for the next item with sound');
      return;
    }
    await _audio.setVolume(streams, percent);
    await _settings?.set(SettingsKeys.engineVolume, null);
    _log.info('Volume $percent%');
  }

  @override
  Future<void> setMuted(bool muted) async {
    await _client.setMuted(muted);
    // Also undo a mute from the desktop's volume control, or nothing would change.
    if (!muted) {
      await _audio.unmute([
        for (final s in await _audio.streams())
          if (s.muted) s,
      ]);
    }
  }

  @override
  Future<bool?> playsSound(EngineRef item) async => _playsSound(await _waywallenId(item));

  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async {
    final id = await _waywallenId(item);
    if (await _playsSound(id) == null) throw WaywallenException('${item.name} has no sound to switch.');
    await _client.setProperty(id, _audioKey, '$on');
  }

  /// Waywallen's scenes always listen; it has no switch for that.
  /// Everything plays through Waywallen, so there's nothing to say.
  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async => {
    for (final item in items) item.key: (renderer: EngineRenderer.waywallen, reasons: const <String>[]),
  };

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() => kdeScreenRenderers(_kde);

  @override
  Future<bool?> audioResponse() async => null;

  @override
  Future<void> setAudioResponse(bool on) async =>
      throw WaywallenException("Waywallen's scenes can't be kept from listening.");

  /// Waywallen's schema is Wallpaper Engine's, with its own settings
  /// (`waywallen.`) added; its sound switch is [playsSound].
  @override
  Future<List<EngineProperty>> properties(EngineRef item) async {
    final (:schema, :overrides) = await _client.properties(await _waywallenId(item));
    return parseEngineProperties(schema, overrides: overrides, skip: const {_audioKey});
  }

  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async {
    final id = await _waywallenId(item);
    for (final MapEntry(:key, :value) in values.entries) {
      if (value == null) {
        await _client.resetProperty(id, key);
      } else {
        await _client.setProperty(id, key, engineValueText(value));
      }
    }
  }

  Future<bool?> _playsSound(String id) async {
    final (:schema, :overrides) = await _client.properties(id);
    final setting = schema[_audioKey];
    if (setting is! Map) return null;
    if (overrides[_audioKey] case final value?) return '$value' != 'false';
    return setting['value'] != false;
  }

  /// Waywallen's id for [item] now (it can change when Waywallen rescans).
  Future<String> _waywallenId(EngineRef item) async {
    for (final w in await _client.wallpapers()) {
      if (w.key == item.key) return w.id;
    }
    throw WaywallenException("Waywallen doesn't have ${item.name} any more. Is it still in your Steam library?");
  }

  Future<int?> _pendingVolume() async => int.tryParse(await _settings?.get(SettingsKeys.engineVolume) ?? '');

  /// Waits for a renderer to make sound, then gives it the level chosen while
  /// nothing played. WirePlumber keeps it from then on.
  Future<void> _giveVolume() async {
    try {
      final deadline = DateTime.now().add(soundTimeout);
      while (true) {
        final streams = await _audio.streams();
        if (streams.isNotEmpty) {
          if (await _pendingVolume() case final percent?) {
            await _audio.setVolume(streams, percent);
            await _settings?.set(SettingsKeys.engineVolume, null);
            _log.info('Gave the new item the volume chosen earlier, $percent%');
          }
          return;
        }
        if (DateTime.now().isAfter(deadline)) return; // No sound; keep it for the next.
        await _sleep(pollInterval);
      }
    } on Object catch (e, stack) {
      _log.warning('Setting the volume after playing failed', e, stack);
    }
  }

  /// Polls until a display with each of [names] exists.
  Future<void> _waitForDisplays(Set<String> names) async {
    final deadline = DateTime.now().add(connectTimeout);
    while (true) {
      final present = {for (final d in await _client.displays()) d.name};
      final missing = names.difference(present);
      if (missing.isEmpty) return;
      if (DateTime.now().isAfter(deadline)) {
        throw WaywallenException(
          "Waywallen didn't pick up ${missing.join(', ')}. Is the Waywallen Plasma plugin working?",
        );
      }
      await _sleep(pollInterval);
    }
  }

  /// Display ids by name, for every name in [names].
  Future<Map<String, String>> _displayIds(Set<String> names) async {
    final ids = {for (final d in await _client.displays()) d.name: d.id};
    final missing = names.where((n) => !ids.containsKey(n));
    if (missing.isNotEmpty) {
      throw WaywallenException('Waywallen has no display for ${missing.join(', ')}.', notRegistered: true);
    }
    return ids;
  }
}
