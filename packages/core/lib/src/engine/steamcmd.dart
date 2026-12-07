import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:dio/dio.dart';
import 'package:logging/logging.dart';
import 'package:path/path.dart' as p;

import '../util/app_paths.dart';

final _log = Logger('SteamCmd');

/// Why signing in to Steam failed, or that it was cancelled ([reason] null).
class SteamLoginException implements Exception {
  const SteamLoginException(this.reason);

  /// Steam's own words ("Invalid Password", "Rate Limit Exceeded"); null if
  /// you cancelled.
  final String? reason;

  bool get cancelled => reason == null;

  String get message => switch (reason) {
    null => 'Signing in was cancelled.',
    'Invalid Password' => 'Steam says the account name or password is wrong.',
    'Rate Limit Exceeded' => 'Steam has had too many sign-in attempts from here. Wait a while, then try again.',
    'Two-factor code mismatch' || 'Invalid Login Auth Code' => 'Steam says that code is wrong.',
    'Expired Login Auth Code' => 'That code has expired. Ask Steam for a new one.',
    'Account Logon Denied' => 'Steam refused the sign-in. Check your email for a message from Steam.',
    'Not confirmed' =>
      "The sign-in wasn't approved in the Steam Mobile app in time (Steam waits about a minute). Try again, or "
          "type the code from the app's Steam Guard screen into the code box so there's nothing to approve.",
    'Quote in password' =>
      "A password with a double quote (\") can't be sent together with a code. Leave the code empty and approve the "
          'sign-in in the Steam Mobile app instead.',
    'Invalid code' => 'That code has letters or numbers only. Check it and try again.',
    final r => 'Steam refused the sign-in ($r).',
  };

  @override
  String toString() => message;
}

/// Why a download failed.
class WorkshopDownloadException implements Exception {
  const WorkshopDownloadException(this.reason);

  /// Steam's own word ("Failure", "Timeout", "Access Denied").
  final String reason;

  String get message => switch (reason) {
    'Failure' || 'Access Denied' || 'No Subscription' =>
      "Steam wouldn't send it. The account you're signed in with needs to own Wallpaper Engine.",
    'Timeout' => 'Steam stopped sending it. Try again: it carries on where it stopped.',
    'File Not Found' => "It's no longer on the Workshop.",
    final r => 'Steam failed to send it ($r).',
  };

  @override
  String toString() => message;
}

/// Why installing an app (Wallpaper Engine) failed.
class SteamAppInstallException implements Exception {
  const SteamAppInstallException(this.reason);

  /// Steam's own words ("No subscription", "Disk write failure").
  final String reason;

  String get message => switch (reason) {
    'No subscription' || 'No Subscription' => "This Steam account doesn't own Wallpaper Engine.",
    'Disk write failure' || 'Not enough disk space' => "There isn't enough room on the disk for it.",
    'Timed out' => 'Steam stopped sending it. Try again: it carries on where it stopped.',
    final r => 'Steam failed to install it ($r).',
  };

  @override
  String toString() => message;
}

/// What SteamCMD asks for while signing in. Each returns null to cancel.
abstract interface class SteamLoginPrompts {
  /// Your Steam password (when there's no saved sign-in, or it's expired).
  Future<String?> password();

  /// A Steam Guard code: from the email Steam sent ([email]), or from the
  /// Steam Mobile app's authenticator.
  Future<String?> guardCode({required bool email});

  /// Steam is waiting for you to approve the sign-in in the Steam Mobile
  /// app; signing in carries on once you have.
  void confirmOnPhone();
}

typedef ProcessStarter =
    Future<Process> Function(String executable, List<String> arguments, {Map<String, String>? environment, String? workingDirectory});

Future<Process> _startProcess(
  String executable,
  List<String> arguments, {
  Map<String, String>? environment,
  String? workingDirectory,
}) async => _ProcessTree(
  await Process.start(executable, arguments, environment: environment, workingDirectory: workingDirectory),
);

/// A process whose [kill] stops what it started too. `steamcmd.sh` runs
/// SteamCMD as its child (restarting it after updates), so stopping only
/// the script would leave SteamCMD running, signed in or downloading.
class _ProcessTree implements Process {
  _ProcessTree(this._process);

  final Process _process;

