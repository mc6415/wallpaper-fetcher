// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;
import 'package:wallpaper_core/wallpaper_core.dart';
import 'package:wallpaper_fetcher/features/engine/engine_install_tile.dart';
import 'package:wallpaper_fetcher/features/engine/workshop_controller.dart';

import 'support/test_services.dart';

class _Library extends EngineLibrary {
  _Library() : super(steamDirs: const [], downloadDirs: const [], steamcmdRoot: '/nonexistent');

  ({String dir, bool byApp})? found;

  @override
  Future<({String dir, bool byApp})?> installedEngine() async => found;
}

class _Downloads extends WorkshopDownloads {
  _Downloads(SettingsStore settings, String root) : super(steamcmd: SteamCmd(root: root), settings: settings);

  String? signedInAs = 'me';
  bool? owns;
  var installs = 0;
  var stops = 0;
  var removes = 0;
  var _state = EngineInstallState.idle;
  final _changes = StreamController<EngineInstallState>.broadcast();

  void emit(EngineInstallState state) {
    _state = state;
    _changes.add(state);
  }

  @override
  Future<String?> account() async => signedInAs;
  @override
  Future<bool?> ownsWallpaperEngine({bool check = true}) async => owns;
  @override
  EngineInstallState get engineInstall => _state;
  @override
  Stream<EngineInstallState> get engineInstallChanges => _changes.stream;
  @override
  Future<void> installWallpaperEngine(SteamLoginPrompts prompts) async {
    installs++;
    emit(const EngineInstallState(EngineInstallStage.installing, note: 'downloading', done: 256 << 20, total: 1 << 30));
  }

  @override
  void stopEngineInstall() => stops++;
  @override
  Future<void> removeWallpaperEngine() async => removes++;
}

void main() {
  late TestEnv env;
  late _Library library;
  late _Downloads downloads;

  tearDown(() async => env.dispose());

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 6; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> pump(WidgetTester tester, {({String dir, bool byApp})? found, bool? owns}) async {
    env = (await tester.runAsync(TestEnv.create))!;
    library = _Library()..found = found;
    downloads = _Downloads(env.services.settings, p.join(env.temp.path, 'steamcmd'))..owns = owns;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          ...env.overrides,
          workshopDownloadsProvider.overrideWithValue(downloads),
          engineLibraryProvider.overrideWithValue(library),
        ],
        retry: (_, _) => null,
        child: const MaterialApp(home: Scaffold(body: WallpaperEngineInstallTile())),
      ),
    );
    await settle(tester);
  }

  testWidgets("confirms it's found in Steam, whether or not the account owns it", (tester) async {
    await pump(tester, found: (dir: '/games/steamapps/common/wallpaper_engine', byApp: false));
    expect(find.text('Wallpaper Engine found'), findsOneWidget);
    expect(find.textContaining('In your Steam library, in /games/steamapps/common/wallpaper_engine.'), findsOneWidget);
    expect(find.text('Remove'), findsNothing, reason: "Steam's copy isn't ours to remove");
  });

  testWidgets('hidden when the account does not own it, or it is not known', (tester) async {
    await pump(tester, owns: false);
    expect(find.byType(ListTile), findsNothing);
  });

  testWidgets('offers to install it to an owner, with progress and stop', (tester) async {
    await pump(tester, owns: true);
    expect(find.text('Install Wallpaper Engine'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, 'Install'));
    await settle(tester);
    expect(downloads.installs, 1);
    expect(find.text('Installing Wallpaper Engine'), findsOneWidget);
    expect(find.text('Downloading: 256.0 MB of 1.0 GB'), findsOneWidget);
    expect(tester.widget<LinearProgressIndicator>(find.byType(LinearProgressIndicator)).value, 0.25);
    await tester.tap(find.text('Stop'));
    expect(downloads.stops, 1);

    downloads.emit(const EngineInstallState(EngineInstallStage.failed, error: 'There was a problem.'));
    await settle(tester);
    expect(find.text("Couldn't install it: There was a problem."), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Try again'), findsOneWidget);

    library.found = (dir: '/data/steamcmd/home/Steam/steamapps/common/wallpaper_engine', byApp: true);
    downloads.emit(const EngineInstallState(EngineInstallStage.done));
    await settle(tester);
    expect(find.text('Wallpaper Engine installed'), findsOneWidget);
    await tester.tap(find.widgetWithText(OutlinedButton, 'Remove'));
    await settle(tester);
    await tester.tap(find.widgetWithText(FilledButton, 'Remove'));
    await settle(tester);
    expect(downloads.removes, 1);
  });
}
