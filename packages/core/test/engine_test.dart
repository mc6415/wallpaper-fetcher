// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:convert';
import 'dart:io';

import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

final _listJson = File('test/fixtures/waywallen/wallpaper_list.json').readAsStringSync();

String _displaysJson(Map<String, String> idsByName) => jsonEncode({
  'displays': [
    for (final MapEntry(key: name, value: id) in idsByName.entries)
      {'alias': '', 'canvas_id': '', 'height': 2160, 'id': id, 'name': name, 'paused': false, 'role': 0, 'selectable': true, 'width': 3840},
  ],
});

/// Stands in for `waywallen-switch`. Each `display list` returns the next of
/// [displaySnapshots] (the last one repeats), so tests can play out displays
/// reconnecting under new ids.
class FakeWaywallen {
  final calls = <List<String>>[];
  List<Map<String, String>> displaySnapshots = [{}];
  bool running = true;

  /// Exit code and stderr for the next `wallpaper apply`, if it should fail.
  final applyFailures = <(int, String)>[];
  var _snapshot = 0;

  bool muted = false;

  /// What `wallpaper list` answers.
  String listJson = _listJson;

  /// Waywallen ids whose settings have no audio switch (web wallpapers).
  final noAudioSwitch = <String>{};

  /// Settings changed from their defaults, by Waywallen id.
  final overrides = <String, Map<String, String>>{};

  Future<ProcessResult> call(String exe, List<String> args) async {
    expect(args.first, '--json');
    final command = args.skip(1).toList();
    calls.add(command);
    if (!running) return ProcessResult(0, 3, '', 'waywallen-switch: connection refused');
    switch (command) {
      case ['status', ...]:
        return ProcessResult(0, 0, jsonEncode({'muted': muted, 'paused': false, 'state': 'healthy'}), '');
      case [final word] when word == 'mute' || word == 'unmute':
        muted = word == 'mute';
        return ProcessResult(0, 0, jsonEncode({'muted': muted}), '');
      case ['property', 'list', final id]:
        // As Waywallen sends it: both objects as JSON strings.
        final schema = {
          if (!noAudioSwitch.contains(id))
            'waywallen.enable_audio': {'text': 'Enable audio', 'type': 'bool', 'value': true},
          'waywallen.playback_speed': {'max': 400, 'min': 10, 'type': 'slider', 'value': 100},
          'schemecolor': {'order': 0, 'text': 'ui_browse_properties_scheme_color', 'type': 'color', 'value': '0 0 1'},
        };
        final changed = overrides[id] ?? const {};
        return ProcessResult(
          0,
          0,
          jsonEncode({
            'overrides_json': changed.isEmpty ? '' : jsonEncode(changed),
            'schema_json': jsonEncode(schema),
            'wallpaper_id': id,
          }),
          '',
        );
      case ['property', 'set', final id, final key, final value]:
        (overrides[id] ??= {})[key] = value;
        return ProcessResult(0, 0, '{"ok":true}', '');
      case ['property', 'reset', final id, final key]:
        overrides[id]?.remove(key);
        return ProcessResult(0, 0, '{"ok":true}', '');
      case ['wallpaper', 'list', ...]:
        return ProcessResult(0, 0, listJson, '');
      case ['display', 'list', ...]:
        final snapshot = displaySnapshots[_snapshot.clamp(0, displaySnapshots.length - 1)];
        _snapshot++;
        return ProcessResult(0, 0, _displaysJson(snapshot), '');
      case ['wallpaper', 'apply', ...]:
        if (applyFailures.isNotEmpty) {
          final (code, stderr) = applyFailures.removeAt(0);
          return ProcessResult(0, code, '', stderr);
        }
        return ProcessResult(0, 0, '{"deferred":false}', '');
    }
    fail('Unexpected waywallen-switch call: $command');
  }

  List<List<String>> get applies => [for (final c in calls) if (c.take(2).join(' ') == 'wallpaper apply') c.skip(2).toList()];
}

/// Stands in for `pactl`: the sound server's streams, by index, with a
/// renderer's sound among other apps'.
class FakePactl {
  final calls = <List<String>>[];

  /// Renderer streams: index -> (volume percent, muted).
  final renderers = <int, (int, bool)>{};

