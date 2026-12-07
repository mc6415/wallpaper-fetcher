// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:dio/dio.dart';
import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:test/test.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import 'support/fake_http.dart';

/// SteamCMD's console, as far as the app sees it: each line written to it
/// gets the answer [respond] gives (colour codes and all), and a prompt.
class _FakeSteamCmd implements Process {
  _FakeSteamCmd(this.respond, {String banner = 'Steam Console Client (c) Valve Corporation\n'}) {
    _write('$banner-- type \'quit\' to exit --\nLoading Steam API...OK\n\n\x1B[1mSteam>\x1B[0m');
    _input.stream.transform(utf8.decoder).transform(const LineSplitter()).listen((line) {
      lines.add(line);
      if (line == 'quit') {
        _write('Unloading Steam API...OK\n');
        _finish(0);
        return;
      }
      final answer = respond(line);
      if (answer != null) _write(answer);
    });
  }

  /// What to write after [line]; null for nothing (it's waiting).
  final String? Function(String line) respond;
  final lines = <String>[];
  final _stdout = StreamController<List<int>>();
  final _input = StreamController<List<int>>();
  final _exit = Completer<int>();
  var killed = false;

  void _write(String text) {
    if (!_stdout.isClosed) _stdout.add(utf8.encode(text));
  }

  /// Writes more, as SteamCMD does when something finishes.
  void write(String text) => _write(text);

  void _finish(int code) {
    if (_exit.isCompleted) return;
    _exit.complete(code);
    _stdout.close();
  }

  @override
  Stream<List<int>> get stdout => _stdout.stream;
  @override
  Stream<List<int>> get stderr => const Stream.empty();
  @override
  late final IOSink stdin = IOSink(_input.sink);
  @override
  Future<int> get exitCode => _exit.future;
  @override
  int get pid => 1;
  @override
  bool kill([ProcessSignal signal = ProcessSignal.sigterm]) {
    killed = true;
    _finish(-15);
    return true;
  }
}

const _prompt = '\n\x1B[1mSteam>\x1B[0m';

/// Answers for a signed-in session that downloads [items] (id → result).
String? Function(String) _steam({
  Map<String, String> items = const {},
  bool cached = true,
  String root = '/steamcmd',
  String license = 'Active',
  String engine = 'ok',
}) => (line) {
  if (line.startsWith('login ')) {
    return cached
        ? "Logging in using cached credentials.\nLogging in user 'me' [U:1:1] to Steam Public...OK\n"
              'Waiting for client config...OK\nWaiting for user info...OK$_prompt'
        : 'Cached credentials not found.\n\npassword: ';
  }
  // As SteamCMD does: app_status's answer comes out with the next command's.
  if (line == 'app_status 431960') return _prompt;
  if (line == 'info') {
    return 'App Status 431960 "wallpaper_engine":\n - license state: $license\n - release state: unknown\n'
        'Account: me \nLogon state: Logged On \n$_prompt';
  }
  if (line == 'app_update 431960') {
    return switch (engine) {
      'ok' => ' Update state (0x3) reconfiguring, progress: 0.00 (0 / 0)\n'
          ' Update state (0x61) downloading, progress: 25.00 (250 / 1000)\n'
          ' Update state (0x81) verifying install, progress: 90.00 (900 / 1000)\n'
          ' Update state (0x0) unknown, progress: 0.00 (0 / 0)\n'
          "Success! App '431960' fully installed.$_prompt",
      'wait' => ' Update state (0x61) downloading, progress: 10.00 (100 / 1000)\n',
      final reason => "ERROR! Failed to install app '431960' ($reason)$_prompt",
    };
  }
  if (line.startsWith('workshop_download_item 431960 ')) {
    final id = line.split(' ').last;
    return switch (items[id]) {
      'ok' => 'Downloading item $id ...\nSuccess. Downloaded item $id to "${SteamCmd.contentDirIn(root)}/$id" (10 bytes)$_prompt',
      'wait' => 'Downloading item $id ...\n',
      final reason? => 'Downloading item $id ...\nERROR! Download item $id failed ($reason).$_prompt',
      null => 'ERROR! Download item $id failed (File Not Found).$_prompt',
    };
  }
  return _prompt;
};

class _Prompts implements SteamLoginPrompts {
  _Prompts({this.passwordAnswer = 'hunter2'});

  final String? passwordAnswer;
  final String code = 'ABCDE';
  final asked = <String>[];

