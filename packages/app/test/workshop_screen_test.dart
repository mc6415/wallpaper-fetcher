// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;
import 'package:wallpaper_core/wallpaper_core.dart';
import 'package:wallpaper_fetcher/features/engine/workshop_controller.dart';
import 'package:wallpaper_fetcher/features/engine/workshop_screen.dart';

import 'engine_screen_test.dart' show FakePlayer;
import 'support/test_services.dart';

final _aurora = WorkshopItem(
  id: '111',
  title: 'Aurora Peaks',
  size: 50 * 1024 * 1024,
  updated: DateTime.utc(2026, 11, 1),
  tags: const ['Wallpaper', 'Scene', 'Everyone', 'Nature'],
  description: 'Lights over the mountains.',
);

/// A Lonely Winter, which [FakePlayer] already has (from Steam).
const _winter = WorkshopItem(id: '1851524277', title: 'A Lonely Winter', tags: ['Scene', 'Everyone']);

class _FakeBrowser extends WorkshopBrowser {
  _FakeBrowser() : super(dio: Dio());

  final queries = <(WorkshopQuery, int)>[];

  @override
  Future<WorkshopPage> search(WorkshopQuery query, {int page = 1, Set<String> seen = const {}}) async {
    queries.add((query, page));
    if (page > 1) return const WorkshopPage([], ids: []);
    return WorkshopPage([_aurora, _winter], ids: const ['111', '1851524277']);
  }
}

class _FakeDownloads extends WorkshopDownloads {
  _FakeDownloads(SettingsStore settings, String root) : super(steamcmd: SteamCmd(root: root), settings: settings);

  String? signedInAs;
  final signIns = <(String, String?, String?)>[];
  final requested = <String>[];
  final cancelled = <String>[];
  final done = <String, DateTime>{};
  var _states = <String, WorkshopDownloadState>{};
  final _changes = StreamController<Map<String, WorkshopDownloadState>>.broadcast();
  final _finished = StreamController<WorkshopItem>.broadcast();

  void emit(WorkshopDownloadState state) {
    _states = {..._states, state.item.id: state};
    if (state.stage == WorkshopDownloadStage.done) done[state.item.id] = state.item.updated!;
    _changes.add(_states);
    if (state.stage == WorkshopDownloadStage.done) _finished.add(state.item);
  }

  @override
  Map<String, WorkshopDownloadState> get states => _states;
  @override
  Stream<Map<String, WorkshopDownloadState>> get changes => _changes.stream;
  @override
  Stream<WorkshopItem> get finished => _finished.stream;
  @override
  Future<String?> account() async => signedInAs;

  @override
  Future<void> signIn(String account, SteamLoginPrompts prompts, {String? code, void Function(String note)? note}) async {
    note?.call('Signing in to Steam');
    final password = await prompts.password();
    final code = await prompts.guardCode(email: true);
    signIns.add((account, password, code));
    signedInAs = account;
  }

  @override
  void download(WorkshopItem item, SteamLoginPrompts prompts) {
    requested.add(item.id);
    emit(WorkshopDownloadState(item, WorkshopDownloadStage.downloading, progress: 0.25));
  }

  @override
  void cancel(String id) => cancelled.add(id);

  @override
  Future<Map<String, DateTime>> downloaded() async => done;
}

void main() {
  late TestEnv env;
  late _FakeBrowser browser;
  late _FakeDownloads downloads;

  tearDown(() async => env.dispose());

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 8; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Future<void> pump(WidgetTester tester) async {
    tester.view.physicalSize = const Size(1600, 1200);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    browser = _FakeBrowser();
    env = (await tester.runAsync(() => TestEnv.create(engine: FakePlayer(), workshop: browser)))!;
    downloads = _FakeDownloads(env.services.settings, p.join(env.temp.path, 'steamcmd'));
    await tester.pumpWidget(
      ProviderScope(
        overrides: [...env.overrides, workshopDownloadsProvider.overrideWithValue(downloads)],
        retry: (_, _) => null,
        child: const MaterialApp(home: WorkshopScreen()),
      ),
    );
    await settle(tester);
  }

  Future<void> unmount(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump(Duration.zero);
  }

  testWidgets('downloads an item after signing in, shows its progress, then offers to play it', (tester) async {
    await pump(tester);
    expect(find.text('Aurora Peaks'), findsOneWidget);
    expect(find.text('Scene · 50.0 MB'), findsOneWidget);
    expect(find.byTooltip('Play as wallpaper'), findsOneWidget, reason: 'A Lonely Winter is in Steam already');
    expect(find.text('Sign in to Steam'), findsOneWidget);

    await tester.tap(find.byTooltip('Download (50.0 MB)'));
    await settle(tester);
    expect(find.text('Steam account name'), findsOneWidget);
    await tester.enterText(find.widgetWithText(TextField, 'Steam account name'), 'gaben');
    await tester.enterText(find.widgetWithText(TextField, 'Password'), 'hunter2');
    await tester.pump();
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await settle(tester);

    expect(find.text('Steam Guard code'), findsOneWidget);
    expect(find.textContaining('Steam has emailed you a code'), findsOneWidget);
    await tester.enterText(find.widgetWithText(TextField, 'Code'), ' F7K2Q ');
    await tester.pump();
    await tester.tap(find.widgetWithText(FilledButton, 'Continue'));
    await settle(tester);

    expect(downloads.signIns, [('gaben', 'hunter2', 'F7K2Q')]);
    expect(downloads.requested, ['111']);
    expect(find.text('gaben'), findsOneWidget, reason: 'the account shows in the bar');
    final progress = tester.widget<CircularProgressIndicator>(
      find.descendant(of: find.byType(WorkshopActionButton).first, matching: find.byType(CircularProgressIndicator)),
    );
    expect(progress.value, 0.25);

    await tester.tap(find.byTooltip('Downloading. Click to stop.'));
    expect(downloads.cancelled, ['111']);

    downloads.emit(WorkshopDownloadState(_aurora, WorkshopDownloadStage.done, progress: 1));
    await settle(tester);
    expect(find.text('Downloaded Aurora Peaks.'), findsOneWidget);
    expect(find.byTooltip('Play as wallpaper'), findsNWidgets(2));
    await unmount(tester);
  });

  testWidgets('filters by age rating, kept for next time, and shows details', (tester) async {
    await pump(tester);
    expect(browser.queries.first.$1.age, WorkshopAgeRating.everyone);
    // Few results, so the next page is asked for straight away; it has
    // nothing new, so that's the end.
    expect(browser.queries.map((q) => q.$2), [1, 2]);

    await tester.tap(find.text('Everyone'));
    await settle(tester);
    await tester.tap(find.text('Everyone and Questionable').last);
    await settle(tester);
    expect(browser.queries.last.$1.age, WorkshopAgeRating.questionable);
    final saved = await tester.runAsync(() => env.services.settings.get(SettingsKeys.workshopAgeRating));
    expect(saved, 'questionable');

    await tester.tap(find.text('Aurora Peaks'));
    await settle(tester);
    expect(find.text('Lights over the mountains.'), findsOneWidget);
    expect(find.text('Everyone, Nature'), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Download'), findsOneWidget);
    expect(find.text('Steam Workshop page'), findsOneWidget);
    await unmount(tester);
  });
}
