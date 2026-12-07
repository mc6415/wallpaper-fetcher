import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../platform/files.dart';
import '../../providers.dart';
import '../../widgets/common.dart';
import 'engine_preview.dart';
import 'engine_settings.dart';
import 'workshop_controller.dart';
import 'workshop_screen.dart' show removeWorkshopDownload;

/// What to say about where an item plays: a line saying which player, then
/// any reasons.
List<String> engineRouteText(EngineRoute route) => switch (route) {
  (renderer: EngineRenderer.builtin, reasons: []) => ['Plays through the built-in player'],
  (renderer: EngineRenderer.builtin, :final reasons) => [
    'Plays through the built-in player',
    'May look different from Wallpaper Engine: ${reasons.join('; ')}',
  ],
  (renderer: EngineRenderer.waywallen, reasons: []) => ['Plays through Waywallen'],
  (renderer: EngineRenderer.waywallen, :final reasons) => [
    'Plays through Waywallen',
    "The built-in player can't draw it as Wallpaper Engine would yet: ${reasons.join('; ')}",
  ],
};

/// Shows a Wallpaper Engine item and asks which monitor to play it on.
/// [details] adds its description and tags when known.
Future<void> showEngineSheet(BuildContext context, EngineRef item, {EngineWallpaper? details}) async {
  final message = await showModalBottomSheet<String>(
    context: context,
    useRootNavigator: true,
    showDragHandle: true,
    isScrollControlled: true,
    constraints: const BoxConstraints(maxWidth: 560),
    builder: (_) => EngineSheet(item: item, details: details),
  );
  if (message != null && context.mounted) showSnack(context, message);
}

class EngineSheet extends ConsumerStatefulWidget {
  const EngineSheet({super.key, required this.item, this.details});

  final EngineRef item;
  final EngineWallpaper? details;

  @override
  ConsumerState<EngineSheet> createState() => _EngineSheetState();
}

class _EngineSheetState extends ConsumerState<EngineSheet> {
  String? _busyLabel;
  String? _error;