  @override
  Future<String?> password() async {
    asked.add('password');
    return passwordAnswer;
  }

  @override
  Future<String?> guardCode({required bool email}) async {
    asked.add(email ? 'email code' : 'authenticator code');
    return code;
  }

  @override
  void confirmOnPhone() => asked.add('phone');
}

Map<String, Object?> _details(String id, String title, List<String> tags, {int size = 100}) => {
  'publishedfileid': id,
  'result': 1,
  'title': title,
  'preview_url': 'https://images.example/$id.jpg',
  'file_size': '$size',
  'time_updated': 1732289837,
  'subscriptions': 5,
  'favorited': 2,
  'description': '[b]Bold[/b] words [img]https://x/y.gif[/img]\r\n[url=https://example.com]link[/url]',
  'tags': [for (final t in tags) {'tag': t}],
};

String _browsePage(List<String> ids, {List<String> featured = const []}) => [
  '<html><body>',
  for (final id in featured) '<a href="https://steamcommunity.com/sharedfiles/filedetails/?id=$id" class="x">Featured</a>',
  for (final id in ids)
    '<div><a href="https://steamcommunity.com/sharedfiles/filedetails/?id=$id" class="a b" style="--cursor:pointer">'
        '<img src="https://images.example/$id.jpg" alt="Item $id"/></a></div>',
  '</body></html>',
].join('\n');