  @override
  Stream<List<int>> get stdout => _process.stdout;
  @override
  Stream<List<int>> get stderr => _process.stderr;
  @override
  IOSink get stdin => _process.stdin;
  @override
  Future<int> get exitCode => _process.exitCode;
  @override
  int get pid => _process.pid;

  @override
  bool kill([ProcessSignal signal = ProcessSignal.sigterm]) {
    final descendants = _descendants(pid);
    // The script first, so it can't start SteamCMD again.
    final killed = _process.kill(signal);
    for (final child in descendants) {
      Process.killPid(child, signal);
    }
    return killed;
  }

  /// [root]'s children, grandchildren and so on, from /proc (Linux).
  static List<int> _descendants(int root) {
    final children = <int, List<int>>{};
    try {
      for (final entry in Directory('/proc').listSync()) {
        final pid = int.tryParse(p.basename(entry.path));
        if (pid == null) continue;
        try {
          final stat = File('${entry.path}/stat').readAsStringSync();
          // "pid (name) state ppid ...": the name can hold spaces and brackets.
          final ppid = int.parse(stat.substring(stat.lastIndexOf(')') + 2).split(' ')[1]);
          (children[ppid] ??= []).add(pid);
        } on Object {
          // Gone already, or not readable.
        }
      }
    } on FileSystemException {
      return const [];
    }
    final found = <int>[];
    final queue = [root];
    while (queue.isNotEmpty) {
      for (final child in children[queue.removeLast()] ?? const <int>[]) {
        if (child == root || found.contains(child)) continue;
        found.add(child);
        queue.add(child);
      }
    }
    return found;
  }
}

/// Valve's SteamCMD, downloaded from Valve and kept in the app's own folder,
/// for Workshop downloads without the Steam client. Linux only for now.
///
/// It runs with its own home folder ([home]), so it never touches the Steam
/// client's files (left to itself it logs into `~/.local/share/Steam`), and
/// its saved sign-in and downloads are the app's alone. Downloads land in
/// [contentDir], which [EngineLibrary] reads.
class SteamCmd {
  SteamCmd({String? root, this._dio, ProcessStarter? start, Map<String, String>? environment})
    : root = root ?? defaultRoot(environment),
      _start = start ?? _startProcess;

  final String root;
  final Dio? _dio;
  final ProcessStarter _start;

  static const appId = '431960';
  static const downloadUrl = 'https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz';

  static bool get supported => Platform.isLinux;

  /// `<app data>/steamcmd`.
  static String defaultRoot([Map<String, String>? environment]) =>
      p.join(AppPaths.dataDirectory(environment), 'steamcmd');

  /// Where downloaded items are, each in a folder named by its Workshop id.
  static String contentDirIn(String root) =>
      p.join(root, 'home', 'Steam', 'steamapps', 'workshop', 'content', appId);

  String get home => p.join(root, 'home');
  String get program => p.join(root, 'steamcmd.sh');
  String get contentDir => contentDirIn(root);

  /// Where an item is while it downloads.
  String downloadingDir(String id) => p.join(home, 'Steam', 'steamapps', 'workshop', 'downloads', appId, id);

  /// SteamCMD's record of what it has downloaded.
  String get manifest => p.join(home, 'Steam', 'steamapps', 'workshop', 'appworkshop_$appId.acf');

  /// Its saved sign-in.
  String get configDir => p.join(home, 'Steam', 'config');

  /// Where the app installs Wallpaper Engine itself, for its shared
  /// assets: inside SteamCMD's own Steam library, so items downloaded
  /// there find it as Steam's would.
  static String engineDirIn(String root) => p.join(root, 'home', 'Steam', 'steamapps', 'common', 'wallpaper_engine');

  String get engineDir => engineDirIn(root);

  /// Written once Wallpaper Engine has installed completely.
  static String engineMarkerIn(String root) => p.join(root, 'wallpaper_engine.installed');

  String get engineMarker => engineMarkerIn(root);

  bool get engineInstalled => File(engineMarker).existsSync() && Directory(p.join(engineDir, 'assets')).existsSync();

  bool get installed => File(program).existsSync() && File(p.join(root, 'linux32', 'steamcmd')).existsSync();

