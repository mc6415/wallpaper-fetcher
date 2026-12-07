import 'dart:async';
import 'dart:io';

import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../settings/settings_store.dart';
import 'steamcmd.dart';
import 'workshop_browser.dart';

final _log = Logger('WorkshopDownloads');

enum WorkshopDownloadStage {
  /// Waiting for the ones before it.
  queued,

  /// Setting SteamCMD up or signing in, before the first download.
  preparing,
  downloading,
  done,
  failed,
}

/// Where one item's download is.
final class WorkshopDownloadState {
  const WorkshopDownloadState(this.item, this.stage, {this.progress, this.note, this.error});

  final WorkshopItem item;
  final WorkshopDownloadStage stage;

  /// 0–1 while downloading, when its size is known.
  final double? progress;

  /// What's happening while [WorkshopDownloadStage.preparing].
  final String? note;

  /// Why it failed.
  final String? error;

  bool get active => switch (stage) {
    WorkshopDownloadStage.queued || WorkshopDownloadStage.preparing || WorkshopDownloadStage.downloading => true,
    WorkshopDownloadStage.done || WorkshopDownloadStage.failed => false,
  };
}

enum EngineInstallStage { idle, preparing, installing, done, failed }

/// Where installing Wallpaper Engine itself is.
final class EngineInstallState {
  const EngineInstallState(this.stage, {this.note, this.done = 0, this.total = 0, this.error});

  static const idle = EngineInstallState(EngineInstallStage.idle);

  final EngineInstallStage stage;

  /// What it's doing: "Signing in to Steam", "downloading".
  final String? note;

  /// Bytes so far and in all, once Steam says.
  final int done;
  final int total;
  final String? error;

  double? get progress => total > 0 ? (done / total).clamp(0, 1) : null;

  bool get active => stage == EngineInstallStage.preparing || stage == EngineInstallStage.installing;
}

/// Downloads Workshop items with SteamCMD, signed in to your own Steam
/// account (which needs to own Wallpaper Engine), one after another.
///
/// The account name is kept in settings; the password never is. SteamCMD
/// keeps its own saved sign-in, so the password and any Steam Guard code
/// are asked for again only when that runs out ([SteamLoginPrompts]).
class WorkshopDownloads {
  WorkshopDownloads({
    required this.steamcmd,
    required this._settings,
    this.pollInterval = const Duration(seconds: 1),
    this.attempts = 3,
  });

  final SteamCmd steamcmd;
  final SettingsStore _settings;
  final Duration pollInterval;

  /// Tries per item when Steam stops sending it (it resumes each time).
  final int attempts;

  final _states = <String, WorkshopDownloadState>{};
  final _queue = <String>[];
  final _changes = StreamController<Map<String, WorkshopDownloadState>>.broadcast();
  final _finished = StreamController<WorkshopItem>.broadcast();

  SteamCmdSession? _session;
  String? _current;
  bool _running = false;
  SteamLoginPrompts? _prompts;

  var _engine = EngineInstallState.idle;
  final _engineChanges = StreamController<EngineInstallState>.broadcast();
  SteamCmdSession? _engineSession;
  bool _engineStopped = false;

  /// Every download this run, by Workshop id.
  Map<String, WorkshopDownloadState> get states => Map.unmodifiable(_states);

  Stream<Map<String, WorkshopDownloadState>> get changes => _changes.stream;

  /// Each item once it's downloaded.
  Stream<WorkshopItem> get finished => _finished.stream;

  /// The Steam account downloads use; null until you sign in.
  Future<String?> account() => _settings.get(SettingsKeys.steamAccount);

  void _set(WorkshopDownloadState state) {
    _states[state.item.id] = state;
    _changes.add(states);
  }

  Future<void> _install(void Function(String note) note) async {
    if (steamcmd.installed) return;
    note('Downloading SteamCMD from Valve');
    await steamcmd.install(progress: (f) => note('Downloading SteamCMD from Valve (${(f * 100).round()}%)'));
  }

