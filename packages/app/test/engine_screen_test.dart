// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';
import 'package:wallpaper_fetcher/app.dart';
import 'package:wallpaper_fetcher/features/engine/engine_screen.dart';

import 'support/test_services.dart';

class FakePlayer implements EnginePlayer {
  EngineAvailability state = EngineAvailability.ready;
  final played = <String>[];
  var started = 0;

  @override
  Future<EngineAvailability> availability() async => state;

  @override
  Future<List<EngineWallpaper>> wallpapers() async => const [
    EngineWallpaper(
      id: '47',
      name: 'A Lonely Winter',
      type: EngineType.scene,
      resource: '/s/431960/1851524277/scene.pkg',
      workshopId: '1851524277',
      tags: ['Landscape'],
      description: 'Snow falling on a cabin.',
      width: 3840,
      height: 2160,
    ),
    EngineWallpaper(id: '87', name: 'Snowy Winter Day', type: EngineType.video, resource: '/s/431960/2720494794/snow.mp4', workshopId: '2720494794', tags: ['Landscape']),
    EngineWallpaper(id: '19', name: 'Module Visualizer', type: EngineType.web, resource: '/s/431960/1081733658', workshopId: '1081733658', tags: ['Music']),
  ];

  @override
  Future<void> start() async => started++;

  @override
  Future<void> play(Map<DisplayTarget, EngineRef> assignments) async {
    for (final MapEntry(key: t, value: item) in assignments.entries) {
      played.add('${t.id}=${item.name}');
    }
  }

  bool muted = false;
  int volume = 80;

  /// Items with their own sound switched off, by key.
  final soundOff = <String>{};

  @override
  Future<EngineSound> sound() async => EngineSound(muted: muted, volume: volume, playing: true);

  @override
  Future<void> setVolume(int percent) async => volume = percent;

  @override
  Future<void> setMuted(bool value) async => muted = value;

  @override
  Future<bool?> playsSound(EngineRef item) async => item.type == EngineType.web ? null : !soundOff.contains(item.key);

  @override
  Future<void> setPlaysSound(EngineRef item, bool on) async => on ? soundOff.remove(item.key) : soundOff.add(item.key);

  /// Null: no switch (as Waywallen).
  bool? listening;

  @override
  Future<bool?> audioResponse() async => listening;

  @override
  Future<void> setAudioResponse(bool on) async => listening = on;

  /// Where items play, by key; the rest through the built-in player.
  final routed = <String, EngineRoute>{};

  /// What each screen plays through, by target id.
  final renderers = <String, EngineRenderer>{};

  @override
  Future<Map<String, EngineRoute>> routes(Iterable<EngineRef> items) async => {
    for (final item in items) item.key: routed[item.key] ?? (renderer: EngineRenderer.builtin, reasons: const <String>[]),
  };

  @override
  Future<Map<String, EngineRenderer>> screenRenderers() async => renderers;

  /// Each item's settings, by key.
  final settings = <String, List<EngineProperty>>{};

  @override
  Future<List<EngineProperty>> properties(EngineRef item) async => settings[item.key] ?? const [];

  @override
  Future<void> setProperties(EngineRef item, Map<String, Object?> values) async {
    settingsCalls++;
    settings[item.key] = [
      for (final p in settings[item.key] ?? const <EngineProperty>[])
        values.containsKey(p.key) ? p.withValue(values[p.key] ?? p.defaultValue) : p,
    ];
  }

  /// How many times settings were changed.
  var settingsCalls = 0;
}

