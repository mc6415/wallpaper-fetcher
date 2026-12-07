import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../platform/files.dart';
import '../../providers.dart';
import '../../widgets/common.dart';
import '../browse/remote_tile.dart' show TileBadge;
import 'engine_preview.dart' show BrowserTimedImage, engineTypeIcon;
import 'engine_sheet.dart';
import 'steam_sign_in.dart';
import 'workshop_controller.dart';

/// Wallpaper Engine's Steam Workshop: search it, download items with your
/// own Steam account, and play them.
class WorkshopScreen extends ConsumerWidget {
  const WorkshopScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.watch(workshopRefreshProvider);
    ref.listen(workshopDownloadStatesProvider, (before, now) {
      final was = before?.value ?? const {};
      for (final state in (now.value ?? const <String, WorkshopDownloadState>{}).values) {
        if (was[state.item.id]?.stage == state.stage) continue;
        if (state.stage == WorkshopDownloadStage.done) {
          _snack(context, 'Downloaded ${state.item.title}.', 'Play', () => playWorkshopItem(context, ref, state.item));
        } else if (state.stage == WorkshopDownloadStage.failed) {
          _snack(context, "Couldn't download ${state.item.title}: ${state.error}", null, null);
        }
      }
    });
    final results = ref.watch(workshopProvider);
    final account = ref.watch(steamAccountProvider).value;

    return Scaffold(
      appBar: AppBar(
        title: const Text('Steam Workshop'),
        actions: [
          if (account != null)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: Tooltip(
                message: 'Downloads use this Steam account. Sign out in Settings.',
                child: Chip(avatar: const Icon(Icons.account_circle_outlined, size: 18), label: Text(account)),
              ),
            )
          else
            TextButton.icon(
              onPressed: () async {
                if (await showSteamSignIn(context) == true && context.mounted) showSnack(context, 'Signed in to Steam.');
              },
              icon: const Icon(Icons.login),
              label: const Text('Sign in to Steam'),
            ),
          IconButton(
            tooltip: 'Search again',
            onPressed: results.loading ? null : () => ref.read(workshopProvider.notifier).search(results.query),
            icon: const Icon(Icons.refresh),
          ),
          const SizedBox(width: 8),
        ],
      ),
      body: CustomScrollView(
        slivers: [
          const SliverToBoxAdapter(child: _WorkshopFilterBar()),
          ...switch (results) {
            WorkshopResults(items: [], error: final e?) => [
              SliverFillRemaining(
                hasScrollBody: false,
                child: MessageView(
                  icon: Icons.cloud_off_outlined,
                  title: "Couldn't search the Workshop",
                  message: e,
                  actionLabel: 'Try again',
                  onAction: () => ref.read(workshopProvider.notifier).retry(),
                ),
              ),
            ],
            WorkshopResults(items: [], loading: false) => [
              const SliverFillRemaining(
                hasScrollBody: false,
                child: MessageView(icon: Icons.search_off, title: 'Nothing found', message: 'Try other words or filters.'),
              ),
            ],
            WorkshopResults(items: [], loading: true) => [
              const SliverFillRemaining(child: Center(child: CircularProgressIndicator())),
            ],
            WorkshopResults(:final items) => [
              SliverPadding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
                sliver: SliverGrid.builder(
                  gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                    maxCrossAxisExtent: 360,
                    childAspectRatio: 16 / 10,
                    mainAxisSpacing: 8,
                    crossAxisSpacing: 8,
                  ),
                  itemCount: items.length,
                  itemBuilder: (context, i) {
                    if (i >= items.length - 6) {
                      WidgetsBinding.instance.addPostFrameCallback((_) => ref.read(workshopProvider.notifier).loadMore());
                    }
                    return WorkshopTile(key: ValueKey(items[i].id), item: items[i]);
                  },
                ),
              ),
              SliverToBoxAdapter(
                child: Padding(
                  padding: const EdgeInsets.only(bottom: 24),
                  child: Center(
                    child: switch (results) {
                      WorkshopResults(loading: true) => const CircularProgressIndicator(),
                      WorkshopResults(error: final e?) => TextButton.icon(
                        onPressed: () => ref.read(workshopProvider.notifier).retry(),
                        icon: const Icon(Icons.refresh),
                        label: Text('$e Try again'),
                      ),
                      _ => const SizedBox.shrink(),
                    },
                  ),
                ),
              ),
            ],
          },
        ],
      ),
    );
  }

  static void _snack(BuildContext context, String message, String? action, VoidCallback? onAction) {
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(message),
        behavior: SnackBarBehavior.floating,
        action: action == null ? null : SnackBarAction(label: action, onPressed: onAction!),
      ),
    );
  }
}