  /// Downloads SteamCMD (a few MB; it updates itself to about 200 MB on its
  /// first run) and unpacks it into [root]. [progress] gets 0–1.
  Future<void> install({void Function(double fraction)? progress}) async {
    final dio = _dio ?? Dio();
    await Directory(root).create(recursive: true);
    final archive = p.join(root, 'steamcmd_linux.tar.gz');
    _log.info('Downloading SteamCMD from Valve');
    await dio.download(
      downloadUrl,
      archive,
      onReceiveProgress: (got, total) {
        if (total > 0) progress?.call(got / total);
      },
    );
    final result = await Process.run('tar', ['-xzf', archive, '-C', root]);
    await File(archive).delete();
    if (result.exitCode != 0) throw Exception("Couldn't unpack SteamCMD: ${'${result.stderr}'.trim()}");
    if (!installed) throw Exception("SteamCMD's download didn't hold what was expected.");
  }

  /// Starts SteamCMD and waits for its console, which can take a few minutes
  /// the first time while it updates itself.
  Future<SteamCmdSession> open() async {
    await Directory(home).create(recursive: true);
    final env = Map.of(Platform.environment)..['HOME'] = home;
    final process = await _start(program, const [], environment: env, workingDirectory: root);
    final session = SteamCmdSession(process);
    try {
      await session.ready(timeout: const Duration(minutes: 10));
    } on Object {
      session.kill();
      rethrow;
    }
    return session;
  }

  /// Forgets the saved sign-in. Downloads stay.
  Future<void> forgetLogin() async {
    final dir = Directory(configDir);
    if (await dir.exists()) await dir.delete(recursive: true);
  }

  /// The items SteamCMD has downloaded, by Workshop id, with when each was
  /// last updated on the Workshop when it was downloaded.
  Future<Map<String, DateTime>> downloaded() async {
    final file = File(manifest);
    if (!await file.exists()) return const {};
    return parseInstalled(await file.readAsString());
  }

  /// `WorkshopItemsInstalled` from an `appworkshop_<app>.acf`: each id's
  /// `timeupdated`.
  static Map<String, DateTime> parseInstalled(String acf) {
    final start = acf.indexOf('"WorkshopItemsInstalled"');
    if (start < 0) return const {};
    final out = <String, DateTime>{};
    final block = _block(acf, acf.indexOf('{', start));
    for (final m in RegExp(r'"(\d+)"\s*\{([^{}]*)\}').allMatches(block)) {
      final time = RegExp(r'"timeupdated"\s+"(\d+)"').firstMatch(m.group(2)!);
      out[m.group(1)!] = DateTime.fromMillisecondsSinceEpoch(int.parse(time?.group(1) ?? '0') * 1000, isUtc: true);
    }
    return out;
  }

  /// The text of the `{...}` block that starts at [open].
  static String _block(String text, int open) {
    if (open < 0) return '';
    var depth = 0;
    for (var i = open; i < text.length; i++) {
      if (text[i] == '{') depth++;
      if (text[i] == '}' && --depth == 0) return text.substring(open + 1, i);
    }
    return text.substring(open + 1);
  }
}

/// A running SteamCMD console, driven a command at a time over its input.
///
/// Its output is read as it comes (prompts like `password:` end without a
/// newline), with colour codes taken out, and matched against what each
/// step expects next.
class SteamCmdSession {
  SteamCmdSession(this._process) {
    _process.stdout.transform(const Utf8Decoder(allowMalformed: true)).listen(_add, onDone: _finished);
    _process.stderr.transform(const Utf8Decoder(allowMalformed: true)).listen((s) => _log.fine('stderr: $s'));
  }

  final Process _process;
  final _buffer = StringBuffer();

  /// The output not yet matched.
  String _pending = '';
  bool _ended = false;
  Completer<void>? _changed;

  static final _colour = RegExp(r'\x1B\[[0-9;]*[A-Za-z]');
  static final _console = RegExp(r'Steam>\s*$');

  void _add(String text) {
    final clean = text.replaceAll(_colour, '');
    _buffer.write(clean);
    _pending += clean;
    for (final line in clean.split('\n')) {
      if (line.trim().isNotEmpty) _log.fine(line.trimRight());
    }
    _changed?.complete();
    _changed = null;
  }

