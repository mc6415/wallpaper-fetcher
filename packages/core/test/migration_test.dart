import 'dart:io';

import 'package:drift/drift.dart' show Value;
import 'package:drift/native.dart';
import 'package:path/path.dart' as p;
import 'package:sqlite3/sqlite3.dart';
import 'package:test/test.dart';
import 'package:wallpaper_core/src/library/database.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

/// The schema as Phase 1 (version 1) created it, copied from a real database.
const _v1 = [
  'CREATE TABLE "wallpapers" ("id" INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, "source" TEXT NOT NULL, "source_id" TEXT NOT NULL, "source_page_url" TEXT NULL, "download_url" TEXT NULL, "relative_path" TEXT NOT NULL UNIQUE, "width" INTEGER NOT NULL, "height" INTEGER NOT NULL, "orientation" TEXT NOT NULL, "file_size" INTEGER NOT NULL, "sha256" TEXT NOT NULL, "title" TEXT NULL, "author_name" TEXT NULL, "author_url" TEXT NULL, "licence" TEXT NULL, "credit_line" TEXT NULL, "tags" TEXT NOT NULL DEFAULT \'[]\', "dominant_colour" INTEGER NULL, "added_at" INTEGER NOT NULL, "last_applied_at" INTEGER NULL, "apply_count" INTEGER NOT NULL DEFAULT 0, "is_favourite" INTEGER NOT NULL DEFAULT 0 CHECK ("is_favourite" IN (0, 1)), "is_hidden" INTEGER NOT NULL DEFAULT 0 CHECK ("is_hidden" IN (0, 1)), UNIQUE ("source", "source_id"))',
  'CREATE TABLE "apply_history" ("id" INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, "wallpaper_id" INTEGER NULL REFERENCES wallpapers (id) ON DELETE SET NULL, "applied_at" INTEGER NOT NULL, "target" TEXT NOT NULL)',
  'CREATE TABLE "settings" ("key" TEXT NOT NULL, "value" TEXT NOT NULL, PRIMARY KEY ("key"))',
  'CREATE INDEX wallpapers_sha256 ON wallpapers (sha256)',
];

void main() {
  test('a Phase 1 database upgrades to the current version and keeps its data', () async {
    final temp = await Directory.systemTemp.createTemp('wf_migration_');
    addTearDown(() => temp.delete(recursive: true));
    final file = File(p.join(temp.path, 'library.sqlite'));

    final old = sqlite3.open(file.path);
    for (final statement in _v1) {
      old.execute(statement);
    }
    old
      ..execute(
        "INSERT INTO wallpapers (source, source_id, relative_path, width, height, orientation, file_size, sha256, added_at) "
        "VALUES ('wallhaven', 'abc', 'wallhaven/wallhaven_abc.jpg', 3840, 2160, 'landscape', 100, 'hash', 1763400000)",
      )
      ..execute("INSERT INTO apply_history (wallpaper_id, applied_at, target) VALUES (1, 1763400100, 'DP-1')")
      ..execute("INSERT INTO settings (key, value) VALUES ('library.root', '/home/me/Pictures/Wallpapers')")
      ..execute('PRAGMA user_version = 1');
    old.close();

    final db = AppDatabase(NativeDatabase(file));
    addTearDown(db.close);
    final history = await db.select(db.applyHistory).get();

    expect(history.single.target, 'DP-1');
    expect(history.single.viaHistory, isFalse);
    expect(history.single.fit, isNull);
    expect((await db.select(db.wallpapers).get()).single.sourceId, 'abc');
    expect(await SettingsStore(db).get(SettingsKeys.libraryRoot), '/home/me/Pictures/Wallpapers');

    // New columns are writable.
    await db.into(db.applyHistory).insert(
      ApplyHistoryCompanion.insert(appliedAt: DateTime(2026), target: 'lock', fit: const Value(FitMode.fit)),
    );
    expect((await db.select(db.applyHistory).get()).last.fit, FitMode.fit);
    expect(history.single.engine, isNull);
    await db.into(db.applyHistory).insert(
      ApplyHistoryCompanion.insert(
        appliedAt: DateTime(2026, 12),
        target: 'DP-2',
        engine: const Value(EngineRef(key: 'workshop:1851524277', name: 'A Lonely Winter', type: EngineType.scene)),
      ),
    );
    final engine = (await db.select(db.applyHistory).get()).last.engine!;
    expect((engine.workshopId, engine.name, engine.type), ('1851524277', 'A Lonely Winter', EngineType.scene));
    expect((await db.select(db.wallpapers).get()).single.focusX, isNull);
    await db.update(db.wallpapers).write(const WallpapersCompanion(focusX: Value(0.25), focusY: Value(0.75)));
    final item = (await db.select(db.wallpapers).get()).single;
    expect((item.focusX, item.focusY), (0.25, 0.75));
  });

  test('opens again after an older version set the schema version back', () async {
    final temp = await Directory.systemTemp.createTemp('wf_migrate_back_');
    addTearDown(() => temp.delete(recursive: true));
    final file = File(p.join(temp.path, 'library.sqlite'));

    var db = AppDatabase(NativeDatabase(file));
    await db.into(db.applyHistory).insert(
      ApplyHistoryCompanion.insert(
        appliedAt: DateTime(2026, 12),
        target: 'DP-2',
        engine: const Value(EngineRef(key: 'workshop:1', name: 'A')),
      ),
    );
    await db.close();

    // What 0.6.3 (schema 3) leaves behind: its version, our column.
    sqlite3.open(file.path)
      ..execute('PRAGMA user_version = 3')
      ..close();

    db = AppDatabase(NativeDatabase(file));
    addTearDown(db.close);
    expect((await db.select(db.applyHistory).get()).single.engine!.name, 'A');
  });
}
