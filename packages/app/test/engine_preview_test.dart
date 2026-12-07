// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'dart:async';
import 'dart:convert';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_fetcher/features/engine/engine_preview.dart';

/// Two 1×1 frames, each asking for 10 ms (as FF7 Remake's preview does).
final _tenMs = base64.decode(
  'R0lGODlhAQABAIAAAAAAAP///yH/C05FVFNDQVBFMi4wAwEAAAAh+QQAAQAAACwAAAAAAQABAAACAkQBACH5BAABAAAALAAAAAABAAEAAAICTAEAOw==',
);

/// The same, asking for 80 ms.
final _eightyMs = base64.decode(
  'R0lGODlhAQABAIAAAAAAAP///yH/C05FVFNDQVBFMi4wAwEAAAAh+QQACAAAACwAAAAAAQABAAACAkQBACH5BAAIAAAALAAAAAABAAEAAAICTAEAOw==',
);

/// Decodes [bytes] with whatever decoder it's given, and keeps the codec.
class _Capture extends ImageProvider<_Capture> {
  _Capture(this.bytes);

  final Uint8List bytes;
  final codec = Completer<ui.Codec>();

  @override
  Future<_Capture> obtainKey(ImageConfiguration configuration) => SynchronousFuture(this);

  @override
  ImageStreamCompleter loadImage(_Capture key, ImageDecoderCallback decode) {
    codec.complete(ui.ImmutableBuffer.fromUint8List(bytes).then(decode));
    return OneFrameImageStreamCompleter(Completer<ImageInfo>().future);
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Future<List<Duration>> durations(Uint8List gif) async {
    final inner = _Capture(gif);
    final timed = BrowserTimedImage(inner);
    final key = await timed.obtainKey(ImageConfiguration.empty);
    // ignore: invalid_use_of_protected_member
    timed.loadImage(key, PaintingBinding.instance.instantiateImageCodecWithSize);
    final codec = await inner.codec.future;
    expect(codec.frameCount, 2);
    return [for (var i = 0; i < 2; i++) (await codec.getNextFrame()).duration];
  }

  test('times 10 ms GIF frames as browsers do, and leaves others alone', () async {
    expect(await durations(_tenMs), [BrowserTimedImage.shortFrame, BrowserTimedImage.shortFrame]);
    expect(await durations(_eightyMs), [const Duration(milliseconds: 80), const Duration(milliseconds: 80)]);
  });

  test('keys on the image it wraps', () {
    final a = MemoryImage(_tenMs);
    expect(BrowserTimedImage(a), BrowserTimedImage(a));
    expect(BrowserTimedImage(a), isNot(BrowserTimedImage(MemoryImage(_eightyMs))));
  });
}