  Future<void> _play(String label, List<DisplayTarget> targets) async {
    setState(() {
      _busyLabel = label;
      _error = null;
    });
    try {
      await ref.read(servicesProvider).applier.applyEngine(widget.item, targets);
      ref.invalidate(engineSoundProvider);
      ref.invalidate(engineScreenRenderersProvider);
      if (mounted) {
        Navigator.of(context).pop('Playing ${widget.item.name} on ${label[0].toLowerCase()}${label.substring(1)}.');
      }
    } on Object catch (e) {
      if (mounted) {
        setState(() {
          _busyLabel = null;
          _error = '$e';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final item = widget.item;
    final details = widget.details;
    final targets = ref.watch(targetsProvider);
    final now = ref.watch(nowShowingProvider).value ?? const {};
    final size = details == null || details.width == 0 ? null : formatSize(details.width, details.height);

    return SafeArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                ClipRRect(
                  borderRadius: BorderRadius.circular(8),
                  child: SizedBox(
                    width: 192,
                    height: 108,
                    child: EnginePreview(path: item.preview, type: item.type),
                  ),
                ),
                const SizedBox(width: 16),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(item.name, style: theme.textTheme.titleLarge, maxLines: 2, overflow: TextOverflow.ellipsis),
                      const SizedBox(height: 4),
                      Text(
                        ['Wallpaper Engine ${item.type.label.toLowerCase()}', ?size].join(' · '),
                        style: theme.textTheme.bodyMedium?.copyWith(color: theme.colorScheme.onSurfaceVariant),
                      ),
                      if (details != null && details.tags.isNotEmpty) ...[
                        const SizedBox(height: 4),
                        Text(details.tags.join(', '), style: theme.textTheme.bodySmall),
                      ],
                      if (item.workshopUrl case final url?)
                        Align(
                          alignment: Alignment.centerLeft,
                          child: TextButton.icon(
                            style: TextButton.styleFrom(padding: EdgeInsets.zero, visualDensity: VisualDensity.compact),
                            onPressed: () => openWebPage(url),
                            icon: const Icon(Icons.open_in_new, size: 16),
                            label: const Text('Steam Workshop page'),
                          ),
                        ),
                    ],
                  ),
                ),
              ],
            ),
            if (details != null && details.description.isNotEmpty) ...[
              const SizedBox(height: 12),
              Text(
                details.description,
                maxLines: 4,
                overflow: TextOverflow.ellipsis,
                style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant),
              ),
            ],
            ..._route(item),
            ..._soundSwitch(item),
            const SizedBox(height: 16),
            Text('Play on', style: theme.textTheme.titleMedium),
            const SizedBox(height: 4),
            ...switch (targets) {
              AsyncValue(value: final list?) => _options([for (final t in list) if (t.surface == TargetSurface.home) t], now),
              AsyncValue(error: final e?) => [Text("Couldn't find your screens: $e")],
              _ => [const Padding(padding: EdgeInsets.all(24), child: Center(child: CircularProgressIndicator()))],
            },
            if (_busyLabel != null)
              Padding(
                padding: const EdgeInsets.only(top: 8),
                child: Text(
                  'A screen that isn\'t on Waywallen yet takes a few seconds to switch over.',
                  style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant),
                ),
              ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.only(top: 8),
                child: Text(_error!, style: TextStyle(color: theme.colorScheme.error)),
              ),
            const SizedBox(height: 8),
            EngineSettings(item: item),
            if (_downloadedByApp(details) case final id?)
              Align(
                alignment: Alignment.centerLeft,
                child: TextButton.icon(
                  onPressed: _busyLabel != null
                      ? null
                      : () async {
                          if (await removeWorkshopDownload(context, ref, id, item.name) && context.mounted) {
                            Navigator.of(context).pop();
                          }
                        },
                  icon: const Icon(Icons.delete_outline),
                  label: const Text('Remove this download'),
                ),
              ),
          ],
        ),
      ),
    );
  }

  /// The Workshop id of an item the app downloaded itself (rather than
  /// Steam), which can be removed here.
  String? _downloadedByApp(EngineWallpaper? details) {
    final dir = ref.watch(workshopDownloadsProvider)?.steamcmd.contentDir;
    final folder = details?.folder;
    if (dir == null || folder == null || details?.workshopId == null) return null;
    return folder == '$dir/${details!.workshopId}' ? details.workshopId : null;
  }

  /// Which player it plays through, and why when that's worth saying.
  List<Widget> _route(EngineRef item) {
    final route = ref.watch(engineRouteProvider(item)).value;
    if (route == null) return const [];
    final theme = Theme.of(context);
    final [title, ...why] = engineRouteText(route);
    return [
      const SizedBox(height: 12),
      Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(
            route.renderer == EngineRenderer.builtin ? Icons.memory : Icons.swap_horiz,
            size: 20,
            color: theme.colorScheme.onSurfaceVariant,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: theme.textTheme.bodyMedium),
                for (final line in why)
                  Text(line, style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant)),
              ],
            ),
          ),
        ],
      ),
    ];
  }

  /// Scenes and videos can have their own sound switched off.
  List<Widget> _soundSwitch(EngineRef item) {
    final on = ref.watch(enginePlaysSoundProvider(item)).value;
    if (on == null) return const [];
    return [
      const SizedBox(height: 8),
      SwitchListTile(
        contentPadding: EdgeInsets.zero,
        secondary: const Icon(Icons.music_note_outlined),
        title: const Text('Play its sound'),
        subtitle: const Text('Volume and mute for all Wallpaper Engine items are at the top of the Engine tab.'),
        value: on,
        onChanged: (value) async {
          try {
            await ref.read(enginePlayerProvider)!.setPlaysSound(item, value);
          } on Object catch (e) {
            if (mounted) setState(() => _error = '$e');
          }
          ref.invalidate(enginePlaysSoundProvider(item));
          ref.invalidate(engineSoundProvider);
        },
      ),
    ];
  }

  List<Widget> _options(List<DisplayTarget> screens, Map<String, NowShowing> now) {
    if (screens.isEmpty) return const [Text('No monitors found.')];

    Widget option(IconData icon, String label, List<DisplayTarget> to, {String? subtitle}) => ListTile(
      leading: Icon(icon),
      title: Text(label),
      subtitle: subtitle == null ? null : Text(subtitle),
      trailing: _busyLabel == label
          ? const SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2))
          : const Icon(Icons.chevron_right),
      enabled: _busyLabel == null,
      onTap: () => _play(label, to),
    );

    final renderers = ref.watch(engineScreenRenderersProvider).value ?? const {};
    String subtitle(DisplayTarget t) => [
      formatSize(t.width, t.height),
      if (now[t.id]?.engine == widget.item)
        switch (renderers[t.id]) {
          final r? => 'playing this now, through ${r == EngineRenderer.builtin ? 'the built-in player' : 'Waywallen'}',
          null => 'playing this now',
        },
    ].join(' · ');

    return [
      for (final s in screens) option(Icons.monitor, s.label, [s], subtitle: subtitle(s)),
      if (screens.length > 1) option(Icons.desktop_windows_outlined, 'All monitors', screens),
    ];
  }
}