class _WorkshopFilterBar extends ConsumerStatefulWidget {
  const _WorkshopFilterBar();

  @override
  ConsumerState<_WorkshopFilterBar> createState() => _WorkshopFilterBarState();
}

class _WorkshopFilterBarState extends ConsumerState<_WorkshopFilterBar> {
  late final _search = TextEditingController(text: ref.read(workshopProvider).query.text);

  void _set(WorkshopQuery query) => ref.read(workshopProvider.notifier).search(query);

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final query = ref.watch(workshopProvider.select((r) => r.query));
    final searching = query.text.trim().isNotEmpty;

    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      child: Wrap(
        spacing: 8,
        runSpacing: 8,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 320),
            child: SearchBar(
              controller: _search,
              hintText: 'Search the Workshop',
              leading: const Icon(Icons.search),
              trailing: [
                if (searching)
                  IconButton(
                    tooltip: 'Clear',
                    icon: const Icon(Icons.close),
                    onPressed: () {
                      _search.clear();
                      _set(query.copyWith(text: ''));
                    },
                  ),
              ],
              constraints: const BoxConstraints(minHeight: 40),
              onSubmitted: (text) => _set(query.copyWith(text: text)),
            ),
          ),
          if (searching)
            const Tooltip(
              message: 'Searches are by relevance',
              child: Chip(avatar: Icon(Icons.sort, size: 18), label: Text('Best match')),
            )
          else
            ChoiceMenuChip<WorkshopSort>(
              icon: Icons.sort,
              tooltip: 'Order',
              value: query.sort,
              options: WorkshopSort.values,
              labelOf: (s) => s.label,
              onSelected: (s) => _set(query.copyWith(sort: s)),
            ),
          ChoiceMenuChip<EngineType?>(
            icon: Icons.category_outlined,
            tooltip: 'Type',
            value: query.type,
            options: const [null, EngineType.scene, EngineType.video, EngineType.web],
            labelOf: (t) => t == null ? 'Any type' : t.label,
            onSelected: (t) => _set(query.copyWith(type: () => t)),
          ),
          ChoiceMenuChip<String?>(
            icon: Icons.sell_outlined,
            tooltip: 'Genre',
            value: query.genre,
            options: const [null, ...WorkshopBrowser.genres],
            labelOf: (g) => g ?? 'Any genre',
            onSelected: (g) => _set(query.copyWith(genre: () => g)),
          ),
          ChoiceMenuChip<WorkshopAgeRating>(
            icon: Icons.shield_outlined,
            tooltip: 'Age rating (as the authors rate their own items)',
            value: query.age,
            options: WorkshopAgeRating.values,
            labelOf: (a) => a.label,
            onSelected: (a) => _set(query.copyWith(age: a)),
          ),
        ],
      ),
    );
  }
}

/// A Steam image address that asks Steam's image server for a smaller copy.
String workshopThumbnail(String url) => '$url?imw=512&imh=288&ima=fit&impolicy=Letterbox&imcolor=%23000000&letterbox=false';

/// One Workshop result: preview, title, size, and a download button that
/// shows progress, then plays it.
class WorkshopTile extends ConsumerWidget {
  const WorkshopTile({super.key, required this.item});

