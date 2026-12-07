// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:io';

import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import 'support/fake_http.dart';

const left = DisplayTarget(id: 'DP-1', label: 'Left monitor (DP-1)', width: 3840, height: 2160, isPrimary: true);
const right = DisplayTarget(id: 'DP-2', label: 'Right monitor (DP-2)', width: 3840, height: 2160);
const lock = DisplayTarget(id: 'lock', label: 'Lock screen', width: 3840, height: 2160, surface: TargetSurface.lock);

class FakeSetter implements WallpaperSetter {
  final calls = <String>[];

  @override
  String get name => 'Fake';

  @override
  Future<List<DisplayTarget>> targets() async => const [left, right, lock];

  @override
  Future<SetterCapabilities> capabilities() async => SetterCapabilities.none;

  @override
  Future<void> apply(List<Assignment> assignments) async {
    for (final a in assignments) {
      calls.add('${a.target.id}=${p.basenameWithoutExtension(a.imagePath)}');
    }
  }
}

class FakePlayer implements EnginePlayer {
  final played = <String>[];
  EngineAvailability state = EngineAvailability.ready;
  List<EngineWallpaper> items = const [
    EngineWallpaper(id: '47', name: 'A Lonely Winter', type: EngineType.scene, resource: '/s/1851524277/scene.pkg', workshopId: '1851524277'),
    EngineWallpaper(id: '87', name: 'Snowy Winter Day', type: EngineType.video, resource: '/s/2720494794/snow.mp4', workshopId: '2720494794'),
    EngineWallpaper(id: '12', name: 'Neon Sunset', type: EngineType.scene, resource: '/p/defaultprojects/neon_sunset/scene.json'),
  ];

  @override
  Future<EngineAvailability> availability() async => state;

  @override
  Future<List<EngineWallpaper>> wallpapers() async => items;

  @override
  Future<void> start() async {}

  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async {
    for (final MapEntry(key: target, value: item) in assignments.entries) {
      played.add('${target.id}=${item.name}');
    }
  }

  EngineSound current = const EngineSound(muted: false, volume: 100, playing: true);

  @override
  Future<EngineSound> sound() async => current;

  @override
  Future<void> setVolume(int percent) async =>
      current = EngineSound(muted: current.muted, volume: percent, playing: current.playing);

  @override
  Future<void> setMuted(bool muted) async =>
      current = EngineSound(muted: muted, volume: current.volume, playing: current.playing);

  @override
  Future<bool?> playsSound(EngineRef item) async => true;

  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async {}

  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async => {
    for (final item in items) item.key: (renderer: EngineRenderer.waywallen, reasons: const <String>[]),
  };

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() async => const {};

  /// Whether scenes listen; null where that can't be switched.
  bool? listening;

  @override
  Future<bool?> audioResponse() async => listening;

  @override
  Future<void> setAudioResponse(bool on) async {
    if (listening == null) throw WallpaperSetterException("Waywallen doesn't have that switch.");
    listening = on;
  }

  @override
  Future<List<EngineProperty>> properties(EngineRef item) async => const [];

  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async {}
}

const winter = EngineRef(key: 'workshop:1851524277', name: 'A Lonely Winter', type: EngineType.scene);
const snow = EngineRef(key: 'workshop:2720494794', name: 'Snowy Winter Day', type: EngineType.video);

