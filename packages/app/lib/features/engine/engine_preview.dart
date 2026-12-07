import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

IconData engineTypeIcon(EngineType type) => switch (type) {
  EngineType.scene => Icons.layers_outlined,
  EngineType.video => Icons.movie_outlined,
  EngineType.web => Icons.language,
  EngineType.other => Icons.animation,
};

/// A Wallpaper Engine item's preview (often an animated GIF, which plays).
class EnginePreview extends StatelessWidget {
  const EnginePreview({super.key, required this.path, this.type = EngineType.other, this.decodeWidth = 480});

  final String? path;
  final EngineType type;

  /// Previews are decoded at this width to keep memory down in the grid.
  final int decodeWidth;

  @override
  Widget build(BuildContext context) {
    final placeholder = ColoredBox(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: Center(child: Icon(engineTypeIcon(type))),
    );
    final path = this.path;
    if (path == null) return placeholder;
    return Stack(
      fit: StackFit.expand,
      children: [
        placeholder,
        Image.file(
          File(path),
          fit: BoxFit.cover,
          cacheWidth: decodeWidth,
          gaplessPlayback: true,
          errorBuilder: (_, _, _) => placeholder,
        ),
      ],
    );
  }
}