  final WorkshopItem item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    void open() => showWorkshopSheet(context, item);
    return Tooltip(
      message: item.title,
      waitDuration: const Duration(milliseconds: 600),
      child: Card.filled(
        clipBehavior: Clip.antiAlias,
        margin: EdgeInsets.zero,
        child: InkWell(
          onTap: open,
          onSecondaryTap: open,
          child: Stack(
            fit: StackFit.expand,
            children: [
              ColoredBox(color: theme.colorScheme.surfaceContainerHighest),
              if (item.previewUrl case final url?)
                Image(
                  image: BrowserTimedImage(NetworkImage(workshopThumbnail(url))),
                  fit: BoxFit.cover,
                  frameBuilder: (context, child, frame, sync) => AnimatedOpacity(
                    opacity: frame == null ? 0 : 1,
                    duration: const Duration(milliseconds: 200),
                    child: child,
                  ),
                  errorBuilder: (_, _, _) => Icon(engineTypeIcon(item.type)),
                ),
              Positioned(
                left: 8,
                top: 8,
                right: 56,
                child: TileBadge(
                  text: [item.type.label, if (item.size > 0) formatBytes(item.size)].join(' · '),
                  icon: engineTypeIcon(item.type),
                ),
              ),
              Positioned(left: 8, bottom: 8, right: 56, child: TileBadge(text: item.title)),
              Positioned(right: 4, bottom: 4, child: WorkshopActionButton(item: item)),
            ],
          ),
        ),
      ),
    );
  }
}

/// Where an item stands: downloading, downloaded (perhaps with an update
/// waiting), in your Steam library already, or neither.
enum WorkshopItemStatus { none, downloading, failed, downloaded, update, inSteam }

WorkshopItemStatus workshopStatus(WidgetRef ref, WorkshopItem item) {
  final state = ref.watch(workshopDownloadStatesProvider.select((s) => s.value?[item.id]));
  if (state != null && state.active) return WorkshopItemStatus.downloading;
  final downloaded = ref.watch(workshopDownloadedProvider.select((d) => d.value?[item.id]));
  if (downloaded != null) {
    final updated = item.updated;
    return updated != null && updated.isAfter(downloaded) ? WorkshopItemStatus.update : WorkshopItemStatus.downloaded;
  }
  final inLibrary = ref.watch(engineWallpapersProvider.select((w) => w.value?.any((e) => e.key == item.key) ?? false));
  if (inLibrary) return WorkshopItemStatus.inSteam;
  if (state?.stage == WorkshopDownloadStage.failed) return WorkshopItemStatus.failed;
  return WorkshopItemStatus.none;
}

/// Starts downloading [item], signing in to Steam first if need be.
Future<void> downloadWorkshopItem(BuildContext context, WidgetRef ref, WorkshopItem item) async {
  final downloads = ref.read(workshopDownloadsProvider);
  if (downloads == null) return;
  // Questions later on go over the whole app, as this screen may be gone.
  final prompts = DialogSteamPrompts(Navigator.of(context, rootNavigator: true).context);
  if (await ensureSteamAccount(context, ref)) downloads.download(item, prompts);
}

/// Opens the downloaded [item]'s sheet, to play it on a monitor.
Future<void> playWorkshopItem(BuildContext context, WidgetRef ref, WorkshopItem item) async {
  final items = await ref.read(engineWallpapersProvider.future);
  final local = items.where((w) => w.key == item.key).firstOrNull;
  if (!context.mounted) return;
  if (local == null) {
    showSnack(context, "Can't find ${item.title} among your Wallpaper Engine items.");
    return;
  }
  await showEngineSheet(context, local.ref, details: local);
}

/// Download, its progress (click to stop), or play once it's there.
class WorkshopActionButton extends ConsumerWidget {
  const WorkshopActionButton({super.key, required this.item});

  final WorkshopItem item;

