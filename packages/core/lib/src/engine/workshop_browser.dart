import 'package:dio/dio.dart';
import 'package:logging/logging.dart';

import 'engine_wallpaper.dart';

final _log = Logger('Workshop');

/// How Workshop results are ordered.
enum WorkshopSort {
  trending('Popular this week'),
  trendingMonth('Popular this month'),
  trendingYear('Popular this year'),
  topRated('Top rated'),
  mostSubscribed('Most subscribed'),
  newest('Newest');

  const WorkshopSort(this.label);

  final String label;
}

/// Which age ratings to show. Workshop authors rate their own items, and the
/// Workshop lists Mature ones to anyone, so the app asks for Everyone unless
/// told otherwise, and checks each item's rating too.
enum WorkshopAgeRating {
  everyone('Everyone', {'Everyone'}),
  questionable('Everyone and Questionable', {'Everyone', 'Questionable'}),
  all('Everything, Mature too', {'Everyone', 'Questionable', 'Mature'});

  const WorkshopAgeRating(this.label, this.allowed);

  final String label;

  /// The rating tags shown.
  final Set<String> allowed;

  static WorkshopAgeRating parse(String? name) =>
      values.firstWhere((r) => r.name == name, orElse: () => everyone);

  /// Whether an item with [tags] may be shown. Items without a rating are
  /// shown only with [all].
  bool allows(Iterable<String> tags) {
    final rating = tags.where(ratings.contains).firstOrNull;
    return rating == null ? this == all : allowed.contains(rating);
  }

  static const ratings = {'Everyone', 'Questionable', 'Mature'};
}

/// A Workshop search: text, order and filters.
final class WorkshopQuery {
  const WorkshopQuery({
    this.text = '',
    this.sort = WorkshopSort.trending,
    this.type,
    this.genre,
    this.age = WorkshopAgeRating.everyone,
  });

  final String text;

  /// Ignored while there's [text]: results are then by relevance.
  final WorkshopSort sort;

  /// Null for scenes, videos and web pages alike.
  final EngineType? type;

  /// One of [WorkshopBrowser.genres], or null for any.
  final String? genre;
  final WorkshopAgeRating age;

  WorkshopQuery copyWith({
    String? text,
    WorkshopSort? sort,
    EngineType? Function()? type,
    String? Function()? genre,
    WorkshopAgeRating? age,
  }) => WorkshopQuery(
    text: text ?? this.text,
    sort: sort ?? this.sort,
    type: type != null ? type() : this.type,
    genre: genre != null ? genre() : this.genre,
    age: age ?? this.age,
  );

  @override
  bool operator ==(Object other) =>
      other is WorkshopQuery &&
      other.text == text &&
      other.sort == sort &&
      other.type == type &&
      other.genre == genre &&
      other.age == age;

  @override
  int get hashCode => Object.hash(text, sort, type, genre, age);
}

/// A Workshop item, as Steam describes it before it's downloaded.
final class WorkshopItem {
  const WorkshopItem({
    required this.id,
    required this.title,
    this.previewUrl,
    this.size = 0,
    this.updated,
    this.tags = const [],
    this.subscriptions = 0,
    this.favourited = 0,
    this.description = '',
  });

  final String id;
  final String title;
  final String? previewUrl;

  /// Bytes, as Steam reports them.
  final int size;

  /// When it last changed on the Workshop.
  final DateTime? updated;
  final List<String> tags;
  final int subscriptions;
  final int favourited;

  /// Plain text: the author's BBCode markup taken out.
  final String description;

  EngineType get type => tags.map(EngineType.parse).where((t) => t != EngineType.other).firstOrNull ?? EngineType.other;

  /// Everyone, Questionable or Mature; null if the author didn't say.
  String? get ageRating => tags.where(WorkshopAgeRating.ratings.contains).firstOrNull;

  /// The key it has once downloaded ([EngineRef.key]).
  String get key => '${EngineRef.workshopPrefix}$id';

  String get url => 'https://steamcommunity.com/sharedfiles/filedetails/?id=$id';

  /// Null if [json] (one of `publishedfiledetails`) isn't a usable item.
  static WorkshopItem? fromJson(Object? json) {
    if (json is! Map) return null;
    final id = '${json['publishedfileid'] ?? ''}';
    if (json['result'] != 1 || id.isEmpty || json['banned'] == true || json['banned'] == 1) return null;
    int number(Object? v) => v is num ? v.toInt() : int.tryParse('$v') ?? 0;
    final updated = number(json['time_updated']);
    final preview = '${json['preview_url'] ?? ''}';
    final title = '${json['title'] ?? ''}'.trim();
    return WorkshopItem(
      id: id,
      title: title.isEmpty ? 'Untitled' : title,
      previewUrl: preview.isEmpty ? null : preview,
      size: number(json['file_size']),
      updated: updated > 0 ? DateTime.fromMillisecondsSinceEpoch(updated * 1000, isUtc: true) : null,
      tags: [
        for (final t in (json['tags'] as List? ?? const []))
          if (t is Map && t['tag'] is String) t['tag'] as String,
      ],
      subscriptions: number(json['subscriptions']),
      favourited: number(json['favorited']),
      description: plainText('${json['description'] ?? ''}'),
    );
  }