  /// Signs in to Steam as [account], asking [prompts] for the password and
  /// any Steam Guard code, and remembers the account. [note] hears what's
  /// happening (SteamCMD sets itself up the first time, which takes a few
  /// minutes). Throws [SteamLoginException].
  Future<void> signIn(String account, SteamLoginPrompts prompts, {String? code, void Function(String note)? note}) async {
    if (_running) throw StateError('Wait for the downloads to finish first.');
    _running = true;
    _signingInNow = true;
    try {
      await _install(note ?? (_) {});
      note?.call('Starting SteamCMD (the first time, it updates itself)');
      if (_stopSignIn) throw const SteamLoginException(null);
      final session = _signingIn = await steamcmd.open();
      try {
        if (_stopSignIn) throw const SteamLoginException(null);
        note?.call('Signing in to Steam');
        await session.login(account.trim(), prompts, code: code);
        await _checkOwnership(session, account.trim());
      } on SteamLoginException catch (e) {
        if (!e.cancelled) _log.warning("Couldn't sign in to Steam (${e.reason}). SteamCMD said:\n${session.output}");
        rethrow;
      } on SteamCmdException {
        // Stopped: killing it ends its output.
        if (_stopSignIn) throw const SteamLoginException(null);
        _log.warning("SteamCMD didn't answer while signing in. It said:\n${session.output}");
        rethrow;
      } finally {
        _signingIn = null;
        await session.quit();
      }
      await _settings.set(SettingsKeys.steamAccount, account.trim());
    } finally {
      _running = false;
      _signingInNow = false;
      _stopSignIn = false;
    }
  }

  SteamCmdSession? _signingIn;
  bool _signingInNow = false;
  bool _stopSignIn = false;

  /// Stops a [signIn] under way (say, one waiting for approval on the
  /// phone); it throws a cancelled [SteamLoginException].
  void stopSignIn() {
    if (!_signingInNow) return;
    _stopSignIn = true;
    _signingIn?.kill();
  }

  /// Forgets the account and SteamCMD's saved sign-in. Downloads stay.
  Future<void> signOut() async {
    cancelAll();
    stopEngineInstall();
    await steamcmd.forgetLogin();
    await _settings.set(SettingsKeys.steamAccount, null);
    await _settings.set(SettingsKeys.engineOwnership, null);
  }

  /// Asks Steam whether [account] owns Wallpaper Engine and remembers the
  /// answer. Not knowing isn't a failure: it's asked again later.
  Future<bool?> _checkOwnership(SteamCmdSession session, String account) async {
    try {
      final state = await session.licenseState(SteamCmd.appId, pause: pollInterval);
      _log.info('Wallpaper Engine licence: $state');
      if (state.isEmpty || state.toLowerCase() == 'unknown') return null;
      final owns = !state.toLowerCase().startsWith('no');
      await _settings.set(SettingsKeys.engineOwnership, '$account:${owns ? 'yes' : 'no'}');
      return owns;
    } on Object catch (e) {
      _log.info("Couldn't tell whether the account owns Wallpaper Engine: $e");
      return null;
    }
  }

  /// Whether the signed-in account owns Wallpaper Engine: as remembered,
  /// or, with [check], asked of Steam (starting SteamCMD, if nothing else
  /// is using it). Null when not signed in or not known.
  Future<bool?> ownsWallpaperEngine({bool check = true}) async {
    final account = await this.account();
    if (account == null) return null;
    final known = await _settings.get(SettingsKeys.engineOwnership);
    if (known != null && known.startsWith('$account:')) return known.endsWith(':yes');
    if (!check || _running || !steamcmd.installed) return null;
    _running = true;
    SteamCmdSession? session;
    try {
      session = await steamcmd.open();
      await session.login(account, const _NoPrompts());
      return await _checkOwnership(session, account);
    } on Object catch (e) {
      // A saved sign-in that has run out, say: not worth asking for now.
      _log.info("Couldn't check whether the account owns Wallpaper Engine: $e");
      return null;
    } finally {
      await session?.quit();
      _running = false;
      if (_queue.isNotEmpty) unawaited(_work());
    }
  }

  /// Installing Wallpaper Engine itself, this run.
  EngineInstallState get engineInstall => _engine;

  Stream<EngineInstallState> get engineInstallChanges => _engineChanges.stream;

  void _setEngine(EngineInstallState state) {
    _engine = state;
    _engineChanges.add(state);
  }