  static final _style = IconButton.styleFrom(backgroundColor: Colors.black54, foregroundColor: Colors.white);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(workshopDownloadStatesProvider.select((s) => s.value?[item.id]));
    return switch (workshopStatus(ref, item)) {
      WorkshopItemStatus.downloading => IconButton(
        tooltip: switch (state) {
          WorkshopDownloadState(stage: WorkshopDownloadStage.preparing, :final note?) => '$note. Click to stop.',
          WorkshopDownloadState(stage: WorkshopDownloadStage.queued) => 'Waiting for other downloads. Click to stop.',
          _ => 'Downloading. Click to stop.',
        },
        style: _style,
        onPressed: () => ref.read(workshopDownloadsProvider)?.cancel(item.id),
        icon: SizedBox(
          width: 20,
          height: 20,
          child: CircularProgressIndicator(strokeWidth: 2.5, value: state?.progress, color: Colors.white),
        ),
      ),
      WorkshopItemStatus.downloaded || WorkshopItemStatus.inSteam => IconButton(
        tooltip: 'Play as wallpaper',
        style: _style,
        icon: const Icon(Icons.wallpaper),
        onPressed: () => playWorkshopItem(context, ref, item),
      ),
      WorkshopItemStatus.update => IconButton(
        tooltip: 'Download the update',
        style: _style,
        icon: const Icon(Icons.update),
        onPressed: () => downloadWorkshopItem(context, ref, item),
      ),
      WorkshopItemStatus.failed => IconButton(
        tooltip: "Couldn't download: ${state?.error ?? ''} Click to try again.",
        style: _style,
        icon: const Icon(Icons.error_outline),
        onPressed: () => downloadWorkshopItem(context, ref, item),
      ),
      WorkshopItemStatus.none => IconButton(
        tooltip: item.size > 0 ? 'Download (${formatBytes(item.size)})' : 'Download',
        style: _style,
        icon: const Icon(Icons.download),
        onPressed: () => downloadWorkshopItem(context, ref, item),
      ),
    };
  }
}

Future<void> showWorkshopSheet(BuildContext context, WorkshopItem item) => showModalBottomSheet<void>(
  context: context,
  useRootNavigator: true,
  showDragHandle: true,
  isScrollControlled: true,
  constraints: const BoxConstraints(maxWidth: 640),
  builder: (_) => WorkshopSheet(item: item),
);

/// A Workshop item's details, with what can be done with it.
class WorkshopSheet extends ConsumerWidget {
  const WorkshopSheet({super.key, required this.item});

  final WorkshopItem item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodyMedium?.copyWith(color: theme.colorScheme.onSurfaceVariant);
    final status = workshopStatus(ref, item);
    final state = ref.watch(workshopDownloadStatesProvider.select((s) => s.value?[item.id]));
    final downloads = ref.watch(workshopDownloadsProvider);
    final shownTags = [
      for (final t in item.tags)
        if (!const {'Wallpaper', 'Scene', 'Video', 'Web'}.contains(t)) t,
    ];

