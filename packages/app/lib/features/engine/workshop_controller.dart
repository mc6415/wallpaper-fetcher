import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_riverpod/misc.dart' show ProviderOrFamily;
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../providers.dart';

/// The Steam Workshop browser; null where downloads couldn't be played.
final workshopBrowserProvider = Provider<WorkshopBrowser?>((ref) => ref.watch(servicesProvider).workshop);

final workshopDownloadsProvider = Provider<WorkshopDownloads?>(
  (ref) => ref.watch(servicesProvider).workshopDownloads,
);

/// The Steam account downloads use; null until you sign in.
final steamAccountProvider = FutureProvider<String?>((ref) async => ref.watch(workshopDownloadsProvider)?.account());

/// This run's downloads, by Workshop id, as they change.
final workshopDownloadStatesProvider = StreamProvider<Map<String, WorkshopDownloadState>>((ref) async* {
  final downloads = ref.watch(workshopDownloadsProvider);
  if (downloads == null) {
    yield const {};
    return;
  }
  yield downloads.states;
  yield* downloads.changes;
});

/// What's been downloaded (any run), by Workshop id, with when each was
/// last updated on the Workshop as downloaded.
final workshopDownloadedProvider = FutureProvider<Map<String, DateTime>>(
  (ref) async => await ref.watch(workshopDownloadsProvider)?.downloaded() ?? const {},
);

/// Refreshes the Engine tab's lists as downloads finish, and as Wallpaper
/// Engine itself installs. Watched by the screens that show them.
final workshopRefreshProvider = Provider<void>((ref) {
  final downloads = ref.watch(workshopDownloadsProvider);
  if (downloads == null) return;
  final sub = downloads.finished.listen((_) => refreshAfterWorkshopChange(ref.invalidate));
  final engine = downloads.engineInstallChanges.listen((state) {
    if (state.stage == EngineInstallStage.done) refreshAfterEngineChange(ref.invalidate);
  });
  ref.onDispose(() {
    sub.cancel();
    engine.cancel();
  });
});

/// Finds Wallpaper Engine installs, Steam's or the app's.
final engineLibraryProvider = Provider<EngineLibrary>((ref) => EngineLibrary());

/// The installed Wallpaper Engine scenes take shared assets from, if any.
final installedEngineProvider = FutureProvider<({String dir, bool byApp})?>(
  (ref) => ref.watch(engineLibraryProvider).installedEngine(),
);

/// Whether the signed-in Steam account owns Wallpaper Engine; null when not
/// signed in or not known. May start SteamCMD to ask Steam, once per account.
final ownsEngineProvider = FutureProvider<bool?>((ref) async {
  final downloads = ref.watch(workshopDownloadsProvider);
  if (downloads == null || await ref.watch(steamAccountProvider.future) == null) return null;
  return downloads.ownsWallpaperEngine();
});

/// Installing Wallpaper Engine itself, as it goes.
final engineInstallProvider = StreamProvider<EngineInstallState>((ref) async* {
  final downloads = ref.watch(workshopDownloadsProvider);
  if (downloads == null) {
    yield EngineInstallState.idle;
    return;
  }
  yield downloads.engineInstall;
  yield* downloads.engineInstallChanges;
});

/// After Wallpaper Engine is installed or removed: `ref.invalidate`. Scenes'
/// shared assets change, and so does whether they look right.
void refreshAfterEngineChange(void Function(ProviderOrFamily provider, {bool asReload}) invalidate) {
  invalidate(installedEngineProvider);
  invalidate(engineWallpapersProvider);
  invalidate(engineRoutesProvider);
}

/// After an item is downloaded or removed: `ref.invalidate`.
void refreshAfterWorkshopChange(void Function(ProviderOrFamily provider, {bool asReload}) invalidate) {
  invalidate(workshopDownloadedProvider);
  invalidate(engineWallpapersProvider);
  invalidate(engineRoutesProvider);
}

final class WorkshopResults {
  const WorkshopResults({
    required this.query,
    this.items = const [],
    this.page = 0,
    this.seen = const {},
    this.hasMore = true,
    this.loading = false,
    this.error,
  });

  final WorkshopQuery query;
  final List<WorkshopItem> items;

  /// The last page fetched (from 1).
  final int page;

  /// Every result so far, shown or not.
  final Set<String> seen;
  final bool hasMore;
  final bool loading;
  final String? error;

  WorkshopResults next({
    List<WorkshopItem>? items,
    int? page,
    Set<String>? seen,
    bool? hasMore,
    bool? loading,
    String? Function()? error,
  }) => WorkshopResults(
    query: query,
    items: items ?? this.items,
    page: page ?? this.page,
    seen: seen ?? this.seen,
    hasMore: hasMore ?? this.hasMore,
    loading: loading ?? this.loading,
    error: error != null ? error() : this.error,
  );
}

/// Workshop search results, a page at a time.
class WorkshopController extends Notifier<WorkshopResults> {
  int _generation = 0;

  /// Pages fetched in a row when everything on one was filtered out.
  static const _maxEmptyPages = 4;

  @override
  WorkshopResults build() {
    final age = WorkshopAgeRating.parse(ref.read(servicesProvider).initialSettings[SettingsKeys.workshopAgeRating]);
    final query = WorkshopQuery(age: age);
    Future.microtask(() => _load(query, reset: true));
    return WorkshopResults(query: query, loading: true);
  }

  Future<void> search(WorkshopQuery query) async {
    if (query.age != state.query.age) {
      await ref.read(servicesProvider).settings.set(SettingsKeys.workshopAgeRating, query.age.name);
    }
    await _load(query, reset: true);
  }

  Future<void> retry() => _load(state.query, reset: state.items.isEmpty);

  Future<void> loadMore() async {
    if (state.loading || !state.hasMore || state.error != null) return;
    await _load(state.query, reset: false);
  }

  Future<void> _load(WorkshopQuery query, {required bool reset}) async {
    final browser = ref.read(workshopBrowserProvider);
    if (browser == null) return;
    final generation = ++_generation;
    state = reset ? WorkshopResults(query: query, loading: true) : state.next(loading: true, error: () => null);
    var page = state.page;
    final seen = {...state.seen};
    final found = <WorkshopItem>[];
    var more = true;
    try {
      for (var tries = 0; tries < _maxEmptyPages && found.isEmpty && more; tries++) {
        final result = await browser.search(query, page: ++page, seen: seen);
        if (!ref.mounted || generation != _generation) return;
        seen.addAll(result.ids);
        found.addAll(result.items);
        more = result.hasMore;
      }
      state = state.next(items: [...state.items, ...found], page: page, seen: seen, hasMore: more, loading: false);
    } on DioException catch (e) {
      if (!ref.mounted || generation != _generation) return;
      final message = switch (e.type) {
        DioExceptionType.connectionError || DioExceptionType.connectionTimeout => "Couldn't reach the Steam Workshop.",
        _ => 'The Steam Workshop didn\'t answer as expected (${e.response?.statusCode ?? e.type.name}).',
      };
      state = state.next(loading: false, error: () => message);
    }
  }
}

final workshopProvider = NotifierProvider<WorkshopController, WorkshopResults>(WorkshopController.new);