void main() {
  late Directory temp;
  late AppDatabase db;
  late SettingsStore settings;
  late WallpaperLibrary library;
  late WallpaperHistory history;
  late FakeSetter setter;
  late FakePlayer player;
  late WallpaperApplier applier;
  late RotationService rotation;
  late Map<String, LibraryItem> items;
  late DateTime now;

  setUp(() async {
    temp = await Directory.systemTemp.createTemp('wf_engine_history_');
    db = AppDatabase(NativeDatabase.memory());
    settings = SettingsStore(db);
    library = WallpaperLibrary(db, settings);
    await library.setRoot(temp.path);
    history = WallpaperHistory(db, settings);
    setter = FakeSetter();
    player = FakePlayer();
    applier = WallpaperApplier(setter: setter, library: library, history: history, engine: player);
    now = DateTime(2026, 12, 6, 21);
    rotation = RotationService(
      setter: setter,
      applier: applier,
      library: library,
      history: history,
      settings: settings,
      downloads: DownloadManager(dio: fakeDio((_) async => bytesBody(const [])), library: library),
      sources: const {},
      now: () => now,
    );
    await rotation.load();
    for (final (i, name) in ['a', 'b', 'c'].indexed) {
      await File(library.absoluteFor('$name.png')).writeAsBytes(fakePng(3840, 2160, seed: i));
    }
    await library.rescan();
    items = {for (final i in await library.items()) p.basenameWithoutExtension(i.relativePath): i};
  });

  tearDown(() async {
    await rotation.dispose();
    await db.close();
    await temp.delete(recursive: true);
  });

  group('history', () {
    test('a Wallpaper Engine item is recorded and shown as what the screen has', () async {
      await applier.apply(items['a']!, [right]);
      await applier.applyEngine(winter, [right]);

      expect(player.played, ['DP-2=A Lonely Winter']);
      final showing = (await history.nowShowing())['DP-2']!;
      expect(showing.item, isNull);
      expect(showing.engine, winter);
      expect(showing.engine!.type, EngineType.scene, reason: 'kept through the database');
      expect(showing.canGoBack, isTrue);

      final recent = await history.watchRecent().first;
      expect([for (final e in recent) e.engine?.name ?? e.item?.relativePath], ['A Lonely Winter', 'a.png']);
    });

    test('previous and next step between images and Wallpaper Engine items', () async {
      await applier.apply(items['a']!, [right]);
      await applier.applyEngine(winter, [right]);
      await applier.applyEngine(winter, [right]);
      await applier.apply(items['b']!, [right]);

      expect((await applier.previous(right))?.engine, winter, reason: 'the repeat collapses into one step');
      expect((await applier.previous(right))?.item?.relativePath, 'a.png');
      expect(await applier.previous(right), isNull);
      expect((await applier.next(right))?.engine, winter);
      expect((await applier.next(right))?.item?.relativePath, 'b.png');

      expect(player.played, List.filled(4, 'DP-2=A Lonely Winter'),
          reason: 'two applies, then stepping back onto it and forward onto it each play it');
      expect(setter.calls, ['DP-2=a', 'DP-2=b', 'DP-2=a', 'DP-2=b']);
      final timeline = await history.timeline('DP-2');
      expect(timeline, hasLength(3), reason: 'stepping adds nothing to the timeline');
    });

    test('without a player, Wallpaper Engine items are refused', () async {
      final plain = WallpaperApplier(setter: setter, library: library, history: history);
      await expectLater(plain.applyEngine(winter, [right]), throwsA(isA<WallpaperSetterException>()));
      expect((await history.nowShowing())['DP-2'], isNull);
    });
  });

  group('rotation', () {
    test('the schedule leaves screens playing a Wallpaper Engine item alone; Next does not', () async {
      await rotation.configure(const RotationConfig(enabled: true, interval: Duration(minutes: 15)));
      await applier.apply(items['a']!, [left]);
      await applier.applyEngine(snow, [right]);
      now = now.add(const Duration(minutes: 16));

      final scheduled = (await rotation.tick())!;
      expect(scheduled.applied.keys, ['DP-1']);
      expect((await history.nowShowing())['DP-2']!.engine, snow);

      final manual = await rotation.next(targetIds: ['DP-2']);
      expect(manual.applied.keys, ['DP-2']);
      expect((await history.nowShowing())['DP-2']!.engine, isNull);
    });

    test('with every rotation screen on a Wallpaper Engine item, the schedule does nothing', () async {
      await rotation.configure(const RotationConfig(enabled: true, interval: Duration(minutes: 15), screens: {'DP-2'}));
      await applier.applyEngine(snow, [right]);
      now = now.add(const Duration(minutes: 16));
      final outcome = (await rotation.tick())!;
      expect(outcome.changed, isFalse);
      expect(outcome.message, contains('Wallpaper Engine'));
      expect(rotation.nextDue, now.add(const Duration(minutes: 15)), reason: 'waits a whole interval again');
    });

    test('Previous back onto a Wallpaper Engine item reports it', () async {
      await applier.applyEngine(winter, [right]);
      await applier.apply(items['c']!, [right]);
      final outcome = await rotation.previous(targetIds: ['DP-2']);
      expect(outcome.applied, isEmpty);
      expect(outcome.engines, {'DP-2': winter});
    });
  });

  group('commands', () {
    late CommandHandler handler;

    setUp(() => handler = CommandHandler(rotation: rotation, library: library, history: history));

    Future<CommandResponse> run(String command, {String? argument, List<String>? targets}) =>
        handler.handle(CommandRequest(command, argument: argument, targets: targets));

    test('status names the Wallpaper Engine item on a screen', () async {
      await applier.apply(items['a']!, [left]);
      await applier.applyEngine(winter, [right]);
      final status = (await run('status')).message;
      expect(status, contains('Left monitor (DP-1) [DP-1]: a'));
      expect(status, contains('Right monitor (DP-2) [DP-2]: A Lonely Winter (Wallpaper Engine)'));
    });

    test('engine lists items, and plays one by Workshop id or part of its name', () async {
      final list = await run('engine');
      expect(list.ok, isTrue);
      expect(list.message.split('\n'), hasLength(3));
      expect(list.message, contains('1851524277  Scene  A Lonely Winter'));
      expect(list.message, contains('-           Scene  Neon Sunset'));

      final byId = await run('engine', argument: '2720494794', targets: ['DP-2']);
      expect(byId.message, 'Playing Snowy Winter Day on Right monitor (DP-2).');
      final byName = await run('engine', argument: 'neon', targets: ['DP-1']);
      expect(byName.ok, isTrue);
      expect(player.played, ['DP-2=Snowy Winter Day', 'DP-1=Neon Sunset']);
      expect((await history.nowShowing())['DP-1']!.engine!.file, '/p/defaultprojects/neon_sunset/scene.json');
    });

    test('engine skips the lock screen and explains ambiguous or missing names', () async {
      final all = await run('engine', argument: 'lonely', targets: ['*']);
      expect(all.ok, isTrue);
      expect(player.played, ['DP-1=A Lonely Winter', 'DP-2=A Lonely Winter']);

      final ambiguous = await run('engine', argument: 'winter');
      expect(ambiguous.ok, isFalse);
      expect(ambiguous.message, contains('matches 2 items'));
      expect((await run('engine', argument: 'nothing like it')).ok, isFalse);
    });

    test('engine volume, mute and unmute', () async {
      final set = await run('engine', argument: 'volume 30');
      expect(set.message, 'Wallpaper Engine volume: 30%.');
      expect(player.current.volume, 30);
      expect((await run('engine', argument: 'volume 101')).ok, isFalse);

      expect((await run('engine', argument: 'mute')).message, 'Wallpaper Engine sound muted.');
      player.current = EngineSound(muted: true, volume: player.current.volume);
      expect((await run('engine', argument: 'Volume')).message.split('\n'), [
        'Wallpaper Engine volume: 30% (for the next item with sound; none is playing).',
        'Muted: "stagehand engine unmute" turns it back on.',
      ]);
      expect((await run('engine', argument: 'unmute')).message, 'Wallpaper Engine sound on.');
      expect(player.current.muted, isFalse);
      expect(player.played, isEmpty, reason: 'none of these plays anything');
    });

    test('engine listen turns audio response on and off, where it can be', () async {
      expect((await run('engine', argument: 'listen')).ok, isFalse, reason: "Waywallen's renderer can't");
      expect((await run('engine', argument: 'listen off')).ok, isFalse);
      player.listening = true;
      expect((await run('engine', argument: 'listen')).message, contains('Scenes respond to sound'));
      expect((await run('engine', argument: 'Listen  OFF')).message, contains("Scenes don't respond to sound"));
      expect(player.listening, isFalse);
      expect((await run('engine', argument: 'listen on')).message, contains('Scenes respond to sound'));
      expect(player.listening, isTrue);
      expect(player.played, isEmpty);
    });

    test('engine says why it cannot play', () async {
      player.state = EngineAvailability.notRunning;
      final response = await run('engine');
      expect(response.ok, isFalse);
      expect(response.message, EngineAvailability.notRunning.problem);

      final plain = RotationService(
        setter: setter,
        applier: WallpaperApplier(setter: setter, library: library, history: history),
        library: library,
        history: history,
        settings: settings,
        downloads: DownloadManager(dio: fakeDio((_) async => bytesBody(const [])), library: library),
        sources: const {},
      );
      addTearDown(plain.dispose);
      final unsupported = await CommandHandler(rotation: plain, library: library, history: history)
          .handle(const CommandRequest('engine'));
      expect(unsupported.message, contains('KDE Plasma only'));
    });
  });
}