    return SafeArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (item.previewUrl case final url?)
              ClipRRect(
                borderRadius: BorderRadius.circular(8),
                child: AspectRatio(
                  aspectRatio: 16 / 9,
                  child: ColoredBox(
                    color: Colors.black,
                    child: Image(
                      image: BrowserTimedImage(NetworkImage(url)),
                      fit: BoxFit.contain,
                      errorBuilder: (_, _, _) => const SizedBox(),
                    ),
                  ),
                ),
              ),
            const SizedBox(height: 12),
            Text(item.title, style: theme.textTheme.titleLarge),
            const SizedBox(height: 4),
            Text(
              [
                'Wallpaper Engine ${item.type.label.toLowerCase()}',
                if (item.size > 0) formatBytes(item.size),
                if (item.updated case final u?) 'updated ${formatDate(u)}',
                if (item.subscriptions > 0) '${item.subscriptions} subscribers',
              ].join(' · '),
              style: muted,
            ),
            if (shownTags.isNotEmpty) ...[
              const SizedBox(height: 4),
              Text(shownTags.join(', '), style: theme.textTheme.bodySmall),
            ],
            if (item.description.isNotEmpty) ...[
              const SizedBox(height: 12),
              Text(item.description, maxLines: 8, overflow: TextOverflow.ellipsis, style: theme.textTheme.bodySmall),
            ],
            const SizedBox(height: 16),
            if (status == WorkshopItemStatus.downloading) ...[
              LinearProgressIndicator(value: state?.progress),
              const SizedBox(height: 8),
              Text(switch (state) {
                WorkshopDownloadState(stage: WorkshopDownloadStage.preparing, :final note?) => note,
                WorkshopDownloadState(stage: WorkshopDownloadStage.queued) => 'Waiting for other downloads',
                WorkshopDownloadState(:final progress?) when item.size > 0 =>
                  'Downloading: ${formatBytes((progress * item.size).round())} of ${formatBytes(item.size)}',
                _ => 'Downloading',
              }, style: muted),
              const SizedBox(height: 8),
            ],
            if (status == WorkshopItemStatus.failed && state?.error != null) ...[
              Text("Couldn't download it: ${state!.error}", style: TextStyle(color: theme.colorScheme.error)),
              const SizedBox(height: 8),
            ],
            if (status == WorkshopItemStatus.inSteam) ...[
              Text('Already in your Steam library.', style: muted),
              const SizedBox(height: 8),
            ],
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                switch (status) {
                  WorkshopItemStatus.downloading => OutlinedButton.icon(
                    onPressed: () => downloads?.cancel(item.id),
                    icon: const Icon(Icons.close),
                    label: const Text('Stop'),
                  ),
                  WorkshopItemStatus.downloaded || WorkshopItemStatus.inSteam => FilledButton.icon(
                    onPressed: () {
                      Navigator.of(context).pop();
                      playWorkshopItem(context, ref, item);
                    },
                    icon: const Icon(Icons.wallpaper),
                    label: const Text('Play as wallpaper'),
                  ),
                  WorkshopItemStatus.update => FilledButton.icon(
                    onPressed: () => downloadWorkshopItem(context, ref, item),
                    icon: const Icon(Icons.update),
                    label: const Text('Download the update'),
                  ),
                  WorkshopItemStatus.none || WorkshopItemStatus.failed => FilledButton.icon(
                    onPressed: () => downloadWorkshopItem(context, ref, item),
                    icon: const Icon(Icons.download),
                    label: Text(status == WorkshopItemStatus.failed ? 'Try again' : 'Download'),
                  ),
                },
                if (status == WorkshopItemStatus.update)
                  OutlinedButton.icon(
                    onPressed: () {
                      Navigator.of(context).pop();
                      playWorkshopItem(context, ref, item);
                    },
                    icon: const Icon(Icons.wallpaper),
                    label: const Text('Play this version'),
                  ),
                if (status == WorkshopItemStatus.downloaded || status == WorkshopItemStatus.update)
                  OutlinedButton.icon(
                    onPressed: () => removeWorkshopDownload(context, ref, item.id, item.title),
                    icon: const Icon(Icons.delete_outline),
                    label: const Text('Remove'),
                  ),
                TextButton.icon(
                  onPressed: () => openWebPage(item.url),
                  icon: const Icon(Icons.open_in_new, size: 18),
                  label: const Text('Steam Workshop page'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

/// Deletes a downloaded item, after asking.
Future<bool> removeWorkshopDownload(BuildContext context, WidgetRef ref, String id, String title) async {
  final downloads = ref.read(workshopDownloadsProvider);
  if (downloads == null) return false;
  final sure = await showDialog<bool>(
    context: context,
    useRootNavigator: true,
    builder: (context) => AlertDialog(
      title: Text('Remove $title?'),
      content: const Text('This deletes the download. You can download it again from the Workshop.'),
      actions: [
        TextButton(onPressed: () => Navigator.of(context).pop(false), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.of(context).pop(true), child: const Text('Remove')),
      ],
    ),
  );
  if (sure != true) return false;
  try {
    await downloads.remove(id);
  } on Object catch (e) {
    if (context.mounted) showSnack(context, "Couldn't remove it: $e");
    return false;
  }
  refreshAfterWorkshopChange(ref.invalidate);
  if (context.mounted) showSnack(context, 'Removed $title.');
  return true;
}
