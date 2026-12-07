import 'dart:io';
import 'dart:ui' as ui;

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
        Image(
          image: BrowserTimedImage(ResizeImage.resizeIfNeeded(decodeWidth, null, FileImage(File(path)))),
          fit: BoxFit.cover,
          gaplessPlayback: true,
          errorBuilder: (_, _, _) => placeholder,
        ),
      ],
    );
  }
}

/// [image], with animated GIFs timed as web browsers time them: a frame
/// asking for 10 ms or less shows for 100 ms. Some Workshop previews ask
/// for 10 ms a frame and rely on that; played as asked, they run ten times
/// too fast.
class BrowserTimedImage extends ImageProvider<BrowserTimedKey> {
  const BrowserTimedImage(this.image);

  final ImageProvider<Object> image;

  /// What browsers (Chromium and Firefox) show such a frame for.
  static const shortFrame = Duration(milliseconds: 100);

  @override
  Future<BrowserTimedKey> obtainKey(ImageConfiguration configuration) =>
      image.obtainKey(configuration).then(BrowserTimedKey.new);

  @override
  ImageStreamCompleter loadImage(BrowserTimedKey key, ImageDecoderCallback decode) {
    Future<ui.Codec> timed(ui.ImmutableBuffer buffer, {ui.TargetImageSizeCallback? getTargetSize}) async =>
        _BrowserTimedCodec(await decode(buffer, getTargetSize: getTargetSize));
    // ignore: invalid_use_of_protected_member, it's how a provider wraps another (as ResizeImage does)
    return image.loadImage(key.inner, timed);
  }

  @override
  bool operator ==(Object other) => other is BrowserTimedImage && other.image == image;

  @override
  int get hashCode => Object.hash(BrowserTimedImage, image);
}

/// [BrowserTimedImage]'s cache key: the wrapped provider's own.
@immutable
class BrowserTimedKey {
  const BrowserTimedKey(this.inner);

  final Object inner;

  @override
  bool operator ==(Object other) => other is BrowserTimedKey && other.inner == inner;

  @override
  int get hashCode => Object.hash(BrowserTimedKey, inner);
}

class _BrowserTimedCodec implements ui.Codec {
  _BrowserTimedCodec(this._codec);

  final ui.Codec _codec;

  @override
  int get frameCount => _codec.frameCount;

  @override
  int get repetitionCount => _codec.repetitionCount;

  @override
  Future<ui.FrameInfo> getNextFrame() async {
    final frame = await _codec.getNextFrame();
    if (frameCount < 2 || frame.duration > const Duration(milliseconds: 10)) return frame;
    return _Frame(BrowserTimedImage.shortFrame, frame.image);
  }

  @override
  void dispose() => _codec.dispose();
}

class _Frame implements ui.FrameInfo {
  _Frame(this.duration, this.image);

  @override
  final Duration duration;

  @override
  final ui.Image image;
}