  /// [bbcode] without its markup (`[b]`, `[url=...]`, `[img]...[/img]`).
  static String plainText(String bbcode) => bbcode
      .replaceAll(RegExp(r'\[img\].*?\[/img\]', caseSensitive: false, dotAll: true), '')
      .replaceAll(RegExp(r'\[/?[a-zA-Z0-9*]+(=[^\]]*)?\]'), '')
      .replaceAll('\r\n', '\n')
      .replaceAll(RegExp(r'\n{3,}'), '\n\n')
      .trim();
}

/// One page of results.
final class WorkshopPage {
  const WorkshopPage(this.items, {required this.ids});

  /// What can be shown: scenes, videos and web pages of an allowed rating.
  final List<WorkshopItem> items;

  /// Every new result on the page, shown or not, to pass on as `seen`.
  final List<String> ids;

  /// Steam pads short pages, and past the last page repeats results, so
  /// the end is a page with nothing new.
  bool get hasMore => ids.isNotEmpty;
}

/// Wallpaper Engine's Steam Workshop, without an API key or a Steam login.
///
/// Steam's search call (`QueryFiles`) needs a Web API key, so searches go
/// through the Workshop's browse page instead, which anyone can open: each
/// page links its 30 results. Their details (title, preview, size, tags)
/// come from `GetPublishedFileDetails`, which needs no key.
class WorkshopBrowser {
  WorkshopBrowser({required this._dio});

  final Dio _dio;

  static const appId = '431960';
  static const pageSize = 30;
  static const browseUrl = 'https://steamcommunity.com/workshop/browse/';
  static const detailsUrl = 'https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/';

  /// Wallpaper Engine's genre tags.
  static const genres = [
    'Abstract', 'Animal', 'Anime', 'Cartoon', 'CGI', 'Cyberpunk', 'Fantasy', 'Game', 'Girls', 'Guys', //
    'Landscape', 'Medieval', 'Memes', 'MMD', 'Music', 'Nature', 'Pixel art', 'Relaxing', 'Retro', 'Sci-Fi',
    'Sports', 'Technology', 'Television', 'Vehicle', 'Unspecified',
  ];

  /// The browse page's address for [query]'s [page] (from 1).
  static Uri browseUri(WorkshopQuery query, int page) {
    final text = query.text.trim();
    final (sort, days) = switch (query.sort) {
      _ when text.isNotEmpty => ('textsearch', null),
      WorkshopSort.trending => ('trend', 7),
      WorkshopSort.trendingMonth => ('trend', 30),
      WorkshopSort.trendingYear => ('trend', 365),
      WorkshopSort.topRated => ('toprated', null),
      WorkshopSort.mostSubscribed => ('totaluniquesubscribers', null),
      WorkshopSort.newest => ('mostrecent', null),
    };
    final required = [
      if (query.type case final type? when type != EngineType.other) type.label,
      ?query.genre,
      // A rating is one tag of a set, so one can be required; two are
      // asked for by leaving out the third.
      if (query.age == WorkshopAgeRating.everyone) 'Everyone',
    ];
    final excluded = [
      // Applications are programs that only Wallpaper Engine runs.
      'Application',
      if (query.age == WorkshopAgeRating.questionable) 'Mature',
    ];
    return Uri.parse(browseUrl).replace(
      queryParameters: {
        'appid': appId,
        'section': 'readytouseitems',
        'browsesort': sort,
        'actualsort': sort,
        'days': ?days?.toString(),
        if (text.isNotEmpty) 'searchtext': text,
        'requiredtags[]': required,
        'excludedtags[]': excluded,
        'numperpage': '$pageSize',
        'p': '$page',
      },
    );
  }

  /// The ids of the results on a browse page, in order. Each result is a
  /// link around its preview image; other links (featured items) aren't.
  static List<String> resultIds(String html) => {
    for (final m in RegExp(r'sharedfiles/filedetails/\?id=(\d+)"[^>]*>\s*<img').allMatches(html)) m.group(1)!,
  }.toList();

  /// [page] (from 1) of [query]'s results, leaving out the ones [seen] on
  /// earlier pages.
  Future<WorkshopPage> search(WorkshopQuery query, {int page = 1, Set<String> seen = const {}}) async {
    final uri = browseUri(query, page);
    final response = await _dio.getUri<String>(
      uri,
      options: Options(responseType: ResponseType.plain, headers: {'Accept-Language': 'en'}),
    );
    final ids = [for (final id in resultIds(response.data ?? '')) if (!seen.contains(id)) id];
    _log.fine('Workshop page $page: ${ids.length} new results');
    final items = await details(ids);
    return WorkshopPage(
      [
        for (final item in items)
          if (query.age.allows(item.tags) && item.type != EngineType.other) item,
      ],
      ids: ids,
    );
  }

  /// Steam's details for [ids], in their order; ones Steam doesn't have
  /// (removed, banned) are left out.
  Future<List<WorkshopItem>> details(List<String> ids) async {
    if (ids.isEmpty) return const [];
    final response = await _dio.post<Map<String, Object?>>(
      detailsUrl,
      data: {'itemcount': ids.length, for (final (i, id) in ids.indexed) 'publishedfileids[$i]': id},
      options: Options(contentType: Headers.formUrlEncodedContentType, responseType: ResponseType.json),
    );
    final list = ((response.data?['response'] as Map?)?['publishedfiledetails'] as List?) ?? const [];
    final byId = {for (final item in list.map(WorkshopItem.fromJson).nonNulls) item.id: item};
    return [for (final id in ids) ?byId[id]];
  }
}
