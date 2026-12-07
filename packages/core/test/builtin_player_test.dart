// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:convert';
import 'dart:io';

import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

const _kscreen =
    '{"outputs":[{"name":"DP-1","enabled":true,"connected":true,"pos":{"x":0,"y":0},'
    '"size":{"width":3840,"height":2160},"rotation":1,"priority":1},'
    '{"name":"DP-2","enabled":true,"connected":true,"pos":{"x":2560,"y":0},'
    '"size":{"width":3840,"height":2160},"rotation":1,"priority":2}]}';
const _plasmaScreens = '[{"i":0,"x":0,"y":0,"w":2560,"h":1440},{"i":1,"x":2560,"y":0,"w":2560,"h":1440}]';

class _Plasma implements PlasmaShell {
  final scripts = <String>[];

  /// Each screen's wallpaper plugin, by index.
  var plugins = <String, String>{};

  @override
  Future<String> evaluateScript(String script) async {
    scripts.add(script);
    if (script.contains('screenGeometry')) return _plasmaScreens;
    if (script.contains('var plugins')) return jsonEncode({'plugins': plugins});
    // How many screens the own-plugin script found.
    final match = RegExp(r'var wallpapers = (.*);').firstMatch(script);
    return match == null ? '' : jsonEncode({'screens': (jsonDecode(match.group(1)!) as Map).length});
  }
}

/// What `wallpaper-fetcher-renderer check` says: folders named 333 use
/// audio, the rest are fine.
String _checkOutput(List<List<String>> checks, List<String> args) {
  checks.add(args);
  return [
    for (final folder in args.skip(1))
      jsonEncode({
        'project': folder,
        'reasons': {'333', '444'}.contains(p.basename(folder)) ? ['audio response', 'sound objects (2)'] : [],
        // Left out for 111, as renderers before the count did.
        if (p.basename(folder) == '333') 'sounds': 2,
      }),
  ].join('\n');
}

/// A JSON value assigned to `var NAME = ...;` in a Plasma script.
Object? _scriptVar(String script, String name) => jsonDecode(RegExp('var $name = (.*);').firstMatch(script)!.group(1)!);

Future<void> _project(
  String folder,
  Map<String, Object?> json, {
  List<String> files = const [],
  bool bom = false,
}) async {
  await Directory(folder).create(recursive: true);
  await File(p.join(folder, 'project.json')).writeAsString('${bom ? '\uFEFF' : ''}${jsonEncode(json)}');
  for (final f in files) {
    await File(p.join(folder, f)).writeAsString('x');
  }
}

/// Waywallen, as far as the auto player sees it.
class _FakeWaywallen implements EnginePlayer {
  var ready = true;
  final played = <Map<DisplayTarget, EngineRef>>[];
  final volumes = <int>[];
  var items = <EngineWallpaper>[];

  @override
  Future<EngineAvailability> availability() async => ready ? EngineAvailability.ready : EngineAvailability.notRunning;
  @override
  Future<List<EngineWallpaper>> wallpapers() async => items;
  @override
  Future<void> start() async {}
  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async => played.add(assignments);
  @override
  Future<EngineSound> sound() async => const EngineSound(muted: false, volume: 50);
  @override
  Future<void> setVolume(int percent) async => volumes.add(percent);
  @override
  Future<void> setMuted(bool muted) async {}
  @override
  Future<bool?> playsSound(EngineRef item) async => true;
  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async {}

  @override
  Future<bool?> audioResponse() async => null;

  @override
  Future<void> setAudioResponse(bool on) async {}

  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async => {
    for (final item in items) item.key: (renderer: EngineRenderer.waywallen, reasons: const <String>[]),
  };

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() async => const {};

  /// Settings changed through it: (item key, setting, value).
  final propertiesSet = <(String, String, Object?)>[];

  @override
  Future<List<EngineProperty>> properties(EngineRef item) async => [
    const EngineProperty(key: 'waywallen.playback_speed', label: 'Speed', type: EnginePropertyType.slider, value: 100),
  ];

  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async =>
      propertiesSet.addAll([for (final MapEntry(:key, :value) in values.entries) (item.key, key, value)]);
}