void main() {
  group('WorkshopBrowser', () {
    test('asks the browse page for the right order and tags', () {
      final trending = WorkshopBrowser.browseUri(const WorkshopQuery(), 1);
      expect(trending.host, 'steamcommunity.com');
      expect(trending.queryParametersAll['browsesort'], ['trend']);
      expect(trending.queryParametersAll['days'], ['7']);
      expect(trending.queryParametersAll['requiredtags[]'], ['Everyone']);
      expect(trending.queryParametersAll['excludedtags[]'], ['Application']);
      expect(trending.queryParametersAll['p'], ['1']);

      final search = WorkshopBrowser.browseUri(
        const WorkshopQuery(
          text: ' space ',
          sort: WorkshopSort.newest,
          type: EngineType.video,
          genre: 'Sci-Fi',
          age: WorkshopAgeRating.questionable,
        ),
        3,
      );
      expect(search.queryParametersAll['browsesort'], ['textsearch'], reason: 'text searches go by relevance');
      expect(search.queryParametersAll['searchtext'], ['space']);
      expect(search.queryParametersAll.containsKey('days'), isFalse);
      expect(search.queryParametersAll['requiredtags[]'], ['Video', 'Sci-Fi']);
      expect(search.queryParametersAll['excludedtags[]'], ['Application', 'Mature']);
      expect(search.queryParametersAll['p'], ['3']);

      final everything = WorkshopBrowser.browseUri(const WorkshopQuery(age: WorkshopAgeRating.all), 1);
      expect(everything.queryParametersAll['requiredtags[]'], isNull);
      expect(everything.queryParametersAll['excludedtags[]'], ['Application']);
    });

    test('reads result ids from a browse page, leaving out featured items', () {
      expect(WorkshopBrowser.resultIds(_browsePage(['3', '1', '2', '1'], featured: ['9'])), ['3', '1', '2']);
    });

    test('searches: ids from the page, details from the API, ratings checked again', () async {
      final ids = [for (var i = 1; i <= 30; i++) '$i'];
      final dio = fakeDio((options) async {
        if (options.method == 'GET') return ResponseBody.fromString(_browsePage(ids), 200);
        final form = options.data as Map;
        expect(form['itemcount'], 30);
        expect(form['publishedfileids[29]'], '30');
        return jsonBody({
          'response': {
            'publishedfiledetails': [
              for (final id in ids)
                switch (id) {
                  '2' => _details(id, 'Racy', ['Wallpaper', 'Scene', 'Mature']),
                  '3' => {'publishedfileid': id, 'result': 9},
                  '4' => _details(id, 'A program', ['Application', 'Everyone']),
                  _ => _details(id, 'Item $id', ['Wallpaper', 'Scene', 'Everyone']),
                },
            ],
          },
        });
      });
      final page = await WorkshopBrowser(dio: dio).search(const WorkshopQuery(), page: 2);
      expect(adapterOf(dio).requests.first.uri.queryParameters['p'], '2');
      expect(page.hasMore, isTrue);
      expect(page.items.map((i) => i.id), [for (final id in ids) if (!{'2', '3', '4'}.contains(id)) id]);
      final first = page.items.first;
      expect(first.title, 'Item 1');
      expect(first.type, EngineType.scene);
      expect(first.ageRating, 'Everyone');
      expect(first.size, 100);
      expect(first.key, 'workshop:1');
      expect(first.updated, DateTime.utc(2024, 11, 22, 15, 37, 17));
      expect(first.description, 'Bold words \nlink');
    });

    test('a page of results seen before is the end', () async {
      final dio = fakeDio((options) async {
        if (options.method == 'GET') return ResponseBody.fromString(_browsePage(['5', '6']), 200);
        final form = options.data as Map;
        return jsonBody({
          'response': {
            'publishedfiledetails': [
              for (var i = 0; i < (form['itemcount'] as int); i++)
                _details(form['publishedfileids[$i]'] as String, 'Video', ['Video', 'Everyone']),
            ],
          },
        });
      });
      final browser = WorkshopBrowser(dio: dio);
      final first = await browser.search(const WorkshopQuery(text: 'five'));
      expect(first.items.map((i) => i.id), ['5', '6']);
      expect(first.items.first.type, EngineType.video);
      expect(first.hasMore, isTrue, reason: 'a short page may not be the last');
      final second = await browser.search(const WorkshopQuery(text: 'five'), page: 2, seen: {'5'});
      expect(second.ids, ['6']);
      final last = await browser.search(const WorkshopQuery(text: 'five'), page: 3, seen: {'5', '6'});
      expect(last.hasMore, isFalse);
      expect(last.items, isEmpty);
      expect(adapterOf(dio).requests.where((r) => r.method == 'POST'), hasLength(2), reason: 'nothing to ask about');
    });

    test('age ratings: unrated items only with everything allowed', () {
      expect(WorkshopAgeRating.everyone.allows(['Scene', 'Everyone']), isTrue);
      expect(WorkshopAgeRating.everyone.allows(['Scene', 'Questionable']), isFalse);
      expect(WorkshopAgeRating.questionable.allows(['Questionable']), isTrue);
      expect(WorkshopAgeRating.questionable.allows(['Mature']), isFalse);
      expect(WorkshopAgeRating.everyone.allows(['Scene']), isFalse);
      expect(WorkshopAgeRating.all.allows(['Scene']), isTrue);
      expect(WorkshopAgeRating.parse('questionable'), WorkshopAgeRating.questionable);
      expect(WorkshopAgeRating.parse(null), WorkshopAgeRating.everyone);
    });
  });

  group('SteamCmdSession', () {
    test('signs in with a saved sign-in without asking anything', () async {
      final fake = _FakeSteamCmd(_steam());
      final session = SteamCmdSession(fake);
      await session.ready();
      final prompts = _Prompts();
      await session.login('me', prompts);
      expect(prompts.asked, isEmpty);
      expect(fake.lines, ['login me']);
    });

    test('asks for the password and a Steam Guard code, and keeps them out of the output it logs', () async {
      late _FakeSteamCmd fake;
      fake = _FakeSteamCmd((line) => switch (line) {
        'login me' => 'Cached credentials not found.\n\x1B[1mpassword: \x1B[0m',
        'hunter2' => 'Proceeding with login using username/password.\n'
            "Logging in user 'me' [U:1:0] to Steam Public...\nThis computer has not been authenticated for your "
            'account using Steam Guard.\nPlease check your email for the message from Steam, and enter the '
            'Steam Guard\n code from that message.\nSteam Guard code:',
        'ABCDE' => 'OK\nWaiting for client config...OK\nWaiting for user info...OK$_prompt',
        _ => _prompt,
      });
      final session = SteamCmdSession(fake);
      await session.ready();
      final prompts = _Prompts();
      await session.login('me', prompts);
      expect(prompts.asked, ['password', 'email code']);
      expect(fake.lines, ['login me', 'hunter2', 'ABCDE']);
      expect(session.output, isNot(contains('hunter2')));
    });

    test('an authenticator code, and a sign-in approved on the phone', () async {
      final fake = _FakeSteamCmd((line) => switch (line) {
        'login me' => 'Cached credentials not found.\npassword: ',
        'hunter2' => "Logging in user 'me' to Steam Public...\nTwo-factor code:",
        'ABCDE' => 'Please confirm the login in the Steam Mobile app on your phone.\n',
        _ => _prompt,
      });
      final session = SteamCmdSession(fake);
      await session.ready();
      final prompts = _Prompts();
      final login = session.login('me', prompts);
      await Future<void>.delayed(const Duration(milliseconds: 20));
      expect(prompts.asked, ['password', 'authenticator code', 'phone']);
      fake.write('Waiting for confirmation...OK\nWaiting for user info...OK$_prompt');
      await login;
    });

    test("says so when the sign-in isn't approved on the phone in time", () async {
      for (final ending in ['Timed out waiting for confirmation.\n', 'ERROR! (Timed out)\n']) {
        final fake = _FakeSteamCmd((line) => switch (line) {
          'login me' => 'Cached credentials not found.\npassword: ',
          'hunter2' => "Logging in user 'me' [U:1:0] to Steam Public...\nThis account is protected by a Steam Guard "
              'mobile authenticator.\nPlease confirm the login in the Steam Mobile app on your phone.\n\n'
              'Waiting for confirmation...$ending$_prompt',
          _ => _prompt,
        });
        final session = SteamCmdSession(fake);
        await session.ready();
        await expectLater(
          session.login('me', _Prompts()),
          throwsA(isA<SteamLoginException>().having((e) => e.message, 'message', contains('Steam Mobile app in time'))),
        );
      }
    });

    test('approved on the phone: signed in once back at the prompt, whatever it printed', () async {
      for (final (state, signedIn) in [('Logged On', true), ('Logged Off', false)]) {
        final fake = _FakeSteamCmd((line) => switch (line) {
          'login me' => 'Cached credentials not found.\npassword: ',
          'hunter2' => 'Please confirm the login in the Steam Mobile app on your phone.\n\nWaiting for confirmation...',
          'info' => 'Account: me \nSteamID: [U:1:2] \nLogon state: $state \nLanguage: english \n$_prompt',
          _ => _prompt,
        });
        final session = SteamCmdSession(fake);
        await session.ready();
        final login = session.login('me', _Prompts());
        await Future<void>.delayed(const Duration(milliseconds: 20));
        fake.write('OK\nSomething new...OK\n$_prompt');
        if (signedIn) {
          await login;
        } else {
          await expectLater(login, throwsA(isA<SteamLoginException>().having((e) => e.reason, 'reason', 'Logged Off')));
        }
        expect(fake.lines.last, 'info');
      }
    });

    test('sends a code given up front with the password, so there is nothing to approve', () async {
      final fake = _FakeSteamCmd((line) => switch (line) {
        'login me "hunter 2" F7K2Q' => "Logging in user 'me' to Steam Public...OK\nWaiting for user info...OK$_prompt",
        _ => 'echo: $line\n$_prompt',
      });
      final session = SteamCmdSession(fake);
      await session.ready();
      final prompts = _Prompts(passwordAnswer: 'hunter 2');
      await session.login('me', prompts, code: ' F7K2Q ');
      expect(prompts.asked, ['password']);
      expect(fake.lines, ['login me "hunter 2" F7K2Q']);
      fake.write('echo: hunter 2\n');
      expect(session.output, isNot(contains('hunter 2')), reason: 'masked even if echoed');

      final quoted = SteamCmdSession(_FakeSteamCmd((_) => _prompt));
      await quoted.ready();
      await expectLater(
        quoted.login('me', _Prompts(passwordAnswer: 'a"b'), code: 'F7K2Q'),
        throwsA(isA<SteamLoginException>().having((e) => e.reason, 'reason', 'Quote in password')),
      );
      await expectLater(quoted.login('me', _Prompts(), code: 'F7 2Q'), throwsA(isA<SteamLoginException>()));
    });

    test("says why Steam refused, and stops when you cancel", () async {
      final refused = _FakeSteamCmd((line) => switch (line) {
        'login me' => 'Cached credentials not found.\npassword: ',
        _ => "Logging in user 'me' [U:1:0] to Steam Public...ERROR (Invalid Password)$_prompt",
      });
      final session = SteamCmdSession(refused);
      await session.ready();
      await expectLater(
        session.login('me', _Prompts()),
        throwsA(isA<SteamLoginException>().having((e) => e.reason, 'reason', 'Invalid Password')),
      );

      final asking = SteamCmdSession(_FakeSteamCmd(_steam(cached: false)));
      await asking.ready();
      await expectLater(
        asking.login('me', _Prompts(passwordAnswer: null)),
        throwsA(isA<SteamLoginException>().having((e) => e.cancelled, 'cancelled', isTrue)),
      );
      await expectLater(asking.login('me; quit', _Prompts()), throwsA(isA<SteamLoginException>()));
    });

    test('downloads an item, and says why one failed', () async {
      final session = SteamCmdSession(_FakeSteamCmd(_steam(items: {'1': 'ok', '2': 'Failure'})));
      await session.ready();
      await session.login('me', _Prompts());
      expect(await session.download('1'), '${SteamCmd.contentDirIn('/steamcmd')}/1');
      await expectLater(
        session.download('2'),
        throwsA(isA<WorkshopDownloadException>().having((e) => e.message, 'message', contains('own Wallpaper Engine'))),
      );
    });

    test('notices SteamCMD stopping', () async {
      final fake = _FakeSteamCmd(_steam(items: {'1': 'wait'}));
      final session = SteamCmdSession(fake);
      await session.ready();
      final download = session.download('1');
      fake.kill();
      await expectLater(download, throwsA(isA<SteamCmdException>()));
    });
  });

  group('SteamCmd', () {
    test("reads what it has downloaded from its manifest", () {
      const acf = '''
"AppWorkshop"
{
	"appid"		"431960"
	"SizeOnDisk"		"33539685"
	"WorkshopItemsInstalled"
	{
		"3195058405"
		{
			"size"		"33539685"
			"timeupdated"		"1732289837"
			"manifest"		"9053804819326671314"
		}
		"111"
		{
			"size"		"5"
			"timeupdated"		"10"
		}
	}
	"WorkshopItemDetails"
	{
		"3195058405"
		{
			"manifest"		"9053804819326671314"
			"timeupdated"		"1732289837"
		}
	}
}
''';
      expect(SteamCmd.parseInstalled(acf), {
        '3195058405': DateTime.utc(2024, 11, 22, 15, 37, 17),
        '111': DateTime.fromMillisecondsSinceEpoch(10000, isUtc: true),
      });
      expect(SteamCmd.parseInstalled('"AppWorkshop" { }'), isEmpty);
    });

    test('lives in the app data folder, with its own home', () {
      final steamcmd = SteamCmd(environment: {'HOME': '/home/u'});
      expect(steamcmd.root, '/home/u/.local/share/dev.mcoombes.wallpaperfetcher/steamcmd');
      expect(steamcmd.home, '${steamcmd.root}/home');
      expect(steamcmd.contentDir, '${steamcmd.root}/home/Steam/steamapps/workshop/content/431960');
      expect(EngineLibrary(environment: {'HOME': '/home/u'}).downloadDirs, [steamcmd.contentDir]);
    });

    test('starts SteamCMD with its own home folder', () async {
      final temp = await Directory.systemTemp.createTemp('steamcmd');
      addTearDown(() => temp.delete(recursive: true));
      Map<String, String>? seen;
      final steamcmd = SteamCmd(
        root: temp.path,
        start: (exe, args, {environment, workingDirectory}) async {
          seen = environment;
          return _FakeSteamCmd(_steam());
        },
      );
      final session = await steamcmd.open();
      await session.quit();
      expect(seen?['HOME'], p.join(temp.path, 'home'));
    });
  });

  group('WorkshopDownloads', () {
    late Directory temp;
    late AppDatabase db;
    late SettingsStore settings;
    late _FakeSteamCmd? fake;
    late List<_FakeSteamCmd> sessions;
    late String? Function(String) respond;
    late WorkshopDownloads downloads;

    WorkshopItem item(String id, {int size = 0}) => WorkshopItem(id: id, title: 'Item $id', size: size);

    setUp(() async {
      temp = await Directory.systemTemp.createTemp('workshop');
      db = AppDatabase(NativeDatabase.memory());
      settings = SettingsStore(db);
      sessions = [];
      fake = null;
      respond = _steam(items: {'1': 'ok', '2': 'ok'});
      final root = p.join(temp.path, 'steamcmd');
      // Installed already.
      await Directory(p.join(root, 'linux32')).create(recursive: true);
      await File(p.join(root, 'steamcmd.sh')).writeAsString('');
      await File(p.join(root, 'linux32', 'steamcmd')).writeAsString('');
      downloads = WorkshopDownloads(
        steamcmd: SteamCmd(
          root: root,
          start: (exe, args, {environment, workingDirectory}) async {
            final session = _FakeSteamCmd((line) => respond(line));
            sessions.add(session);
            fake = session;
            return session;
          },
        ),
        settings: settings,
        pollInterval: const Duration(milliseconds: 5),
      );
    });

    tearDown(() async {
      await db.close();
      await temp.delete(recursive: true);
    });

    Future<void> settle() async {
      for (var i = 0; i < 50 && downloads.states.values.any((s) => s.active); i++) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
    }

    test('signing in remembers the account, never the password', () async {
      respond = _steam(cached: false);
      final r = respond;
      respond = (line) => line == 'hunter2' ? 'OK\nWaiting for user info...OK$_prompt' : r(line);
      final notes = <String>[];
      await downloads.signIn('me', _Prompts(), note: notes.add);
      expect(await downloads.account(), 'me');
      expect(await settings.all(), {SettingsKeys.steamAccount: 'me', SettingsKeys.engineOwnership: 'me:yes'});
      expect(notes.last, 'Signing in to Steam');
      expect(fake!.lines, ['login me', 'hunter2', 'app_status 431960', 'info', 'quit']);

      await Directory(downloads.steamcmd.configDir).create(recursive: true);
      await downloads.signOut();
      expect(await downloads.account(), isNull);
      expect(Directory(downloads.steamcmd.configDir).existsSync(), isFalse);
    });

    test('a sign-in waiting for the phone can be stopped, and a code given instead', () async {
      final r = _steam(cached: false);
      respond = (line) => switch (line) {
        'hunter2' => 'Please confirm the login in the Steam Mobile app on your phone.\n\nWaiting for confirmation...',
        'login me "hunter2" F7K2Q' => 'OK\nWaiting for user info...OK$_prompt',
        _ => r(line),
      };
      final prompts = _Prompts();
      final first = downloads.signIn('me', prompts);
      for (var i = 0; i < 50 && !prompts.asked.contains('phone'); i++) {
        await Future<void>.delayed(const Duration(milliseconds: 5));
      }
      downloads.stopSignIn();
      await expectLater(first, throwsA(isA<SteamLoginException>().having((e) => e.cancelled, 'cancelled', isTrue)));
      expect(sessions.single.killed, isTrue);
      expect(await downloads.account(), isNull);

      await downloads.signIn('me', _Prompts(), code: 'F7K2Q');
      expect(await downloads.account(), 'me');
      expect(sessions.last.lines.first, 'login me "hunter2" F7K2Q');
    });

    test("signing in finds out whether the account owns Wallpaper Engine, and remembers it", () async {
      for (final (license, owns) in [('Active', true), ('no License', false)]) {
        await settings.set(SettingsKeys.engineOwnership, null);
        respond = _steam(license: license);
        await downloads.signIn('me', _Prompts());
        expect(fake!.lines, ['login me', 'app_status 431960', 'info', 'quit']);
        expect(await downloads.ownsWallpaperEngine(), owns);
        expect(sessions, hasLength(owns ? 1 : 2), reason: 'answered from settings, without SteamCMD');
      }
      // Asked of Steam when not known (an account signed in before this).
      await settings.set(SettingsKeys.engineOwnership, null);
      respond = _steam();
      expect(await downloads.ownsWallpaperEngine(), isTrue);
      expect(fake!.lines, ['login me', 'app_status 431960', 'info', 'quit']);
      expect(await settings.get(SettingsKeys.engineOwnership), 'me:yes');

      await downloads.signOut();
      expect(await downloads.ownsWallpaperEngine(), isNull);
      expect(await settings.get(SettingsKeys.engineOwnership), isNull);
    });

    test('installs Wallpaper Engine: Windows edition, into its own folder, with progress', () async {
      await settings.set(SettingsKeys.steamAccount, 'me');
      final seen = <EngineInstallState>[];
      final sub = downloads.engineInstallChanges.listen(seen.add);
      addTearDown(sub.cancel);
      await Directory(p.join(downloads.steamcmd.engineDir, 'assets')).create(recursive: true);
      await downloads.installWallpaperEngine(_Prompts());
      expect(fake!.lines, [
        '@sSteamCmdForcePlatformType windows',
        'force_install_dir "${downloads.steamcmd.engineDir}"',
        'login me',
        'app_update 431960',
        'quit',
      ]);
      expect(downloads.engineInstall.stage, EngineInstallStage.done);
      expect(downloads.steamcmd.engineInstalled, isTrue);
      final installing = seen.where((s) => s.stage == EngineInstallStage.installing);
      expect(installing.map((s) => (s.note, s.progress)), [('reconfiguring', null), ('downloading', 0.25), ('verifying install', 0.9)]);

      await downloads.removeWallpaperEngine();
      expect(downloads.steamcmd.engineInstalled, isFalse);
      expect(Directory(downloads.steamcmd.engineDir).existsSync(), isFalse);
    });

    test("says why Wallpaper Engine didn't install, and can be stopped", () async {
      await settings.set(SettingsKeys.steamAccount, 'me');
      respond = _steam(engine: 'No subscription');
      await downloads.installWallpaperEngine(_Prompts());
      expect(downloads.engineInstall.stage, EngineInstallStage.failed);
      expect(downloads.engineInstall.error, contains("doesn't own Wallpaper Engine"));
      expect(downloads.steamcmd.engineInstalled, isFalse);

      respond = _steam(engine: 'wait');
      final installing = downloads.installWallpaperEngine(_Prompts());
      for (var i = 0; i < 100 && downloads.engineInstall.stage != EngineInstallStage.installing; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 5));
      }
      expect(downloads.engineInstall.progress, 0.1);
      downloads.stopEngineInstall();
      await installing;
      expect(downloads.engineInstall.stage, EngineInstallStage.idle);
      expect(sessions.last.killed, isTrue);
    });

    test('closing stops a sign-in and the downloads, SteamCMD included', () async {
      respond = (line) => line == 'login me' ? 'Please confirm the login in the Steam Mobile app on your phone.\n' : _prompt;
      final signingIn = downloads.signIn('me', _Prompts());
      for (var i = 0; i < 50 && sessions.isEmpty; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 5));
      }
      await Future<void>.delayed(const Duration(milliseconds: 20));
      downloads.close();
      await expectLater(signingIn, throwsA(isA<SteamLoginException>().having((e) => e.cancelled, 'cancelled', isTrue)));
      expect(sessions.single.killed, isTrue);
    });

    test('downloads one after another in one session, and tells when each is done', () async {
      await settings.set(SettingsKeys.steamAccount, 'me');
      final done = <String>[];
      downloads.finished.listen((i) => done.add(i.id));
      downloads.download(item('1'), _Prompts());
      downloads.download(item('2'), _Prompts());
      downloads.download(item('1'), _Prompts());
      await settle();
      expect(sessions, hasLength(1));
      expect(sessions.single.lines, [
        'login me',
        'workshop_download_item 431960 1',
        'workshop_download_item 431960 2',
        'quit',
      ]);
      expect(done, ['1', '2']);
      expect(downloads.states.values.map((s) => s.stage), everyElement(WorkshopDownloadStage.done));
    });

    test('tries again when Steam stops sending, and reports other failures', () async {
      await settings.set(SettingsKeys.steamAccount, 'me');
      var timeouts = 0;
      final r = _steam(items: {'1': 'ok', '2': 'Failure'});
      respond = (line) {
        if (line == 'workshop_download_item 431960 1' && timeouts++ < 2) {
          return 'ERROR! Download item 1 failed (Timeout).$_prompt';
        }
        return r(line);
      };
      downloads.download(item('1'), _Prompts());
      downloads.download(item('2'), _Prompts());
      await settle();
      expect(downloads.states['1']!.stage, WorkshopDownloadStage.done);
      expect(downloads.states['2']!.stage, WorkshopDownloadStage.failed);
      expect(downloads.states['2']!.error, contains('own Wallpaper Engine'));
      expect(sessions.single.lines.where((l) => l.endsWith(' 1')), hasLength(3));
    });

    test('needs an account, and fails the queue when signing in does', () async {
      downloads.download(item('1'), _Prompts());
      await settle();
      expect(downloads.states['1']!.error, 'Sign in to Steam first.');
      expect(sessions, isEmpty);

      await settings.set(SettingsKeys.steamAccount, 'me');
      respond = _steam(cached: false);
      downloads.download(item('1'), _Prompts(passwordAnswer: null));
      await settle();
      expect(downloads.states['1']!.stage, WorkshopDownloadStage.failed);
      expect(downloads.states['1']!.error, 'Signing in was cancelled.');
    });

    test('shows progress from what has arrived, and stops a download when cancelled', () async {
      await settings.set(SettingsKeys.steamAccount, 'me');
      respond = _steam(items: {'1': 'wait', '2': 'ok'});
      downloads.download(item('1', size: 100), _Prompts());
      downloads.download(item('2'), _Prompts());
      final partial = File(p.join(downloads.steamcmd.downloadingDir('1'), 'scene.pkg'));
      await partial.create(recursive: true);
      await partial.writeAsBytes(List.filled(40, 0));
      for (var i = 0; i < 50 && downloads.states['1']?.progress != 0.4; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      expect(downloads.states['1']!.stage, WorkshopDownloadStage.downloading);
      expect(downloads.states['1']!.progress, 0.4);

      downloads.cancel('1');
      expect(downloads.states.containsKey('1'), isFalse);
      await settle();
      expect(sessions.first.killed, isTrue);
      // The rest carries on in a new session.
      expect(sessions, hasLength(2));
      expect(downloads.states['2']!.stage, WorkshopDownloadStage.done);
    });

    test('lists what is downloaded and removes it', () async {
      final folder = Directory(p.join(downloads.steamcmd.contentDir, '111'));
      await folder.create(recursive: true);
      await File(downloads.steamcmd.manifest).writeAsString(
        '"AppWorkshop"\n{\n"WorkshopItemsInstalled"\n{\n"111"\n{\n"timeupdated" "10"\n}\n"222"\n{\n"timeupdated" "20"\n}\n}\n}',
      );
      expect((await downloads.downloaded()).keys, ['111'], reason: '222 is recorded but gone');
      await downloads.remove('111');
      expect(folder.existsSync(), isFalse);
      expect(downloads.remove('../x'), throwsArgumentError);
    });
  });

  group('EngineLibrary', () {
    test("lists the app's downloads, with Steam's copy first", () async {
      final temp = await Directory.systemTemp.createTemp('library');
      addTearDown(() => temp.delete(recursive: true));
      final steam = p.join(temp.path, 'steam');
      final downloads = p.join(temp.path, 'downloads');
      Future<void> project(String folder, String title) async {
        await Directory(folder).create(recursive: true);
        await File(p.join(folder, 'project.json')).writeAsString(jsonEncode({'title': title, 'type': 'scene'}));
      }

      await project(p.join(steam, 'steamapps', 'workshop', 'content', '431960', '1'), 'From Steam');
      await project(p.join(downloads, '1'), 'Ours too');
      await project(p.join(downloads, '2'), 'Only ours');
      final library = EngineLibrary(steamDirs: [steam], downloadDirs: [downloads], steamcmdRoot: '/nonexistent');
      final items = await library.wallpapers();
      expect(items.map((w) => (w.name, w.workshopId)), [('From Steam', '1'), ('Only ours', '2')]);
      expect(await library.onlyDownloaded('1'), isFalse);
      expect(await library.onlyDownloaded('2'), isTrue);
      expect(await library.onlyDownloaded('3'), isFalse);
    });

    test('finds Wallpaper Engine in Steam first, else the one the app installed', () async {
      final temp = await Directory.systemTemp.createTemp('library');
      addTearDown(() => temp.delete(recursive: true));
      final steam = p.join(temp.path, 'steam');
      final root = p.join(temp.path, 'steamcmd');
      final library = EngineLibrary(steamDirs: [steam], downloadDirs: const [], steamcmdRoot: root);
      expect(await library.installedEngine(), isNull);

      // Ours, but not finished: no marker yet.
      await Directory(p.join(SteamCmd.engineDirIn(root), 'assets')).create(recursive: true);
      expect(await library.installedEngine(), isNull);
      await File(SteamCmd.engineMarkerIn(root)).writeAsString('');
      expect(await library.installedEngine(), (dir: SteamCmd.engineDirIn(root), byApp: true));
      final bundled = p.join(SteamCmd.engineDirIn(root), 'projects', 'defaultprojects', 'Rain');
      await Directory(bundled).create(recursive: true);
      await File(p.join(bundled, 'project.json')).writeAsString(jsonEncode({'title': 'Rain', 'type': 'scene'}));
      expect((await library.wallpapers()).map((w) => (w.name, w.workshopId)), [('Rain', null)]);

      final steamEngine = p.join(steam, 'steamapps', 'common', 'wallpaper_engine');
      await Directory(p.join(steamEngine, 'assets')).create(recursive: true);
      final found = await library.installedEngine();
      expect(found?.byApp, isFalse);
      expect(found?.dir, endsWith(p.join('steamapps', 'common', 'wallpaper_engine')));
    });
  });
}
