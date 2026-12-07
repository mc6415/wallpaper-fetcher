import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../providers.dart';
import '../../widgets/common.dart';
import '../browse/remote_tile.dart' show TileBadge;
import '../library/now_showing.dart';
import 'engine_preview.dart';
import 'engine_sheet.dart';
import 'engine_sound.dart';
import 'workshop_controller.dart';

/// Wallpaper Engine items from your Steam library, played through Waywallen.
class EngineScreen extends ConsumerWidget {
  const EngineScreen({super.key});

  static void refresh(WidgetRef ref) {
    ref.invalidate(engineAvailabilityProvider);
    ref.invalidate(engineWallpapersProvider);
    ref.invalidate(engineSoundProvider);
    ref.invalidate(engineAudioResponseProvider);
    ref.invalidate(engineRoutesProvider);
    ref.invalidate(engineScreenRenderersProvider);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.watch(workshopRefreshProvider);
    final availability = ref.watch(engineAvailabilityProvider);
    final items = ref.watch(engineWallpapersProvider);
    final workshop = ref.watch(workshopBrowserProvider) != null;
    final filter = ref.watch(engineFilterProvider);
    final ready = availability.value == EngineAvailability.ready;
    final total = ready ? items.value?.length : null;
    final shown = total == null ? null : items.value!.where(filter.matches).length;

    return Scaffold(
      appBar: AppBar(
        title: Text(switch ((shown, total)) {
          (final s?, final t?) when !filter.isEmpty => 'Wallpaper Engine · $s of $t',
          (_, final t?) => 'Wallpaper Engine · $t',
          _ => 'Wallpaper Engine',
        }),
        actions: [
          if (workshop && ready)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: TextButton.icon(
                onPressed: () => context.go('/engine/workshop'),
                icon: const Icon(Icons.storefront_outlined),
                label: const Text('Steam Workshop'),
              ),
            ),
          if (ready) const EngineAudioResponseButton(),
          if (ready) const EngineSoundControls(),
          IconButton(
            tooltip: 'Look again (new Workshop subscriptions, Waywallen started)',
            onPressed: availability.isLoading || items.isLoading ? null : () => refresh(ref),
            icon: const Icon(Icons.refresh),
          ),
          const SizedBox(width: 8),
        ],
      ),
      body: switch (availability) {
        AsyncValue(value: null, hasValue: true) => const MessageView(
          icon: Icons.desktop_access_disabled_outlined,
          title: 'Not available on this desktop',
          message: 'Wallpaper Engine items play through Waywallen, which Wallpaper Fetcher supports on KDE Plasma only so far.',
        ),
        AsyncValue(value: EngineAvailability.ready) => const _EngineGrid(),
        AsyncValue(value: final state?) => MessageView(
          icon: switch (state) {
            EngineAvailability.notRunning => Icons.play_circle_outline,
            _ => Icons.extension_off_outlined,
          },
          title: switch (state) {
            EngineAvailability.notInstalled => "Waywallen isn't installed",
            EngineAvailability.pluginMissing => "Waywallen's Plasma plugin is missing",
            EngineAvailability.notRunning => "Waywallen isn't running",
            EngineAvailability.builtinMissing => "The built-in player isn't available",
            EngineAvailability.ready => '',
          },
          message: state.problem,
          actionLabel: state == EngineAvailability.notRunning ? 'Open Waywallen' : 'Check again',
          onAction: () async {
            if (state == EngineAvailability.notRunning) {
              try {
                await ref.read(enginePlayerProvider)!.start();
                await Future<void>.delayed(const Duration(seconds: 3));
              } on Object catch (e) {
                if (context.mounted) showSnack(context, '$e');
              }
            }
            refresh(ref);
          },
        ),
        AsyncValue(error: final e?) => MessageView(icon: Icons.error_outline, title: "Couldn't reach Waywallen", message: '$e'),
        _ => const Center(child: CircularProgressIndicator()),
      },
    );
  }
}

class _EngineGrid extends ConsumerWidget {
  const _EngineGrid();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final items = ref.watch(engineWallpapersProvider);
    final filter = ref.watch(engineFilterProvider);