  /// How many more `list`s see no renderer yet (one starting up).
  var silentLists = 0;

  Future<ProcessResult> call(String exe, List<String> args) async {
    expect(exe, 'pactl');
    calls.add(args);
    switch (args) {
      case ['-f', 'json', 'list', 'sink-inputs']:
        final showRenderers = silentLists == 0;
        if (silentLists > 0) silentLists--;
        return ProcessResult(0, 0, jsonEncode([
          _stream(17216, 'vesktop', 'vesktop', 100, false),
          if (showRenderers)
            for (final MapEntry(key: index, value: (volume, muted)) in renderers.entries)
              _stream(index, 'Waywallen Renderer', RendererAudio.appId, volume, muted),
        ]), '');
      case ['set-sink-input-volume', final index, final level]:
        final i = int.parse(index);
        if (renderers[i] case (_, final muted)) {
          renderers[i] = (int.parse(level.replaceAll('%', '')), muted);
          return ProcessResult(0, 0, '', '');
        }
        return ProcessResult(0, 1, '', 'Failure: No such entity');
      case ['set-sink-input-mute', final index, '0']:
        final i = int.parse(index);
        renderers[i] = (renderers[i]!.$1, false);
        return ProcessResult(0, 0, '', '');
    }
    fail('Unexpected pactl call: $args');
  }

  static Map<String, Object?> _stream(int index, String name, String appId, int volume, bool muted) {
    final channel = {'value': (volume * 65536 / 100).round(), 'value_percent': '$volume%', 'db': '0.00 dB'};
    return {
      'index': index,
      'mute': muted,
      'corked': false,
      'volume': {'front-left': channel, 'front-right': channel},
      'properties': {'application.name': name, 'application.id': appId, 'media.role': 'music'},
    };
  }

  List<List<String>> get volumeChanges => [for (final c in calls) if (c.first == 'set-sink-input-volume') c.skip(1).toList()];
}

const _plasmaScreensJson = '[{"i":0,"x":0,"y":0,"w":3072,"h":1728},{"i":1,"x":3072,"y":0,"w":3072,"h":1728}]';
final _kscreenJson = jsonEncode({
  'outputs': [
    {'name': 'DP-1', 'enabled': true, 'connected': true, 'pos': {'x': 0, 'y': 0}, 'size': {'width': 3840, 'height': 2160}, 'rotation': 1, 'priority': 1},
    {'name': 'DP-2', 'enabled': true, 'connected': true, 'pos': {'x': 3072, 'y': 0}, 'size': {'width': 3840, 'height': 2160}, 'rotation': 1, 'priority': 2},
  ],
});

class FakePlasma implements PlasmaShell {
  final scripts = <String>[];

  /// What the Waywallen script reports as changed.
  List<int> changed = [];

  @override
  Future<String> evaluateScript(String script) async {
    scripts.add(script);
    if (script.contains('screenGeometry')) return _plasmaScreensJson;
    if (script.contains('DisplayName')) {
      final names = jsonDecode(RegExp(r'var names = (.*);').firstMatch(script)![1]!) as Map;
      return jsonEncode({'screens': names.length, 'changed': changed});
    }
    return '{"applied":2}';
  }
}

const _left = DisplayTarget(id: 'DP-1', label: 'Left monitor (DP-1)', width: 3840, height: 2160, isPrimary: true);
const _right = DisplayTarget(id: 'DP-2', label: 'Right monitor (DP-2)', width: 3840, height: 2160);
const _lock = DisplayTarget(id: 'lock', label: 'Lock screen', width: 3840, height: 2160, surface: TargetSurface.lock);