void main() {
  late Directory temp;

  setUp(() async => temp = await Directory.systemTemp.createTemp('wf_builtin_'));
  tearDown(() => temp.delete(recursive: true));

  group('EngineLibrary', () {
    test('reads library folders, with escaped backslashes', () {
      const vdf = r'''
"libraryfolders"
{
	"0"
	{
		"path"		"/home/me/.local/share/Steam"
		"label"		""
	}
	"1"
	{
		"path"		"/mnt/games/Steam Library"
	}
	"2"
	{
		"path"		"D:\\SteamLibrary"
	}
}''';
      expect(EngineLibrary.parseLibraryFolders(vdf), [
        '/home/me/.local/share/Steam',
        '/mnt/games/Steam Library',
        r'D:\SteamLibrary',
      ]);
    });

    test('finds Workshop items, built-in and own projects in every library', () async {
      final steam = p.join(temp.path, 'steam');
      final second = p.join(temp.path, 'second library');
      await Directory(p.join(steam, 'steamapps')).create(recursive: true);
      await File(p.join(steam, 'steamapps', 'libraryfolders.vdf'))
          .writeAsString('"0" { "path" "$steam" } "1" { "path" "$second" }');
      final workshop = p.join(steam, 'steamapps', 'workshop', 'content', '431960');
      await _project(
        p.join(workshop, '111'),
        {'title': 'Rainy Street', 'type': 'scene', 'file': 'scene.json', 'preview': 'preview.gif'},
        files: ['preview.gif'],
      );
      // Written on Windows: a byte order mark, and the file's case differs.
      await _project(
        p.join(workshop, '222'),
        {'title': 'beach', 'type': 'Video', 'file': 'Beach.MP4'},
        files: ['beach.mp4'],
        bom: true,
      );
      await _project(
        p.join(workshop, '333'),
        {
          'title': 'Clock',
          'type': 'web',
          'file': 'index.html',
          'tags': ['Relaxing'],
        },
        files: ['index.html'],
      );
      // A video whose file is gone, an application, and no project at all.
      await _project(p.join(workshop, '444'), {'title': 'Gone', 'type': 'video', 'file': 'gone.mp4'});
      await _project(
        p.join(workshop, '555'),
        {'title': 'App', 'type': 'application', 'file': 'app.exe'},
        files: ['app.exe'],
      );
      await Directory(p.join(workshop, '666')).create();
      final own = p.join(second, 'steamapps', 'common', 'wallpaper_engine', 'projects', 'myprojects', 'mine');
      await _project(own, {'title': 'My Scene', 'type': 'scene'});

      final items = await EngineLibrary(
        steamDirs: [steam],
        downloadDirs: const [],
        steamcmdRoot: '/nonexistent',
      ).wallpapers();
      expect([for (final i in items) i.name], ['beach', 'Clock', 'My Scene', 'Rainy Street']);
      final byName = {for (final i in items) i.name: i};
      expect(byName['Rainy Street']!.key, 'workshop:111');
      expect(byName['Rainy Street']!.resource, p.join(workshop, '111'));
      expect(byName['Rainy Street']!.preview, p.join(workshop, '111', 'preview.gif'));
      expect(byName['beach']!.type, EngineType.video);
      expect(byName['beach']!.resource, p.join(workshop, '222', 'beach.mp4'));
      expect(byName['Clock']!.resource, p.join(workshop, '333', 'index.html'));
      expect(byName['Clock']!.tags, ['Relaxing']);
      final mine = byName['My Scene']!;
      expect(mine.workshopId, isNull);
      expect(mine.key, 'file:${await Directory(own).resolveSymbolicLinks()}');
    });

    test('a library listed twice, or through a symlink, is read once', () async {
      final steam = p.join(temp.path, 'steam');
      await _project(p.join(steam, 'steamapps', 'workshop', 'content', '431960', '1'), {'title': 'A', 'type': 'scene'});
      await File(p.join(steam, 'steamapps', 'libraryfolders.vdf')).writeAsString('"path" "$steam"');
      await Link(p.join(temp.path, 'link')).create(steam);
      final items = await EngineLibrary(
        steamDirs: [steam, p.join(temp.path, 'link')],
        downloadDirs: const [],
        steamcmdRoot: '/nonexistent',
      ).wallpapers();
      expect(items, hasLength(1));
    });
  });

  group('own plugin scripts', () {
    test('settings for each screen, then the plugin', () {
      final script = KdeSetter.buildOwnPluginScript(
        {
          0: const PluginWallpaper(kind: 'scene', source: '/s/111', still: '/s/111/preview.gif'),
          1: const PluginWallpaper(kind: 'video', source: '/v/beach.mp4'),
        },
        renderer: '/r/wallpaper-fetcher-renderer',
        volume: 140,
        muted: false,
        audioResponse: false,
      );
      expect(_scriptVar(script, 'wallpapers'), {
        '0': {'Kind': 'scene', 'Source': '/s/111', 'Image': '/s/111/preview.gif', 'Silent': false, 'Properties': ''},
        '1': {'Kind': 'video', 'Source': '/v/beach.mp4', 'Image': '', 'Silent': false, 'Properties': ''},
      });
      expect(_scriptVar(script, 'shared'), {
        'Renderer': '/r/wallpaper-fetcher-renderer',
        'Volume': 100,
        'Muted': false,
        'AudioResponse': false,
      });
      expect(_scriptVar(script, 'plugin'), KdeSetter.ownPlugin);
      // The plugin starts with its settings, not empty ones.
      expect(script.indexOf('writeConfig'), lessThan(script.indexOf('d.wallpaperPlugin = plugin')));
    });

    test('sound goes only to screens on our plugin', () {
      final script = KdeSetter.buildOwnPluginSoundScript(volume: -5, muted: true);
      expect(_scriptVar(script, 'settings'), {'Volume': 0, 'Muted': true});
      expect(script, contains('if (d.wallpaperPlugin != plugin) continue;'));
    });

    test('scenes listen unless told not to', () {
      final script = KdeSetter.buildOwnPluginScript(
        {0: const PluginWallpaper(kind: 'scene', source: '/s/111')},
        renderer: '/r',
        volume: 50,
        muted: true,
      );
      expect((_scriptVar(script, 'shared') as Map)['AudioResponse'], true);
      final off = KdeSetter.buildOwnPluginSettingsScript({'AudioResponse': false});
      expect(_scriptVar(off, 'settings'), {'AudioResponse': false});
      expect(off, contains('if (d.wallpaperPlugin != plugin) continue;'));
    });
  });

  group('OwnPluginInstall', () {
    late String appImage;
    late List<List<String>> commands;

    /// An AppImage's usr/lib: the app, the plugin and the renderer.
    Future<OwnPluginInstall> shipped({Map<String, String>? environment, String version = '1'}) async {
      appImage = p.join(temp.path, 'usr', 'lib');
      final package = p.join(appImage, 'wallpaper-fetcher-plasma', KdeSetter.ownPlugin);
      await Directory(p.join(package, 'contents', 'ui', 'WeScene')).create(recursive: true);
      await File(p.join(package, 'metadata.json')).writeAsString('{"version": "$version"}');
      await File(p.join(package, 'contents', 'ui', 'WeScene', 'libwescene.so')).writeAsString('module $version');
      await Directory(p.join(appImage, 'wallpaper-fetcher-renderer')).create(recursive: true);
      await File(p.join(appImage, 'wallpaper-fetcher-renderer', 'wallpaper-fetcher-renderer'))
          .writeAsString('renderer $version');
      await Directory(p.join(appImage, 'wallpaper-fetcher')).create(recursive: true);
      commands = [];
      return OwnPluginInstall(
        environment: environment ?? {'HOME': p.join(temp.path, 'home')},
        executable: p.join(appImage, 'wallpaper-fetcher', 'wallpaper_fetcher'),
        runProcess: (exe, args) async {
          commands.add([exe, ...args]);
          return ProcessResult(0, 0, '', '');
        },
      );
    }

    test('finds what the AppImage ships, from the app or the command line', () async {
      final install = await shipped();
      expect(install.bundled?.package, p.join(appImage, 'wallpaper-fetcher-plasma', KdeSetter.ownPlugin));
      final cli = OwnPluginInstall(
        environment: const {},
        executable: p.join(appImage, 'wallpaper-fetcher-cli', 'bin', 'wallpaper_fetcher'),
      );
      expect(cli.bundled?.renderer, p.join(appImage, 'wallpaper-fetcher-renderer', 'wallpaper-fetcher-renderer'));
      final elsewhere = OwnPluginInstall(environment: const {}, executable: p.join(temp.path, 'nowhere', 'app'));
      expect(elsewhere.bundled, isNull);
      expect(elsewhere.available, isFalse);
    });

    test('installs once, updates what changed, and removes what went', () async {
      var install = await shipped();
      final renderer = await install.install();
      final home = p.join(temp.path, 'home', '.local', 'share');
      expect(renderer, p.join(home, 'wallpaper-fetcher', 'bin', 'wallpaper-fetcher-renderer'));
      expect(await File(renderer).readAsString(), 'renderer 1');
      final installed = p.join(home, 'plasma', 'wallpapers', KdeSetter.ownPlugin);
      expect(await File(p.join(installed, 'contents', 'ui', 'WeScene', 'libwescene.so')).readAsString(), 'module 1');
      expect(commands, [
        ['chmod', '755', renderer],
      ]);

      // Nothing changed: nothing written.
      final before = await File(p.join(installed, 'metadata.json')).lastModified();
      commands.clear();
      await install.install();
      expect(commands, isEmpty);
      expect(await File(p.join(installed, 'metadata.json')).lastModified(), before);

      // A new version, and a file the old one had that the new one doesn't.
      await File(p.join(installed, 'contents', 'ui', 'Old.qml')).writeAsString('old');
      install = await shipped(version: '2');
      await install.install();
      expect(await File(p.join(installed, 'contents', 'ui', 'WeScene', 'libwescene.so')).readAsString(), 'module 2');
      expect(await File(renderer).readAsString(), 'renderer 2');
      expect(await File(p.join(installed, 'contents', 'ui', 'Old.qml')).exists(), isFalse);
      expect(Directory(installed).listSync(recursive: true).where((e) => e.path.contains('.new-')), isEmpty);
    });

    test('without a shipped copy, an installed one still works; with neither, a clear error', () async {
      final install = await shipped();
      await install.install();
      final env = {'HOME': p.join(temp.path, 'home')};
      final later = OwnPluginInstall(environment: env, executable: p.join(temp.path, 'elsewhere', 'app'));
      expect(later.available, isTrue);
      expect(await later.install(), later.installedRenderer);
      final none = OwnPluginInstall(
        environment: {'HOME': p.join(temp.path, 'nobody')},
        executable: p.join(temp.path, 'elsewhere', 'app'),
      );
      await expectLater(none.install(), throwsA(isA<WallpaperSetterException>()));
    });
  });

  group('KdeBuiltinPlayer', () {
    late _Plasma plasma;
    late KdeSetter kde;
    late AppDatabase db;
    late SettingsStore settings;
    late String steam;
    late KdeBuiltinPlayer player;
    late List<List<String>> checks;

    setUp(() async {
      checks = [];
      plasma = _Plasma();
      kde = KdeSetter(
        shell: plasma,
        runProcess: (exe, args) async => ProcessResult(0, 0, exe == 'kscreen-doctor' ? _kscreen : '', ''),
      );
      db = AppDatabase(NativeDatabase.memory());
      settings = SettingsStore(db);
      steam = p.join(temp.path, 'steam');
      final workshop = p.join(steam, 'steamapps', 'workshop', 'content', '431960');
      await _project(
        p.join(workshop, '111'),
        {
          'title': 'Rainy Street',
          'type': 'scene',
          'preview': 'preview.jpg',
          'general': {
            'properties': {
              'rain': {'order': 1, 'text': 'ui_rain', 'type': 'bool', 'value': true},
              'schemecolor': {
                'order': 0,
                'text': 'ui_browse_properties_scheme_color',
                'type': 'color',
                'value': '0 0 1',
              },
            },
            'localization': {
              'en-US': {'ui_rain': 'Rain'},
            },
          },
        },
        files: ['preview.jpg'],
      );
      await _project(
        p.join(workshop, '222'),
        {'title': 'Beach', 'type': 'video', 'file': 'beach.mp4'},
        files: ['beach.mp4'],
      );
      await _project(p.join(workshop, '333'), {'title': 'Concert', 'type': 'scene'});
      final env = {'HOME': p.join(temp.path, 'home'), 'PATH': ''};
      final package = p.join(temp.path, 'build', KdeSetter.ownPlugin);
      await Directory(package).create(recursive: true);
      await File(p.join(package, 'metadata.json')).writeAsString('{}');
      final renderer = p.join(temp.path, 'build', 'renderer');
      await File(renderer).writeAsString('renderer');
      player = KdeBuiltinPlayer(
        kde,
        library: EngineLibrary(
          steamDirs: [steam],
          downloadDirs: [p.join(temp.path, 'downloads')],
          steamcmdRoot: '/nonexistent',
        ),
        install: OwnPluginInstall(
          environment: {...env, 'WALLPAPER_FETCHER_PLASMA_PACKAGE': package, 'WALLPAPER_FETCHER_RENDERER': renderer},
          runProcess: (exe, args) async => ProcessResult(0, 0, '', ''),
        ),
        stills: EngineStills(environment: env, directory: p.join(temp.path, 'stills')),
        checker: SceneSupportChecker(
          runProcess: (exe, args) async => ProcessResult(0, 0, _checkOutput(checks, args), ''),
        ),
        settings: settings,
      );
    });

    tearDown(() => db.close());

    test('plays each item on its screen through our plugin, with a still', () async {
      expect(await player.availability(), EngineAvailability.ready);
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      final screens = await kde.screens();
      await player.play({screens[0].target: items['Rainy Street']!, screens[1].target: items['Beach']!});
      final script = plasma.scripts.last;
      final workshop = p.join(steam, 'steamapps', 'workshop', 'content', '431960');
      final wallpapers = _scriptVar(script, 'wallpapers')! as Map;
      expect(wallpapers['${screens[0].index}'], {
        'Kind': 'scene',
        'Source': p.join(workshop, '111'),
        'Image': p.join(workshop, '111', 'preview.jpg'),
        'Silent': false,
        'Properties': '',
      });
      expect((wallpapers['${screens[1].index}'] as Map)['Kind'], 'video');
      final shared = _scriptVar(script, 'shared')! as Map;
      expect(
        shared['Renderer'],
        p.join(temp.path, 'home', '.local', 'share', 'wallpaper-fetcher', 'bin', 'wallpaper-fetcher-renderer'),
      );
      // Muted until asked otherwise; scenes may listen.
      expect(shared['Muted'], true);
      expect(shared['AudioResponse'], true);
    });

    test('refuses the lock screen and items that are gone', () async {
      final screens = await kde.screens();
      const gone = EngineRef(key: 'workshop:999', name: 'Gone', type: EngineType.scene);
      await expectLater(player.play({screens[0].target: gone}), throwsA(isA<WallpaperSetterException>()));
      final lock = (await kde.targets()).firstWhere((t) => t.surface != TargetSurface.home);
      await expectLater(player.play({lock: gone}), throwsA(isA<WallpaperSetterException>()));
    });

    test('asks the renderer about scenes only', () async {
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      final support = await player.support(items.values);
      expect(support[items['Rainy Street']!.key]!.supported, isTrue);
      expect(support[items['Beach']!.key]!.supported, isTrue);
      expect(support[items['Concert']!.key]!.reasons, ['audio response', 'sound objects (2)']);
      expect(checks, hasLength(1));
      expect(checks.single.first, 'check');
      expect(checks.single.skip(1).map(p.basename).toSet(), {'111', '333'});
    });

    group('KdeAutoPlayer', () {
      late _FakeWaywallen waywallen;
      late KdeAutoPlayer auto;
      late Map<String, EngineRef> items;
      late List<PlasmaScreen> screens;

      setUp(() async {
        waywallen = _FakeWaywallen();
        auto = KdeAutoPlayer(player, waywallen);
        items = {for (final w in await player.wallpapers()) w.name: w.ref};
        screens = await kde.screens();
      });

      test('sends what the renderer can draw to our plugin, the rest to Waywallen', () async {
        await auto.play({screens[0].target: items['Rainy Street']!, screens[1].target: items['Concert']!});
        expect(waywallen.played.single, {screens[1].target: items['Concert']!});
        final wallpapers = _scriptVar(plasma.scripts.last, 'wallpapers')! as Map;
        expect(wallpapers.keys, ['${screens[0].index}']);
        expect(auto.played, {items['Rainy Street']!.key: 'builtin', items['Concert']!.key: 'waywallen'});
        // Sound goes to both while Waywallen plays something.
        await auto.setVolume(40);
        expect(waywallen.volumes, [40]);
        expect(await auto.playsSound(items['Concert']!), isTrue);
        expect(await auto.playsSound(items['Rainy Street']!), isNull);
      });

      test("a default project goes to Waywallen as Waywallen knows it", () async {
        // Waywallen has it by its scene file, through Steam's usual link.
        final project = p.join(steam, 'steamapps', 'common', 'wallpaper_engine', 'projects', 'defaultprojects', '333');
        await _project(project, {'title': 'Retro', 'type': 'scene', 'file': 'scene.json'}, files: ['scene.json']);
        final link = p.join(temp.path, 'steam-link');
        await Link(link).create(steam);
        final theirs = EngineWallpaper(
          id: '17',
          name: 'Retro',
          type: EngineType.scene,
          resource: p.join(link, p.relative(project, from: steam), 'scene.json'),
        );
        waywallen.items = [theirs];
        final ours = (await player.wallpapers()).firstWhere((w) => w.name == 'Retro').ref;
        expect(ours.key, isNot(theirs.key));
        await auto.play({screens[0].target: ours});
        expect(waywallen.played.single.values.single.key, theirs.key);
        expect(auto.played, {ours.key: 'waywallen'});
      });

      test("before an item has played, its settings are those of the player that would play it", () async {
        // As after the app restarts, with Concert on Waywallen.
        expect(auto.played, isEmpty);
        expect((await auto.properties(items['Concert']!)).single.key, 'waywallen.playback_speed');
        await auto.setProperties(items['Concert']!, {'waywallen.playback_speed': 150});
        expect(waywallen.propertiesSet, [(items['Concert']!.key, 'waywallen.playback_speed', 150)]);
        expect((await auto.properties(items['Rainy Street']!)).map((p) => p.key), ['schemecolor', 'rain']);
        expect(auto.played, isEmpty, reason: 'only playing decides where an item went');

        waywallen.ready = false;
        expect(
          (await auto.properties(items['Concert']!)).map((p) => p.key),
          isNot(contains('waywallen.playback_speed')),
        );
      });

      test('says where each item plays, and why when not through the built-in player', () async {
        final routes = await auto.routes([items['Rainy Street']!, items['Concert']!, items['Beach']!]);
        expect(routes[items['Rainy Street']!.key]!.renderer, EngineRenderer.builtin);
        expect(routes[items['Rainy Street']!.key]!.reasons, isEmpty);
        expect(routes[items['Beach']!.key]!.renderer, EngineRenderer.builtin, reason: 'videos always play here');
        expect(routes[items['Concert']!.key]!.renderer, EngineRenderer.waywallen);
        expect(routes[items['Concert']!.key]!.reasons, ['audio response', 'sound objects (2)']);

        // Without Waywallen it plays here anyway, and the reasons say what may look wrong.
        waywallen.ready = false;
        final alone = (await auto.routes([items['Concert']!]))[items['Concert']!.key]!;
        expect(alone.renderer, EngineRenderer.builtin);
        expect(alone.reasons, ['audio response', 'sound objects (2)']);
      });

      test("a Workshop item only the app downloaded plays through our plugin, as Waywallen hasn't got it", () async {
        await _project(p.join(temp.path, 'downloads', '444'), {'title': 'Encore', 'type': 'scene'});
        // In both Steam's folder and the app's: Steam's copy, which
        // Waywallen has.
        await _project(p.join(temp.path, 'downloads', '333'), {'title': 'Concert (ours)', 'type': 'scene'});
        final all = {for (final w in await player.wallpapers()) w.name: w};
        expect(all.keys, isNot(contains('Concert (ours)')));
        expect(all['Encore']!.folder, p.join(temp.path, 'downloads', '444'));
        final encore = all['Encore']!.ref;

        final routes = await auto.routes([encore, items['Concert']!]);
        expect(routes[encore.key]!.renderer, EngineRenderer.builtin);
        expect(routes[encore.key]!.reasons, ['audio response', 'sound objects (2)']);
        expect(routes[items['Concert']!.key]!.renderer, EngineRenderer.waywallen);

        await auto.play({screens[0].target: encore});
        expect(waywallen.played, isEmpty);
        expect(auto.played, {encore.key: 'builtin'});
      });

      test('without Waywallen, plays everything through our plugin', () async {
        waywallen.ready = false;
        await auto.play({screens[0].target: items['Concert']!});
        expect(waywallen.played, isEmpty);
        expect((_scriptVar(plasma.scripts.last, 'wallpapers')! as Map).keys, ['${screens[0].index}']);
      });

      test('the renderer is asked once per scene until it changes', () async {
        await auto.play({screens[0].target: items['Rainy Street']!});
        await auto.play({screens[0].target: items['Rainy Street']!});
        expect(checks, hasLength(1));
      });
    });

    test('says which player each screen uses, from its Plasma plugin', () async {
      final screens = await kde.screens();
      plasma.plugins = {'0': KdeSetter.ownPlugin, '1': 'org.kde.image'};
      expect(await player.screenRenderers(), {screens[0].target.id: EngineRenderer.builtin});
      plasma.plugins = {'0': KdeSetter.waywallenPlugin, '1': KdeSetter.ownPlugin};
      expect(await player.screenRenderers(), {
        screens[0].target.id: EngineRenderer.waywallen,
        screens[1].target.id: EngineRenderer.builtin,
      });
      // The built-in player alone plays everything, saying what may look wrong.
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      final routes = await player.routes([items['Concert']!, items['Rainy Street']!]);
      expect(routes[items['Concert']!.key]!.reasons, isNotEmpty);
      expect(routes[items['Rainy Street']!.key]!.reasons, isEmpty);
    });

    test('sound is kept in settings and sent to the plugin', () async {
      expect(await player.sound(), const EngineSound(muted: true, volume: 100));
      await player.setVolume(35);
      await player.setMuted(false);
      expect(await player.sound(), const EngineSound(muted: false, volume: 35));
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Volume': 35, 'Muted': false});
    });

    test("each item's own sound can be switched off", () async {
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      expect(await player.playsSound(items['Beach']!), isTrue, reason: 'a video');
      expect(await player.playsSound(items['Concert']!), isTrue, reason: 'a scene with sounds');
      expect(await player.playsSound(items['Rainy Street']!), isNull, reason: 'a scene without');

      await player.setPlaysSound(items['Beach']!, false);
      expect(await player.playsSound(items['Beach']!), isFalse);
      // Straight away, to the screens showing it.
      final workshop = p.join(steam, 'steamapps', 'workshop', 'content', '431960');
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Silent': true});
      expect(_scriptVar(plasma.scripts.last, 'source'), p.join(workshop, '222', 'beach.mp4'));

      // And whenever it plays.
      final screens = await kde.screens();
      await player.play({screens[0].target: items['Beach']!, screens[1].target: items['Concert']!});
      final wallpapers = _scriptVar(plasma.scripts.last, 'wallpapers')! as Map;
      expect((wallpapers['${screens[0].index}'] as Map)['Silent'], true);
      expect((wallpapers['${screens[1].index}'] as Map)['Silent'], false);

      await player.setPlaysSound(items['Beach']!, true);
      expect(await player.playsSound(items['Beach']!), isTrue);
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Silent': false});
    });

    test("an item's own settings are kept, sent to screens showing it and given when playing", () async {
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      final street = items['Rainy Street']!;
      final properties = await player.properties(street);
      expect(properties.map((p) => (p.key, p.label, p.value)), [
        ('schemecolor', 'Scheme color', '0 0 1'),
        ('rain', 'Rain', true),
      ]);
      expect(await player.properties(items['Beach']!), isEmpty, reason: 'videos have none we use');

      await player.setProperties(street, {'rain': false});
      final workshop = p.join(steam, 'steamapps', 'workshop', 'content', '431960');
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Properties': '{"rain":false}'});
      expect(_scriptVar(plasma.scripts.last, 'source'), p.join(workshop, '111'));
      expect((await player.properties(street)).last.value, isFalse);

      final screens = await kde.screens();
      await player.play({screens[0].target: street});
      final wallpapers = _scriptVar(plasma.scripts.last, 'wallpapers')! as Map;
      expect((wallpapers['${screens[0].index}'] as Map)['Properties'], '{"rain":false}');

      // Back to the author's value: nothing left to give.
      await player.setProperties(street, {'rain': true});
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Properties': ''});
      await player.setProperties(street, {'schemecolor': '1 0 0', 'rain': false});
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Properties': '{"schemecolor":"1 0 0","rain":false}'});
      // Both back at once: one change for the screens, so one restart.
      final before = plasma.scripts.length;
      await player.setProperties(street, {'schemecolor': null, 'rain': null});
      expect(plasma.scripts.length - before, 1);
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'Properties': ''});
      expect((await player.properties(street)).every((p) => !p.changed), isTrue);
    });

    test('audio response is kept in settings, sent to the plugin and given when playing', () async {
      expect(await player.audioResponse(), true);
      await player.setAudioResponse(false);
      expect(await player.audioResponse(), false);
      expect(_scriptVar(plasma.scripts.last, 'settings'), {'AudioResponse': false});
      final items = {for (final w in await player.wallpapers()) w.name: w.ref};
      final screens = await kde.screens();
      await player.play({screens[0].target: items['Rainy Street']!});
      expect((_scriptVar(plasma.scripts.last, 'shared')! as Map)['AudioResponse'], false);
    });
  });

  test('our own player by default, with WALLPAPER_FETCHER_ENGINE picking one for everything', () {
    final kde = KdeSetter(shell: _Plasma());
    expect(createEnginePlayer(kde, environment: const {}), isA<KdeAutoPlayer>());
    expect(createEnginePlayer(kde, environment: const {'WALLPAPER_FETCHER_ENGINE': 'auto'}), isA<KdeAutoPlayer>());
    expect(
      createEnginePlayer(kde, environment: const {'WALLPAPER_FETCHER_ENGINE': 'builtin'}),
      isA<KdeBuiltinPlayer>(),
    );
    expect(
      createEnginePlayer(kde, environment: const {'WALLPAPER_FETCHER_ENGINE': 'waywallen'}),
      isA<KdeWaywallenPlayer>(),
    );
  });

  group('SceneSupportChecker', () {
    test("keeps answers until the scene changes, and doesn't keep failures", () async {
      final scene = p.join(temp.path, 'scene');
      await _project(scene, {'type': 'scene'});
      final renderer = p.join(temp.path, 'renderer');
      await File(renderer).writeAsString('x');
      var runs = 0;
      var fail = true;
      final checker = SceneSupportChecker(
        runProcess: (exe, args) async {
          runs++;
          if (fail) return ProcessResult(0, 1, '', 'no GPU');
          return ProcessResult(0, 0, '${jsonEncode({'project': scene, 'supported': true, 'reasons': []})}\n', '');
        },
      );
      expect((await checker.check(renderer, [scene]))[scene]!.supported, isFalse);
      fail = false;
      expect((await checker.check(renderer, [scene]))[scene]!.supported, isTrue);
      expect((await checker.check(renderer, [scene]))[scene]!.supported, isTrue);
      expect(runs, 2);
      await File(p.join(scene, 'scene.pkg')).writeAsString('new');
      await checker.check(renderer, [scene]);
      expect(runs, 3);
    });
  });
}