    return CustomScrollView(
      slivers: [
        const SliverToBoxAdapter(child: NowShowingStrip()),
        if ((items.value ?? const []).isNotEmpty) const SliverToBoxAdapter(child: _EngineFilterBar()),
        ...switch (items) {
          AsyncValue(value: final all?) when all.isEmpty && ref.watch(workshopBrowserProvider) != null => [
            SliverFillRemaining(
              hasScrollBody: false,
              child: MessageView(
                icon: Icons.animation,
                title: 'No Wallpaper Engine items yet',
                message: 'Find some on the Steam Workshop and download them with your Steam account.',
                actionLabel: 'Open the Steam Workshop',
                onAction: () => context.go('/engine/workshop'),
              ),
            ),
          ],
          AsyncValue(value: final all?) when all.isEmpty => [
            const SliverFillRemaining(
              hasScrollBody: false,
              child: MessageView(
                icon: Icons.animation,
                title: 'Waywallen has no Wallpaper Engine items',
                message: 'In Waywallen, install the open-wallpaper-engine plugin (Plugins, then +) and add your '
                    'Steam folder as a Wallpaper Engine library. Then refresh here.',
              ),
            ),
          ],
          AsyncValue(value: final all?) => switch ([for (final w in all) if (filter.matches(w)) w]) {
            final list when list.isEmpty => [
              SliverFillRemaining(
                hasScrollBody: false,
                child: MessageView(
                  icon: Icons.filter_alt_off_outlined,
                  title: 'Nothing matches these filters',
                  actionLabel: 'Clear filters',
                  onAction: () => ref.read(engineFilterProvider.notifier).clear(),
                ),
              ),
            ],
            final list => [
              SliverPadding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 16),
                sliver: SliverGrid.builder(
                  gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                    maxCrossAxisExtent: 360,
                    childAspectRatio: 16 / 10,
                    mainAxisSpacing: 8,
                    crossAxisSpacing: 8,
                  ),
                  itemCount: list.length,
                  itemBuilder: (context, i) => EngineTile(key: ValueKey(list[i].key), item: list[i]),
                ),
              ),
            ],
          },
          AsyncValue(error: final e?) => [
            SliverFillRemaining(
              hasScrollBody: false,
              child: MessageView(icon: Icons.error_outline, title: "Couldn't list Waywallen's wallpapers", message: '$e'),
            ),
          ],
          _ => [const SliverFillRemaining(child: Center(child: CircularProgressIndicator()))],
        },
      ],
    );
  }
}

class _EngineFilterBar extends ConsumerStatefulWidget {
  const _EngineFilterBar();

  @override
  ConsumerState<_EngineFilterBar> createState() => _EngineFilterBarState();
}

class _EngineFilterBarState extends ConsumerState<_EngineFilterBar> {
  late final _search = TextEditingController(text: ref.read(engineFilterProvider).text);

  void _set(EngineFilter f) => ref.read(engineFilterProvider.notifier).set(f);

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final filter = ref.watch(engineFilterProvider);
    final items = ref.watch(engineWallpapersProvider).value ?? const [];
    final counts = <String, int>{};
    for (final w in items) {
      for (final t in w.tags) {
        counts[t] = (counts[t] ?? 0) + 1;
      }
    }
    final tags = counts.keys.toList()..sort((a, b) => counts[b]!.compareTo(counts[a]!));
    final types = {for (final w in items) w.type}.toList()..sort((a, b) => a.index.compareTo(b.index));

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
              hintText: 'Search by name, tag or Workshop id',
              leading: const Icon(Icons.search),
              constraints: const BoxConstraints(minHeight: 40),
              onChanged: (text) => _set(filter.copyWith(text: text)),
            ),
          ),
          ChoiceMenuChip<EngineType?>(
            icon: Icons.category_outlined,
            tooltip: 'Type',
            value: filter.type,
            options: [null, ...types],
            labelOf: (t) => t == null ? 'Any type' : t.label,
            onSelected: (t) => _set(filter.copyWith(type: () => t)),
          ),
          if (tags.isNotEmpty)
            ChoiceMenuChip<String?>(
              icon: Icons.sell_outlined,
              tooltip: 'Tag',
              value: filter.tag,
              options: [null, ...tags.take(40)],
              labelOf: (t) => t == null ? 'Any tag' : '$t (${counts[t]})',
              onSelected: (t) => _set(filter.copyWith(tag: () => t)),
            ),
          if (!filter.isEmpty)
            TextButton(
              onPressed: () {
                _search.clear();
                ref.read(engineFilterProvider.notifier).clear();
              },
              child: const Text('Clear'),
            ),
        ],
      ),
    );
  }
}

/// A Wallpaper Engine item: click (or right-click, or the wallpaper button)
/// to choose a monitor to play it on. Marked when it goes to Waywallen, or
/// may not look as in Wallpaper Engine.
class EngineTile extends ConsumerWidget {
  const EngineTile({super.key, required this.item});

  final EngineWallpaper item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    void open() => showEngineSheet(context, item.ref, details: item);
    final route = ref.watch(engineRoutesProvider.select((r) => r.value?[item.key]));
    return Card.filled(
      clipBehavior: Clip.antiAlias,
      margin: EdgeInsets.zero,
      child: InkWell(
        onTap: open,
        onSecondaryTap: open,
        child: Stack(
          fit: StackFit.expand,
          children: [
            EnginePreview(path: item.preview, type: item.type),
            if (route != null && route.reasons.isNotEmpty)
              Positioned(
                left: 8,
                top: 8,
                right: 8,
                child: Tooltip(
                  message: engineRouteText(route).join('\n'),
                  child: switch (route.renderer) {
                    EngineRenderer.waywallen => const TileBadge(text: 'Waywallen', icon: Icons.swap_horiz),
                    EngineRenderer.builtin => const TileBadge(text: 'May look different', icon: Icons.info_outline),
                  },
                ),
              ),
            Positioned(
              left: 8,
              bottom: 8,
              right: 56,
              child: Tooltip(
                message: '${item.name} · ${item.type.label}',
                child: TileBadge(text: item.name, icon: engineTypeIcon(item.type)),
              ),
            ),
            Positioned(
              right: 4,
              bottom: 4,
              child: IconButton(
                tooltip: 'Play as wallpaper',
                style: IconButton.styleFrom(backgroundColor: Colors.black54, foregroundColor: Colors.white),
                icon: const Icon(Icons.wallpaper),
                onPressed: open,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