void main() {
  group('EngineWallpaper', () {
    late List<EngineWallpaper> items;

    setUp(() async => items = await WaywallenClient(runProcess: FakeWaywallen().call).wallpapers());

    test('lists only Wallpaper Engine items, by name', () {
      expect([for (final w in items) w.name], [
        'A Lonely Winter',
        'Colorful Matrix',
        'Neon Sunset',
        'Snowy Winter Day (4k/UHD)',
        'Watching the Universe',
      ]);
    });

    test('Workshop items are keyed by their Workshop id, built-in projects by file', () {
      final winter = items.firstWhere((w) => w.name == 'A Lonely Winter');
      expect(winter.type, EngineType.scene);
      expect(winter.workshopId, '1851524277');
      expect(winter.key, 'workshop:1851524277');
      expect(winter.tags, ['Landscape']);
      expect((winter.width, winter.height), (3840, 2160));
      expect(winter.preview, endsWith('/1851524277/preview.gif'));

      final neon = items.firstWhere((w) => w.name == 'Neon Sunset');
      expect(neon.workshopId, isNull);
      expect(neon.key, 'file:${neon.resource}');
      expect(neon.ref.file, contains('/wallpaper_engine/projects/defaultprojects/neon_sunset'));
    });

    test('a preset takes the type of the wallpaper it customises', () {
      final preset = items.firstWhere((w) => w.name == 'Watching the Universe');
      expect(preset.type, EngineType.web);
      expect(preset.resource, endsWith('/project.json'));
    });

    test('a reference survives a round trip through JSON', () {
      final ref = items.first.ref;
      final back = EngineRef.fromJson(jsonDecode(jsonEncode(ref.toJson())))!;
      expect((back.key, back.name, back.type, back.preview), (ref.key, ref.name, ref.type, ref.preview));
      expect(back.workshopUrl, 'https://steamcommunity.com/sharedfiles/filedetails/?id=1851524277');
      expect(EngineRef.fromJson({'name': 'no key'}), isNull);
    });
  });

  group('EngineStills', () {
    late Directory dir;
    late List<List<String>> ran;
    late EngineStills stills;

    /// ffmpeg that writes its output, unless asked to seek and [failSeek].
    Future<ProcessResult> Function(String, List<String>) ffmpeg({bool failSeek = false}) => (exe, args) async {
      expect(exe, 'ffmpeg');
      ran.add(args);
      if (failSeek && args.contains('-ss')) return ProcessResult(0, 0, '', '');
      await File(args.last).writeAsBytes([1, 2, 3]);
      return ProcessResult(0, 0, '', '');
    };

    EngineStills make(Future<ProcessResult> Function(String, List<String>) run, {bool withFfmpeg = true}) => EngineStills(
      runProcess: run,
      environment: {'PATH': withFfmpeg ? dir.path : '', 'HOME': dir.path},
      directory: p.join(dir.path, 'stills'),
    );

    Future<String> file(String name) async {
      final f = File(p.join(dir.path, name));
      await f.writeAsBytes([0]);
      return f.path;
    }

    setUp(() async {
      dir = await Directory.systemTemp.createTemp('wf_stills_');
      await File(p.join(dir.path, 'ffmpeg')).create();
      ran = [];
      stills = make(ffmpeg());
    });

    tearDown(() => dir.delete(recursive: true));

    test('a video gives a full-size frame from a few seconds in, made once', () async {
      final video = EngineWallpaper(
        id: '1', name: 'Fireplace', type: EngineType.video,
        resource: await file('fire.mp4'), workshopId: '2657589949', preview: await file('preview.jpg'),
      );
      final still = await stills.stillFor(video);
      expect(still, allOf(startsWith(p.join(dir.path, 'stills')), endsWith('.jpg')));
      expect(ran.single, containsAllInOrder(['-ss', '3', '-i', video.resource, '-frames:v', '1']));
      expect(await stills.stillFor(video), still);
      expect(ran, hasLength(1), reason: 'kept');
    });

    test('a clip shorter than that gives its first frame', () async {
      stills = make(ffmpeg(failSeek: true));
      final video = EngineWallpaper(id: '1', name: 'Short', type: EngineType.video, resource: await file('short.webm'));
      expect(await stills.stillFor(video), endsWith('.jpg'));
      expect(ran.last, isNot(contains('-ss')));
    });

    test('scenes give their preview; an animated one becomes a PNG of its first frame', () async {
      final jpg = await file('preview.jpg');
      final gif = await file('preview.gif');
      EngineWallpaper scene(String? preview) =>
          EngineWallpaper(id: '1', name: 'Scene', type: EngineType.scene, resource: '/x/scene.pkg', preview: preview);

      expect(await stills.stillFor(scene(jpg)), jpg);
      expect(ran, isEmpty);
      expect(await stills.stillFor(scene(gif)), endsWith('.png'));
      expect(ran.single, containsAllInOrder(['-i', gif]));

      final noFfmpeg = make(ffmpeg(), withFfmpeg: false);
      expect(await noFfmpeg.stillFor(scene(gif)), gif, reason: 'matugen reads GIFs too');
      expect(await stills.stillFor(scene(null)), isNull);
      expect(await stills.stillFor(scene(p.join(dir.path, 'gone.jpg'))), isNull);
    });
  });

  group('RendererAudio', () {
    late Directory bin;
    late FakePactl pactl;
    late RendererAudio audio;

    setUp(() async {
      bin = await Directory.systemTemp.createTemp('wf_pactl_');
      await File(p.join(bin.path, 'pactl')).create();
      pactl = FakePactl();
      audio = RendererAudio(runProcess: pactl.call, environment: {'PATH': bin.path, 'HOME': bin.path});
    });

    tearDown(() => bin.delete(recursive: true));

    test('finds only Waywallen\'s renderers, at the level the desktop shows', () async {
      pactl.renderers.addAll({38172: (100, false), 40722: (35, true)});
      final streams = await audio.streams();
      expect([for (final s in streams) (s.index, s.volume, s.muted)], [(38172, 100, false), (40722, 35, true)]);
    });

    test('a renderer that stopped meanwhile is skipped', () async {
      pactl.renderers[1] = (100, false);
      await audio.setVolume([...await audio.streams(), const RendererStream(index: 99, volume: 100)], 40);
      expect(pactl.renderers, {1: (40, false)});
      expect(pactl.volumeChanges, [['1', '40%'], ['99', '40%']]);
    });

    test('reads the level WirePlumber keeps for the next renderer', () {
      String line(String volumes) =>
          'Output/Audio:application.id:org.waywallen.renderer={"mute":false, "volume":1.000000, '
          '"channelVolumes":[$volumes], "channelMap":["FL", "FR"]}';
      expect(RendererAudio.rememberedIn('[stream-properties]\n${line('0.125000, 0.125000')}\n'), 50);
      expect(RendererAudio.rememberedIn(line('1.000000, 1.000000')), 100);
      expect(RendererAudio.rememberedIn('Output/Audio:application.id:org.mozilla.firefox={"volume":1.0}'), isNull);
      expect(RendererAudio.rememberedIn('Output/Audio:application.id:org.waywallen.renderer={nope'), isNull);
    });

    test('without pactl there is nothing to change', () async {
      final none = RendererAudio(runProcess: pactl.call, environment: const {'PATH': ''});
      expect(await none.streams(), isEmpty);
      expect(pactl.calls, isEmpty);
    });
  });

  group('WaywallenClient', () {
    late FakeWaywallen fake;
    late WaywallenClient client;

    setUp(() {
      fake = FakeWaywallen();
      client = WaywallenClient(runProcess: fake.call);
    });

    test('plays Workshop items by Workshop id and others by file, on every display given', () async {
      await client.apply(const EngineRef(key: 'workshop:123', name: 'A'), ['4', '5']);
      await client.apply(const EngineRef(key: 'file:/x/neon_sunset/scene.json', name: 'B'), ['4']);
      expect(fake.applies, [
        ['--external-id', '123', '--display', '4', '--display', '5'],
        ['--file', '/x/neon_sunset/scene.json', '--display', '4'],
      ]);
    });

    test('reads and sets the mute, and a wallpaper\'s settings', () async {
      expect(await client.muted(), isFalse);
      await client.setMuted(true);
      expect(await client.muted(), isTrue);
      expect(fake.calls.where((c) => c.first == 'mute'), hasLength(1));

      var (:schema, :overrides) = await client.properties('47');
      expect((schema['waywallen.enable_audio'] as Map)['value'], isTrue);
      expect(overrides, isEmpty);
      await client.setProperty('47', 'waywallen.enable_audio', 'false');
      (:schema, :overrides) = await client.properties('47');
      expect(overrides, {'waywallen.enable_audio': 'false'});
    });

    test('says when the daemon is not running', () async {
      fake.running = false;
      expect(await client.running(), isFalse);
      await expectLater(
        client.wallpapers(),
        throwsA(isA<WaywallenException>().having((e) => e.notRunning, 'notRunning', isTrue)),
      );
    });

    test('recognises a display that went away', () async {
      fake.applyFailures.add((4, 'waywallen-switch: daemon error 600 (status 3): display 1 is not registered'));
      await expectLater(
        client.apply(const EngineRef(key: 'workshop:1', name: 'A'), ['1']),
        throwsA(isA<WaywallenException>()
            .having((e) => e.notRegistered, 'notRegistered', isTrue)
            .having((e) => e.message, 'message', 'Waywallen: daemon error 600 (status 3): display 1 is not registered')),
      );
    });
  });

  group('KdeWaywallenPlayer', () {
    late FakePlasma plasma;
    late FakeWaywallen ww;
    late FakePactl pactl;
    late List<Duration> slept;
    late Directory home;
    late AppDatabase db;
    late SettingsStore settings;
    late KdeWaywallenPlayer player;
    const winter = EngineRef(key: 'workshop:1851524277', name: 'A Lonely Winter');
    const snow = EngineRef(key: 'workshop:2720494794', name: 'Snowy Winter Day');

    KdeWaywallenPlayer makePlayer({Duration soundTimeout = const Duration(seconds: 10)}) => KdeWaywallenPlayer(
      KdeSetter(
        shell: plasma,
        runProcess: (exe, args) async => ProcessResult(0, 0, exe == 'kscreen-doctor' ? _kscreenJson : '', ''),
      ),
      WaywallenClient(runProcess: ww.call, environment: const {'PATH': ''}, executable: Platform.resolvedExecutable),
      sleep: (d) async => slept.add(d),
      pluginInstalled: () => true,
      soundTimeout: soundTimeout,
      // An empty `pactl` on PATH: present, and answered by the fake.
      audio: RendererAudio(runProcess: pactl.call, environment: {'PATH': home.path, 'HOME': home.path}),
      // No ffmpeg on that PATH: stills are the previews themselves.
      stills: EngineStills(
        runProcess: (exe, args) async => fail('ran $exe'),
        environment: {'PATH': home.path, 'HOME': home.path},
        directory: p.join(home.path, 'stills'),
      ),
      settings: settings,
    );

    setUp(() async {
      plasma = FakePlasma();
      ww = FakeWaywallen();
      pactl = FakePactl();
      slept = [];
      home = await Directory.systemTemp.createTemp('wf_engine_home_');
      await File(p.join(home.path, 'pactl')).create();
      db = AppDatabase(NativeDatabase.memory());
      settings = SettingsStore(db);
      player = makePlayer();
    });

    tearDown(() async {
      await db.close();
      await home.delete(recursive: true);
    });

    test('after playing, each screen\'s Plasma settings get a still of it, for colour tools', () async {
      ww.listJson = _listJson.replaceAll('/home/me/', '${home.path}/');
      final preview = File('${home.path}/.steam/steam/steamapps/workshop/content/431960/1851524277/preview.gif');
      await preview.create(recursive: true);
      ww.displaySnapshots = [{'Left monitor (DP-1)': '4', 'Right monitor (DP-2)': '5'}];

      await player.play({_right: winter, _left: snow});

      final script = plasma.scripts.last;
      expect(script, contains('writeConfig("Image"'));
      expect(script, contains('"1":"${Uri.file(preview.path)}"'), reason: 'screen 1 is DP-2');
      expect(script, isNot(contains('"0":')), reason: "Snowy Winter Day's preview isn't there");
      expect(script, contains('d.wallpaperPlugin != plugin'), reason: 'only screens on Waywallen');
    });

    test('a still that can\'t be recorded doesn\'t stop the item playing', () async {
      ww.displaySnapshots = [{'Right monitor (DP-2)': '5'}];
      ww.listJson = '{nope';
      await player.play({_right: winter});
      expect(ww.applies, hasLength(1));
    });

    test('sound comes from the renderers playing and Waywallen\'s mute', () async {
      pactl.renderers[5] = (40, false);
      expect(await player.sound(), const EngineSound(muted: false, volume: 40, playing: true));
      ww.muted = true;
      expect((await player.sound()).muted, isTrue);

      // Nothing playing: the level WirePlumber keeps for the next renderer.
      pactl.renderers.clear();
      ww.muted = false;
      final state = File(p.join(home.path, '.local', 'state', 'wireplumber', 'stream-properties'));
      await state.create(recursive: true);
      await state.writeAsString(
        '[stream-properties]\n'
        'Output/Audio:application.id:org.waywallen.renderer={"mute":false, "volume":1.000000, '
        '"channelVolumes":[0.216000, 0.216000], "channelMap":["FL", "FR"]}\n',
      );
      expect(await player.sound(), const EngineSound(muted: false, volume: 60));
    });

    test('setting the volume changes every renderer, and WirePlumber keeps it from there', () async {
      pactl.renderers.addAll({5: (40, false), 6: (100, false)});
      await player.setVolume(25);
      expect(pactl.renderers, {5: (25, false), 6: (25, false)});
      expect(await settings.get(SettingsKeys.engineVolume), isNull);
      await player.setVolume(130);
      expect(pactl.renderers[5], (100, false), reason: '0 to 100');
    });

    test('a volume chosen while nothing plays goes to the next item that has sound', () async {
      await player.setVolume(30);
      expect(await settings.get(SettingsKeys.engineVolume), '30');
      expect(await player.sound(), const EngineSound(muted: false, volume: 30));

      ww.displaySnapshots = [{'Right monitor (DP-2)': '5'}];
      pactl
        ..renderers[9] = (100, false)
        ..silentLists = 2; // the renderer takes a moment to start
      await player.play({_right: winter});
      await player.volumeCatchUp;

      expect(pactl.renderers[9], (30, false));
      expect(await settings.get(SettingsKeys.engineVolume), isNull, reason: 'WirePlumber keeps it now');
      expect(slept, [player.pollInterval, player.pollInterval]);
    });

    test('an item without sound leaves a chosen volume for the next', () async {
      player = makePlayer(soundTimeout: Duration.zero);
      await player.setVolume(30);
      ww.displaySnapshots = [{'Right monitor (DP-2)': '5'}];
      await player.play({_right: winter});
      await player.volumeCatchUp;
      expect(await settings.get(SettingsKeys.engineVolume), '30');
    });

    test('unmuting also undoes a mute from the desktop\'s volume control', () async {
      pactl.renderers[5] = (40, true);
      expect((await player.sound()).muted, isTrue, reason: 'every renderer muted counts');

      await player.setMuted(true);
      expect(ww.muted, isTrue);
      await player.setMuted(false);
      expect(ww.muted, isFalse);
      expect(pactl.renderers[5], (40, false));
    });

    test('an item\'s own sound switches through its Waywallen setting', () async {
      expect(await player.playsSound(winter), isTrue);
      await player.setPlaysSound(winter, false);
      expect(ww.overrides['47'], {'waywallen.enable_audio': 'false'}, reason: 'Waywallen\'s id for it');
      expect(await player.playsSound(winter), isFalse);
      await player.setPlaysSound(winter, true);
      expect(await player.playsSound(winter), isTrue);

      final web = (await player.wallpapers()).firstWhere((w) => w.type == EngineType.web);
      ww.noAudioSwitch.add(web.id);
      expect(await player.playsSound(web.ref), isNull);
      await expectLater(player.setPlaysSound(web.ref, false), throwsA(isA<WaywallenException>()));
      await expectLater(
        player.playsSound(const EngineRef(key: 'workshop:1', name: 'Gone')),
        throwsA(isA<WaywallenException>().having((e) => e.message, 'message', contains("doesn't have Gone"))),
      );
    });

    test("an item's own settings are Waywallen's, less the sound switch", () async {
      final properties = await player.properties(winter);
      expect(properties.map((p) => p.key), ['schemecolor', 'waywallen.playback_speed']);
      expect(properties.first.label, 'Scheme color');
      await player.setProperties(winter, {'waywallen.playback_speed': 150.0});
      await player.setProperties(winter, {'schemecolor': '1 0 0'});
      expect(ww.overrides['47'], {'waywallen.playback_speed': '150', 'schemecolor': '1 0 0'});
      final now = {for (final p in await player.properties(winter)) p.key: p};
      expect(now['waywallen.playback_speed']!.value, 150);
      expect(now['schemecolor']!.changed, isTrue);
      await player.setProperties(winter, {'schemecolor': null});
      expect(ww.overrides['47'], {'waywallen.playback_speed': '150'});
    });

    test('a screen already on Waywallen plays straight away', () async {
      ww.displaySnapshots = [{'Right monitor (DP-2)': '5'}];
      await player.play({_right: winter});

      final script = plasma.scripts.last;
      expect(script, contains('"1":"Right monitor (DP-2)"'), reason: 'screen 1 is DP-2');
      expect(script.indexOf('writeConfig("DisplayName"'), lessThan(script.indexOf('d.wallpaperPlugin = plugin')),
          reason: 'named before switching, so the plugin starts with the right name');
      expect(ww.applies, [['--external-id', '1851524277', '--display', '5']]);
      expect(slept, isEmpty);
    });

    test('after switching a screen, waits for its display and for Waywallen to restore it, then plays', () async {
      plasma.changed = [1];
      ww.displaySnapshots = [
        {'Left monitor (DP-1)': '2'},
        {'Left monitor (DP-1)': '2', 'Right monitor (DP-2)': '6'},
        // Reconnected once more by the time the grace period is over.
        {'Left monitor (DP-1)': '2', 'Right monitor (DP-2)': '7'},
      ];
      await player.play({_right: winter});

      expect(slept, [player.pollInterval, player.recallGrace]);
      expect(ww.applies, [['--external-id', '1851524277', '--display', '7']]);
    });

    test('looks again when a display reconnects between finding it and playing on it', () async {
      ww.displaySnapshots = [
        {'Right monitor (DP-2)': '5'},
        {'Right monitor (DP-2)': '6'},
      ];
      ww.applyFailures.add((4, 'daemon error 600 (status 3): display 5 is not registered'));
      await player.play({_right: winter});
      expect(ww.applies, [
        ['--external-id', '1851524277', '--display', '5'],
        ['--external-id', '1851524277', '--display', '6'],
      ]);
    });

    test('one item on both screens is one request; different items are one each', () async {
      ww.displaySnapshots = [{'Left monitor (DP-1)': '1', 'Right monitor (DP-2)': '2'}];
      await player.play({_left: winter, _right: winter});
      expect(ww.applies.single, ['--external-id', '1851524277', '--display', '1', '--display', '2']);

      ww.calls.clear();
      await player.play({_left: winter, _right: snow});
      expect(ww.applies, [
        ['--external-id', '1851524277', '--display', '1'],
        ['--external-id', '2720494794', '--display', '2'],
      ]);
    });

    test('refuses the lock screen and gives up on a display that never appears', () async {
      await expectLater(player.play({_lock: winter}), throwsA(isA<WallpaperSetterException>()));

      plasma.changed = [1];
      ww.displaySnapshots = [{}];
      final quick = KdeWaywallenPlayer(
        KdeSetter(
          shell: plasma,
          runProcess: (exe, args) async => ProcessResult(0, 0, exe == 'kscreen-doctor' ? _kscreenJson : '', ''),
        ),
        WaywallenClient(runProcess: ww.call, environment: const {'PATH': ''}, executable: Platform.resolvedExecutable),
        connectTimeout: Duration.zero,
        sleep: (_) async {},
        pluginInstalled: () => true,
      );
      await expectLater(
        quick.play({_right: winter}),
        throwsA(isA<WaywallenException>().having((e) => e.message, 'message', contains('Right monitor (DP-2)'))),
      );
    });

    test('reports what is missing before anything else', () async {
      expect(await player.availability(), EngineAvailability.ready);
      ww.running = false;
      expect(await player.availability(), EngineAvailability.notRunning);

      final noPlugin = KdeWaywallenPlayer(
        KdeSetter(shell: plasma),
        WaywallenClient(runProcess: ww.call, environment: const {'PATH': ''}, executable: Platform.resolvedExecutable),
        pluginInstalled: () => false,
      );
      expect(await noPlugin.availability(), EngineAvailability.pluginMissing);

      final notInstalled = KdeWaywallenPlayer(
        KdeSetter(shell: plasma),
        WaywallenClient(runProcess: ww.call, environment: const {'PATH': ''}),
        pluginInstalled: () => true,
      );
      expect(await notInstalled.availability(), EngineAvailability.notInstalled);
    });
  });
}