  /// Installs Wallpaper Engine (Windows edition: it's the only one) into
  /// [SteamCmd.engineDir], for the effects, shaders and textures scenes
  /// share. Waits for downloads under way first. [prompts] answers SteamCMD
  /// if the saved sign-in has run out. Follow [engineInstallChanges].
  Future<void> installWallpaperEngine(SteamLoginPrompts prompts) async {
    if (_engine.active) return;
    _engineStopped = false;
    final account = await this.account();
    if (account == null) return _setEngine(const EngineInstallState(EngineInstallStage.failed, error: 'Sign in to Steam first.'));
    _setEngine(const EngineInstallState(EngineInstallStage.preparing, note: 'Waiting for downloads to finish'));
    while (_running) {
      await Future<void>.delayed(pollInterval);
      if (_engineStopped) return _setEngine(EngineInstallState.idle);
    }
    _running = true;
    SteamCmdSession? session;
    try {
      await _install((note) => _setEngine(EngineInstallState(EngineInstallStage.preparing, note: note)));
      _setEngine(const EngineInstallState(EngineInstallStage.preparing, note: 'Starting SteamCMD'));
      session = _engineSession = await steamcmd.open();
      if (_engineStopped) throw const SteamLoginException(null);
      // Both before signing in, as SteamCMD wants.
      session.send('@sSteamCmdForcePlatformType windows');
      await session.ready();
      session.send('force_install_dir "${steamcmd.engineDir}"');
      await session.ready();
      _setEngine(const EngineInstallState(EngineInstallStage.preparing, note: 'Signing in to Steam'));
      await session.login(account, prompts);
      _setEngine(const EngineInstallState(EngineInstallStage.preparing, note: 'Asking Steam for Wallpaper Engine'));
      await session.installApp(
        SteamCmd.appId,
        progress: (stage, done, total) {
          // Its last report, as it finishes, is "unknown 0 / 0".
          if (stage == 'unknown' && total == 0) return;
          _setEngine(EngineInstallState(EngineInstallStage.installing, note: stage, done: done, total: total));
        },
      );
      await File(steamcmd.engineMarker).writeAsString('${DateTime.now().toUtc().toIso8601String()}\n');
      _log.info('Installed Wallpaper Engine in ${steamcmd.engineDir}');
      _setEngine(const EngineInstallState(EngineInstallStage.done));
    } on Object catch (e) {
      if (_engineStopped) {
        _setEngine(EngineInstallState.idle);
      } else {
        _log.warning("Couldn't install Wallpaper Engine: $e${session == null ? '' : '\nSteamCMD said:\n${session.output}'}");
        _setEngine(EngineInstallState(EngineInstallStage.failed, error: switch (e) {
          SteamAppInstallException(:final message) || SteamLoginException(:final message) => message,
          SteamCmdException(:final message) => message,
          _ => '$e',
        }));
      }
    } finally {
      _engineSession = null;
      if (_engineStopped) {
        session?.kill();
      } else {
        await session?.quit();
      }
      _running = false;
      if (_queue.isNotEmpty) unawaited(_work());
    }
  }

  /// Stops installing Wallpaper Engine; started again, it carries on.
  void stopEngineInstall() {
    if (!_engine.active) return;
    _engineStopped = true;
    _engineSession?.kill();
  }

  /// Deletes the Wallpaper Engine the app installed.
  Future<void> removeWallpaperEngine() async {
    if (_engine.active) throw StateError('Stop installing it first.');
    final marker = File(steamcmd.engineMarker);
    if (await marker.exists()) await marker.delete();
    final dir = Directory(steamcmd.engineDir);
    if (await dir.exists()) await dir.delete(recursive: true);
    _setEngine(EngineInstallState.idle);
  }

  /// Adds [item] to the queue and starts on it if nothing else is
  /// downloading. [prompts] answers SteamCMD if the saved sign-in has run
  /// out. Needs an [account].
  void download(WorkshopItem item, SteamLoginPrompts prompts) {
    if (_states[item.id]?.active ?? false) return;
    _prompts = prompts;
    _queue.add(item.id);
    _set(WorkshopDownloadState(item, WorkshopDownloadStage.queued));
    if (!_running) unawaited(_work());
  }

  /// Stops [id]'s download, or takes it out of the queue. A stopped
  /// download picks up where it was if it's started again.
  void cancel(String id) {
    final state = _states[id];
    if (state == null || !state.active) return;
    _queue.remove(id);
    _states.remove(id);
    _changes.add(states);
    if (_current == id) _session?.kill();
  }

  void cancelAll() {
    for (final id in [..._states.keys]) {
      cancel(id);
    }
  }

  /// Stops everything, SteamCMD included, as the app quits.
  void close() {
    stopSignIn();
    stopEngineInstall();
    cancelAll();
  }

  /// Forgets finished and failed downloads.
  void clearFinished() {
    _states.removeWhere((_, s) => !s.active);
    _changes.add(states);
  }

  /// The items downloaded so far (by any run), by Workshop id, with when
  /// each was last updated on the Workshop as downloaded.
  Future<Map<String, DateTime>> downloaded() async {
    final recorded = await steamcmd.downloaded();
    return {
      for (final MapEntry(:key, :value) in recorded.entries)
        if (Directory(p.join(steamcmd.contentDir, key)).existsSync()) key: value,
    };
  }

  /// Deletes a downloaded item.
  Future<void> remove(String id) async {
    if (!RegExp(r'^\d+$').hasMatch(id)) throw ArgumentError.value(id, 'id');
    final dir = Directory(p.join(steamcmd.contentDir, id));
    if (await dir.exists()) await dir.delete(recursive: true);
    if (_states[id]?.active == false) {
      _states.remove(id);
      _changes.add(states);
    }
  }

