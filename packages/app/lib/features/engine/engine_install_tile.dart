import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../platform/files.dart';
import '../../widgets/common.dart';
import 'steam_sign_in.dart';
import 'workshop_controller.dart';

/// Wallpaper Engine itself, whose shared effects, shaders and textures
/// scenes use: found (in Steam, or installed by the app), installing, or
/// ready to install for an account that owns it. Shows nothing otherwise.
class WallpaperEngineInstallTile extends ConsumerWidget {
  const WallpaperEngineInstallTile({super.key});

  static const _why = "Scenes use its shared effects, shaders and textures. It's never run.";

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.watch(workshopRefreshProvider);
    final downloads = ref.watch(workshopDownloadsProvider);
    final installed = ref.watch(installedEngineProvider);
    final state = ref.watch(engineInstallProvider).value ?? EngineInstallState.idle;
    if (downloads == null || installed.isLoading) return const SizedBox.shrink();
    final theme = Theme.of(context);
    final found = installed.value;

    if (state.active) {
      final progress = state.progress;
      return ListTile(
        leading: const Icon(Icons.downloading),
        title: const Text('Installing Wallpaper Engine'),
        subtitle: Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              LinearProgressIndicator(value: progress),
              const SizedBox(height: 4),
              Text(switch (state) {
                EngineInstallState(:final note?, :final done, :final total) when total > 0 =>
                  '${_capitalised(note)}: ${formatBytes(done)} of ${formatBytes(total)}',
                EngineInstallState(:final note?) => _capitalised(note),
                _ => 'Starting',
              }),
            ],
          ),
        ),
        trailing: OutlinedButton(onPressed: downloads.stopEngineInstall, child: const Text('Stop')),
      );
    }

    if (found != null) {
      return ListTile(
        leading: Icon(Icons.check_circle, color: theme.colorScheme.primary),
        title: Text(found.byApp ? 'Wallpaper Engine installed' : 'Wallpaper Engine found'),
        subtitle: Text(
          found.byApp
              ? 'Installed by Wallpaper Fetcher in ${found.dir}. $_why'
              : 'In your Steam library, in ${found.dir}. $_why',
        ),
        trailing: found.byApp
            ? Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  TextButton(
                    onPressed: () => _install(context, ref),
                    child: const Text('Update'),
                  ),
                  const SizedBox(width: 8),
                  OutlinedButton(onPressed: () => _remove(context, ref), child: const Text('Remove')),
                ],
              )
            : null,
        onTap: canOpenFolders ? () => openFolder(found.dir) : null,
      );
    }

    // Offered only to an account that owns it.
    if (ref.watch(ownsEngineProvider).value != true) return const SizedBox.shrink();
    final failed = state.stage == EngineInstallStage.failed;
    return ListTile(
      leading: const Icon(Icons.extension_outlined),
      title: const Text('Install Wallpaper Engine'),
      subtitle: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text(
            "Your Steam account owns Wallpaper Engine, but it isn't installed here. Most scenes need its shared "
            "effects, shaders and textures to look right. This downloads it from Steam with your account (it's "
            "large); it's never run.",
          ),
          if (failed && state.error != null) ...[
            const SizedBox(height: 4),
            Text("Couldn't install it: ${state.error}", style: TextStyle(color: theme.colorScheme.error)),
          ],
        ],
      ),
      trailing: FilledButton(
        onPressed: () => _install(context, ref),
        child: Text(failed ? 'Try again' : 'Install'),
      ),
    );
  }

  static String _capitalised(String s) => s.isEmpty ? s : s[0].toUpperCase() + s.substring(1);

  static void _install(BuildContext context, WidgetRef ref) {
    final downloads = ref.read(workshopDownloadsProvider);
    if (downloads == null) return;
    downloads.installWallpaperEngine(DialogSteamPrompts(Navigator.of(context, rootNavigator: true).context));
  }

  static Future<void> _remove(BuildContext context, WidgetRef ref) async {
    final downloads = ref.read(workshopDownloadsProvider);
    if (downloads == null) return;
    final sure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Remove Wallpaper Engine?'),
        content: const Text(
          "This deletes the copy Wallpaper Fetcher installed. Scenes that use its shared effects won't look right "
          'until it is installed again.',
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(context).pop(false), child: const Text('Cancel')),
          FilledButton(onPressed: () => Navigator.of(context).pop(true), child: const Text('Remove')),
        ],
      ),
    );
    if (sure != true) return;
    try {
      await downloads.removeWallpaperEngine();
    } on Object catch (e) {
      if (context.mounted) showSnack(context, "Couldn't remove it: $e");
      return;
    }
    refreshAfterEngineChange(ref.invalidate);
  }
}
