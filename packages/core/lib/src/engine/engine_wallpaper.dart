/// Wallpaper Engine items: live wallpapers made in Wallpaper Engine (scenes,
/// videos, web pages), played through Waywallen or the built-in player.
library;

/// The kinds of Wallpaper Engine item.
enum EngineType {
  scene('Scene'),
  video('Video'),
  web('Web'),
  other('Other');

  const EngineType(this.label);

  final String label;

  static EngineType parse(String? value) => switch (value?.toLowerCase()) {
    'scene' => scene,
    'video' => video,
    'web' => web,
    _ => other,
  };
}

/// Enough about a Wallpaper Engine item to name it, show its preview and play
/// it again: what history keeps.
final class EngineRef {
  const EngineRef({required this.key, required this.name, this.type = EngineType.other, this.preview});

  /// `workshop:<id>` for Steam Workshop items, `file:<path>` for the rest
  /// (Wallpaper Engine's built-in projects and your own).
  final String key;
  final String name;
  final EngineType type;

  /// Absolute path of its preview image (often an animated GIF).
  final String? preview;

  static const workshopPrefix = 'workshop:';
  static const filePrefix = 'file:';
  static const _workshop = workshopPrefix;
  static const _file = filePrefix;

  String? get workshopId => key.startsWith(_workshop) ? key.substring(_workshop.length) : null;
  String? get file => key.startsWith(_file) ? key.substring(_file.length) : null;

  /// Its Steam Workshop page, for Workshop items.
  String? get workshopUrl =>
      workshopId == null ? null : 'https://steamcommunity.com/sharedfiles/filedetails/?id=$workshopId';

  Map<String, Object?> toJson() => {
    'key': key,
    'name': name,
    'type': type.name,
    if (preview != null) 'preview': preview,
  };

  /// Null if [json] isn't a saved reference.
  static EngineRef? fromJson(Object? json) {
    if (json is! Map || json['key'] is! String || json['name'] is! String) return null;
    return EngineRef(
      key: json['key'] as String,
      name: json['name'] as String,
      type: EngineType.parse(json['type'] as String?),
      preview: json['preview'] as String?,
    );
  }

  @override
  bool operator ==(Object other) => other is EngineRef && other.key == key;

  @override
  int get hashCode => key.hashCode;

  @override
  String toString() => 'EngineRef($key, $name)';
}

/// A Wallpaper Engine item, from Waywallen's library or found on disk
/// (`EngineLibrary`).
final class EngineWallpaper {
  const EngineWallpaper({
    required this.id,
    required this.name,
    required this.type,
    required this.resource,
    this.workshopId,
    this.preview,
    this.tags = const [],
    this.description = '',
    this.width = 0,
    this.height = 0,
    this.folder,
  });

  /// Waywallen's library id (or the [key], for items found on disk).
  /// Waywallen's changes if it rebuilds its library, so it's never stored:
  /// [key] is.
  final String id;
  final String name;
  final EngineType type;

  /// The file or folder that plays: a scene's folder, a video or web page's
  /// file.
  final String resource;

  /// Null for built-in projects and your own.
  final String? workshopId;
  final String? preview;
  final List<String> tags;
  final String description;

  /// Its size where known (scenes and videos); 0 otherwise.
  final int width;
  final int height;

  /// Its project folder (with `project.json`), for items found on disk.
  final String? folder;

  String get key => workshopId != null ? '${EngineRef._workshop}$workshopId' : '${EngineRef._file}$resource';

  EngineRef get ref => EngineRef(key: key, name: name, type: type, preview: preview);

  /// Whether a Waywallen library entry came from Wallpaper Engine's folders
  /// (Steam Workshop subscriptions, built-in projects, your own projects),
  /// rather than one of Waywallen's other sources.
  static bool isFromWallpaperEngine(String resource) =>
      resource.contains('/steamapps/workshop/content/431960/') ||
      resource.contains('/steamapps/common/wallpaper_engine/projects/');

  /// One entry of `waywallen-switch --json wallpaper list`.
  factory EngineWallpaper.fromWaywallen(Map<String, Object?> json) {
    final externalId = '${json['external_id'] ?? ''}'.trim();
    final preview = '${json['preview'] ?? ''}'.trim();
    return EngineWallpaper(
      id: '${json['id']}',
      name: '${json['name'] ?? ''}'.trim().isEmpty ? 'Untitled' : '${json['name']}'.trim(),
      type: EngineType.parse(json['type'] as String?),
      resource: '${json['resource'] ?? ''}',
      workshopId: externalId.isEmpty ? null : externalId,
      preview: preview.isEmpty ? null : preview,
      tags: [for (final t in (json['tags'] as List? ?? const [])) '$t'],
      description: '${json['description'] ?? ''}'.trim(),
      width: (json['width'] as num?)?.toInt() ?? 0,
      height: (json['height'] as num?)?.toInt() ?? 0,
    );
  }

  @override
  String toString() => 'EngineWallpaper($key, $name)';
}