  Future<void> _work() async {
    _running = true;
    try {
      while (_queue.isNotEmpty) {
        await _runSession();
      }
    } finally {
      _running = false;
      _current = null;
    }
  }

  void _failQueued(String error) {
    for (final id in [..._queue]) {
      _set(WorkshopDownloadState(_states[id]!.item, WorkshopDownloadStage.failed, error: error));
    }
    _queue.clear();
  }

  void _noteQueued(String note) {
    for (final id in _queue) {
      _set(WorkshopDownloadState(_states[id]!.item, WorkshopDownloadStage.preparing, note: note));
    }
  }

  /// One SteamCMD session: sign in, then download what's queued.
  Future<void> _runSession() async {
    final account = await this.account();
    if (account == null) return _failQueued('Sign in to Steam first.');
    SteamCmdSession session;
    try {
      await _install(_noteQueued);
      _noteQueued('Starting SteamCMD');
      session = _session = await steamcmd.open();
    } on Object catch (e) {
      _log.warning('SteamCMD did not start: $e');
      return _failQueued("SteamCMD didn't start: $e");
    }
    try {
      _noteQueued('Signing in to Steam');
      try {
        await session.login(account, _prompts ?? const _NoPrompts());
      } on SteamLoginException catch (e) {
        return _failQueued(e.message);
      } on SteamCmdException catch (e) {
        // Killed by cancel(), or SteamCMD gave up.
        if (_queue.isEmpty) return;
        return _failQueued(e.message);
      }
      for (final id in _queue) {
        _set(WorkshopDownloadState(_states[id]!.item, WorkshopDownloadStage.queued));
      }
      while (_queue.isNotEmpty) {
        final id = _current = _queue.first;
        final item = _states[id]!.item;
        try {
          await _download(session, item);
          _queue.remove(id);
          _set(WorkshopDownloadState(item, WorkshopDownloadStage.done, progress: 1));
          _finished.add(item);
        } on WorkshopDownloadException catch (e) {
          _queue.remove(id);
          _set(WorkshopDownloadState(item, WorkshopDownloadStage.failed, error: e.message));
        } on SteamCmdException {
          // Cancelled (the session was killed), or SteamCMD stopped: carry on
          // with a new session if anything's left.
          _queue.remove(id);
          if (_states[id] case final s? when s.active) {
            _set(WorkshopDownloadState(item, WorkshopDownloadStage.failed, error: 'SteamCMD stopped unexpectedly.'));
          }
          return;
        }
      }
    } finally {
      _session = null;
      _current = null;
      if (_queue.isEmpty) {
        await session.quit();
      } else {
        session.kill();
      }
    }
  }

  Future<void> _download(SteamCmdSession session, WorkshopItem item) async {
    final watch = Timer.periodic(pollInterval, (_) async {
      if (item.size <= 0 || _states[item.id]?.stage != WorkshopDownloadStage.downloading) return;
      final got = await _size(steamcmd.downloadingDir(item.id));
      if (_current != item.id || _states[item.id]?.stage != WorkshopDownloadStage.downloading) return;
      _set(WorkshopDownloadState(item, WorkshopDownloadStage.downloading, progress: (got / item.size).clamp(0.0, 0.99)));
    });
    try {
      for (var attempt = 1; ; attempt++) {
        _set(WorkshopDownloadState(item, WorkshopDownloadStage.downloading, progress: item.size > 0 ? 0 : null));
        try {
          final folder = await session.download(item.id);
          _log.info('Downloaded ${item.title} (${item.id}) to $folder');
          return;
        } on WorkshopDownloadException catch (e) {
          if (e.reason != 'Timeout' || attempt >= attempts) rethrow;
          _log.info('${item.title}: Steam stopped sending it; trying again ($attempt of $attempts)');
        }
      }
    } finally {
      watch.cancel();
    }
  }

  /// The bytes in [path] and below; 0 if it isn't there.
  static Future<int> _size(String path) async {
    final dir = Directory(path);
    if (!await dir.exists()) return 0;
    var total = 0;
    try {
      await for (final entry in dir.list(recursive: true, followLinks: false)) {
        if (entry is File) total += await entry.length();
      }
    } on FileSystemException {
      // Moved into place while being counted.
    }
    return total;
  }
}

/// For a download started without a way to ask: cancels any question.
class _NoPrompts implements SteamLoginPrompts {
  const _NoPrompts();

  @override
  Future<String?> password() async => null;

  @override
  Future<String?> guardCode({required bool email}) async => null;

  @override
  void confirmOnPhone() {}
}