void main() {
  late TestEnv env;
  late FakePlayer player;

  tearDown(() async => env.dispose());

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 8; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> pump(WidgetTester tester, Widget child) async {
    tester.view.physicalSize = const Size(1600, 1200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(ProviderScope(overrides: env.overrides, retry: (_, _) => null, child: child));
    await settle(tester);
  }

  Future<void> unmount(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(Duration.zero);
  }

  testWidgets('lists items, filters them, and plays one on a chosen monitor', (tester) async {
    player = FakePlayer();
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));

    expect(find.text('Wallpaper Engine · 3'), findsOneWidget);
    expect(find.text('A Lonely Winter'), findsOneWidget);
    expect(find.text('Module Visualizer'), findsOneWidget);

    await tester.enterText(find.byType(SearchBar), 'landscape');
    await settle(tester);
    expect(find.text('Wallpaper Engine · 2 of 3'), findsOneWidget);
    expect(find.text('Module Visualizer'), findsNothing);

    await tester.tap(find.text('A Lonely Winter'));
    await settle(tester);
    expect(find.text('Snow falling on a cabin.'), findsOneWidget);
    expect(find.text('Steam Workshop page'), findsOneWidget);
    expect(find.text('Lock screen'), findsNothing, reason: 'monitors only');

    await tester.tap(find.text('Right monitor (DP-2)'));
    await settle(tester);
    expect(player.played, ['DP-2=A Lonely Winter']);
    expect(find.text('Playing A Lonely Winter on right monitor (DP-2).'), findsOneWidget);

    final now = await tester.runAsync(() => env.services.history.nowShowing());
    expect(now!['DP-2']!.engine!.workshopId, '1851524277');
    await settle(tester);
    expect(find.textContaining('A Lonely Winter ·'), findsOneWidget, reason: 'the strip shows what DP-2 plays');
    await unmount(tester);
  });

  testWidgets('mutes, sets the volume, and switches one item\'s own sound off', (tester) async {
    player = FakePlayer();
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));
    expect(find.text('80%'), findsOneWidget);

    await tester.tap(find.byTooltip('Mute Wallpaper Engine'));
    await settle(tester);
    expect(player.muted, isTrue);
    expect(find.text('Muted'), findsOneWidget);
    await tester.tap(find.byTooltip('Unmute Wallpaper Engine'));
    await settle(tester);
    expect(player.muted, isFalse);

    await tester.drag(find.byType(Slider), const Offset(-300, 0));
    await settle(tester);
    expect(player.volume, 0);
    expect(find.text('0%'), findsOneWidget);

    await tester.tap(find.text('A Lonely Winter'));
    await settle(tester);
    final toggle = find.widgetWithText(SwitchListTile, 'Play its sound');
    expect(tester.widget<SwitchListTile>(toggle).value, isTrue);
    await tester.tap(toggle);
    await settle(tester);
    expect(player.soundOff, {'workshop:1851524277'});
    expect(tester.widget<SwitchListTile>(toggle).value, isFalse);

    // Web wallpapers have no such switch.
    await tester.tapAt(const Offset(10, 10));
    await settle(tester);
    await tester.tap(find.text('Module Visualizer'));
    await settle(tester);
    expect(find.text('Steam Workshop page'), findsOneWidget);
    expect(find.text('Play its sound'), findsNothing);
    await unmount(tester);
  });

  testWidgets('lets scenes listen or not, where that can be switched', (tester) async {
    player = FakePlayer();
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));
    // Waywallen's scenes always listen: no button.
    expect(find.byIcon(Icons.graphic_eq), findsNothing);
    expect(find.byIcon(Icons.music_off_outlined), findsNothing);
    await unmount(tester);
    await tester.runAsync(env.dispose);

    player = FakePlayer()..listening = true;
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));
    expect(find.byIcon(Icons.graphic_eq), findsOneWidget);
    await tester.tap(find.byIcon(Icons.graphic_eq));
    await settle(tester);
    expect(player.listening, isFalse);
    expect(find.byIcon(Icons.music_off_outlined), findsOneWidget);
    await tester.tap(find.byIcon(Icons.music_off_outlined));
    await settle(tester);
    expect(player.listening, isTrue);
    await unmount(tester);
  });

  testWidgets("an item's own settings: shown as their conditions say, changed and reset", (tester) async {
    player = FakePlayer();
    player.settings['workshop:1851524277'] = parseEngineProperties({
      'snow': {'order': 0, 'text': 'Snow', 'type': 'bool', 'value': true},
      'amount': {'order': 1, 'text': 'Amount of snow', 'type': 'slider', 'value': 5, 'min': 0, 'max': 10, 'condition': 'snow.value'},
      'clock': {
        'order': 2,
        'text': 'Clock',
        'type': 'combo',
        'value': '0',
        'options': [
          {'label': '24 hours', 'value': '0'},
          {'label': '12 hours', 'value': '1'},
        ],
      },
      'schemecolor': {'order': 3, 'text': 'ui_browse_properties_scheme_color', 'type': 'color', 'value': '0 0 1'},
    });
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));
    await tester.tap(find.text('A Lonely Winter'));
    await settle(tester);

    expect(find.text('Settings'), findsOneWidget);
    expect(find.text('As its author made it'), findsOneWidget);
    await tester.tap(find.text('Settings'));
    await settle(tester);
    expect(find.text('Amount of snow'), findsOneWidget);
    expect(find.text('Scheme color'), findsOneWidget);

    // Snow off hides the amount, as its condition says.
    await tester.tap(find.widgetWithText(SwitchListTile, 'Snow'));
    await settle(tester);
    final snow = player.settings['workshop:1851524277']!.firstWhere((p) => p.key == 'snow');
    expect(snow.value, isFalse);
    expect(find.text('Amount of snow'), findsNothing);
    expect(find.text('1 changed'), findsOneWidget);

    await tester.tap(find.text('24 hours'));
    await settle(tester);
    await tester.tap(find.text('12 hours').last);
    await settle(tester);
    expect(player.settings['workshop:1851524277']!.firstWhere((p) => p.key == 'clock').value, '1');
    expect(find.text('2 changed'), findsOneWidget);

    await tester.ensureVisible(find.text('Reset all'));
    final before = player.settingsCalls;
    await tester.tap(find.text('Reset all'));
    await settle(tester);
    expect(player.settings['workshop:1851524277']!.every((p) => !p.changed), isTrue);
    expect(player.settingsCalls - before, 1, reason: 'one change, so the scene restarts once');
    expect(find.text('As its author made it'), findsOneWidget);
    await unmount(tester);
  });

  testWidgets('says where items play: a marker when not the built-in player, the reason, and per screen', (tester) async {
    player = FakePlayer();
    player.routed['workshop:2720494794'] = (renderer: EngineRenderer.waywallen, reasons: const ['audio response']);
    player.routed['workshop:1081733658'] = (renderer: EngineRenderer.builtin, reasons: const ['puppet animation layers']);
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));

    expect(find.text('Waywallen'), findsOneWidget, reason: 'only Snowy Winter Day goes there');
    expect(find.text('May look different'), findsOneWidget);
    await tester.tap(find.text('Snowy Winter Day'));
    await settle(tester);
    expect(find.text('Plays through Waywallen'), findsOneWidget);
    expect(find.textContaining('audio response'), findsWidgets);

    player.renderers['DP-2'] = EngineRenderer.waywallen;
    await tester.tap(find.text('Right monitor (DP-2)'));
    await settle(tester);
    expect(find.widgetWithText(Tooltip, 'Waywallen'), findsWidgets);
    expect(find.byTooltip('Playing through Waywallen'), findsOneWidget, reason: "the screen's card says so");

    await tester.tap(find.text('A Lonely Winter'));
    await settle(tester);
    expect(find.text('Plays through the built-in player'), findsOneWidget);
    await unmount(tester);
  });

  testWidgets('an item without settings has no Settings', (tester) async {
    player = FakePlayer();
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));
    await tester.tap(find.text('A Lonely Winter'));
    await settle(tester);
    expect(find.text('Steam Workshop page'), findsOneWidget);
    expect(find.text('Settings'), findsNothing);
    await unmount(tester);
  });

  testWidgets('says when Waywallen is not running and offers to open it', (tester) async {
    player = FakePlayer()..state = EngineAvailability.notRunning;
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const MaterialApp(home: EngineScreen()));

    expect(find.text("Waywallen isn't running"), findsOneWidget);
    player.state = EngineAvailability.ready;
    await tester.tap(find.text('Open Waywallen'));
    await tester.pump(const Duration(seconds: 4)); // the wait for Waywallen to come up
    await settle(tester);
    expect(player.started, 1);
    expect(find.text('A Lonely Winter'), findsOneWidget);
    await unmount(tester);
  });

  testWidgets('the Engine tab is there only with a player', (tester) async {
    env = (await tester.runAsync(() => TestEnv.create()))!;
    await pump(tester, const WallpaperFetcherApp());
    expect(find.text('Engine'), findsNothing);
    await unmount(tester);
    await tester.runAsync(env.dispose);

    player = FakePlayer();
    env = (await tester.runAsync(() => TestEnv.create(engine: player)))!;
    await pump(tester, const WallpaperFetcherApp());
    await tester.tap(find.text('Engine'));
    await settle(tester);
    expect(find.text('Wallpaper Engine · 3'), findsOneWidget);
    await unmount(tester);
  });
}