  void _finished() {
    _ended = true;
    _changed?.complete();
    _changed = null;
  }

  /// Everything it has written, for diagnostics, with anything sent as a
  /// secret masked (in case it ever echoes input).
  String get output => _secrets.fold(_buffer.toString(), (text, secret) => text.replaceAll(secret, '***'));

  final _secrets = <String>{};

  /// Waits for the first of [patterns] in the output not yet matched, and
  /// returns its index and match; everything up to the match's end counts
  /// as matched.
  Future<(int, Match)> expect(List<RegExp> patterns, {Duration timeout = const Duration(minutes: 2)}) async {
    final deadline = DateTime.now().add(timeout);
    while (true) {
      (int, Match)? first;
      for (final (i, pattern) in patterns.indexed) {
        final m = pattern.firstMatch(_pending);
        if (m != null && (first == null || m.start < first.$2.start)) first = (i, m);
      }
      if (first != null) {
        _pending = _pending.substring(first.$2.end);
        return first;
      }
      if (_ended) throw const SteamCmdException('SteamCMD stopped unexpectedly.');
      final left = deadline.difference(DateTime.now());
      if (left <= Duration.zero) throw const SteamCmdException("SteamCMD didn't answer in time.");
      final changed = _changed ??= Completer<void>();
      await changed.future.timeout(left, onTimeout: () {});
    }
  }

  /// Waits for the console's `Steam>` prompt.
  Future<void> ready({Duration timeout = const Duration(minutes: 2)}) => expect([_console], timeout: timeout);

  /// Writes a line to its input. [secret] keeps it out of the log.
  void send(String line, {bool secret = false}) {
    if (secret) {
      _secrets.add(line);
      // The parts too: a quoted password inside a login line.
      for (final m in RegExp(r'"([^"]+)"').allMatches(line)) {
        _secrets.add(m.group(1)!);
      }
    } else {
      _log.fine('> $line');
    }
    _process.stdin.writeln(line);
  }

  static final _cached = RegExp(r'Logging in using cached credentials');
  static final _password = RegExp(r'password:\s*$', caseSensitive: false, multiLine: false);
  static final _emailCode = RegExp(r'Steam Guard code:\s*$');
  static final _twoFactor = RegExp(r'Two-factor code:\s*$');
  static final _phone = RegExp(r'confirm the login in the Steam Mobile app', caseSensitive: false);
  static final _failed = RegExp(r'(?:FAILED|ERROR)!?\s*(?:login\s*)?(?:with result code\s*)?\(([^)\n]+)\)');
  static final _notConfirmed = RegExp(r'Timed out waiting for confirmation');
  static final _logonState = RegExp(r'Logon state:\s*([^\n]*?)\s*\n');
  static final _userInfo = RegExp(r'Waiting for user info\.\.\.\s*OK');

  /// Signs in as [account], asking [prompts] for what Steam wants. With a
  /// saved sign-in Steam wants nothing. A Steam Guard [code] given up
  /// front (from the Steam Mobile app) goes with the password, so there's
  /// no approving on the phone. Throws [SteamLoginException].
  Future<void> login(String account, SteamLoginPrompts prompts, {String? code}) async {
    if (!RegExp(r'^[A-Za-z0-9_]+$').hasMatch(account)) throw const SteamLoginException('Invalid account name');
    code = code?.trim();
    if (code != null && code.isNotEmpty) {
      if (!RegExp(r'^[A-Za-z0-9]+$').hasMatch(code)) throw const SteamLoginException('Invalid code');
      final password = await prompts.password();
      if (password == null) throw const SteamLoginException(null);
      // SteamCMD takes quoted arguments, but has no way to escape a quote.
      if (password.contains('"')) throw const SteamLoginException('Quote in password');
      send('login $account "$password" $code', secret: true);
    } else {
      send('login $account');
    }
    var onPhone = false;
    while (true) {
      final (which, match) = await expect([
        _cached,
        _password,
        _emailCode,
        _twoFactor,
        _phone,
        _failed,
        _userInfo,
        _notConfirmed,
        _console,
      ], timeout: const Duration(minutes: 5));
      switch (which) {
        case 0:
          continue;
        case 1:
          final password = await prompts.password();
          if (password == null) throw const SteamLoginException(null);
          send(password, secret: true);
        case 2 || 3:
          final code = await prompts.guardCode(email: which == 2);
          if (code == null) throw const SteamLoginException(null);
          send(code.trim(), secret: true);
        case 4:
          onPhone = true;
          prompts.confirmOnPhone();
        case 5:
          await ready().catchError((_) {});
          final reason = match.group(1)!.trim();
          throw SteamLoginException(onPhone && reason == 'Timed out' ? 'Not confirmed' : reason);
        case 6:
          await ready();
          return;
        case 7:
          await ready(timeout: const Duration(seconds: 30)).catchError((_) {});
          throw const SteamLoginException('Not confirmed');
        default:
          // Back at the prompt with no error and none of the usual lines
          // (as after approving on the phone): ask whether it's signed in.
          _log.info('SteamCMD finished signing in without the usual lines; it said:\n$output');
          send('info');
          final (_, state) = await expect([_logonState]);
          await ready();
          if (state.group(1) == 'Logged On') return;
          throw SteamLoginException(state.group(1)!.isEmpty ? 'Not signed in' : state.group(1));
      }
    }
  }

  /// What Steam says of the account's licence for [appId]: "no License"
  /// when it doesn't own it.
  Future<String> licenseState(String appId, {Duration pause = const Duration(seconds: 1)}) async {
    // Seen live: just the prompt comes back at first. The answer is written
    // once Steam has sent the app's details, and then sits in SteamCMD's
    // output buffer until another command runs. So: wait, run a harmless
    // command (`info`), and look again.
    send('app_status $appId');
    await ready();
    final state = RegExp(r'license state:\s*([^\n]*?)\s*\n');
    for (var tries = 0; tries < 20; tries++) {
      await Future<void>.delayed(pause);
      send('info');
      final (which, match) = await expect([state, _console]);
      if (which == 0) {
        await ready();
        return match.group(1)!;
      }
    }
    throw const SteamCmdException("Steam didn't say whether the account owns it.");
  }

  static final _updateState = RegExp(r'Update state \(0x[0-9A-Fa-f]+\) ([^,\n]+), progress: ([\d.]+) \((\d+) / (\d+)\)');

  /// Installs or updates app [appId] (to the folder given with
  /// `force_install_dir` before signing in). [progress] hears what it's
  /// doing ("downloading", "verifying install"), with bytes done and in
  /// all. Throws [SteamAppInstallException].
  Future<void> installApp(String appId, {void Function(String stage, int done, int total)? progress}) async {
    send('app_update $appId');
    final success = RegExp("Success! App '$appId' fully installed");
    final failure = RegExp("ERROR! Failed to install app '$appId' \\(([^)]+)\\)");
    while (true) {
      // It reports progress every few seconds; a long silence means it's stuck.
      final (which, match) = await expect([_updateState, success, failure], timeout: const Duration(minutes: 30));
      switch (which) {
        case 0:
          progress?.call(match.group(1)!.trim(), int.parse(match.group(3)!), int.parse(match.group(4)!));
        case 1:
          await ready();
          return;
        default:
          await ready().catchError((_) {});
          throw SteamAppInstallException(match.group(1)!.trim());
      }
    }
  }

  /// Downloads Workshop item [id] and returns the folder it's in. Large
  /// items can take a long while, and SteamCMD says nothing until done.
  /// Throws [WorkshopDownloadException].
  Future<String> download(String id, {Duration timeout = const Duration(hours: 3)}) async {
    send('workshop_download_item ${SteamCmd.appId} $id');
    final (which, match) = await expect([
      RegExp('Success\\. Downloaded item $id to "([^"]+)"'),
      RegExp('ERROR! Download item $id failed \\(([^)]+)\\)'),
    ], timeout: timeout);
    await ready();
    if (which == 1) throw WorkshopDownloadException(match.group(1)!.trim());
    return match.group(1)!;
  }

  /// Signs out of the console and lets it finish.
  Future<void> quit() async {
    send('quit');
    try {
      await _process.exitCode.timeout(const Duration(seconds: 30));
    } on TimeoutException {
      kill();
    }
  }

  void kill() => _process.kill();
}

class SteamCmdException implements Exception {
  const SteamCmdException(this.message);

  final String message;

  @override
  String toString() => message;
}
