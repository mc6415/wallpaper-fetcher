// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_fetcher/features/engine/engine_settings.dart';

void main() {
  test("colours read as Wallpaper Engine writes them, and go back the same way", () {
    expect(engineColour('1 0 0'), const Color(0xFFFF0000));
    expect(engineColour('0.03529 0.00000 0.08627'), const Color(0xFF090016));
    expect(engineColour('#151515'), const Color(0xFF151515), reason: 'some items use hex');
    expect(engineColour(''), isNull);
    expect(engineColour('1 0'), isNull);
    expect(engineColourText(const Color(0xFFFF0000)), '1 0 0');
    expect(engineColour(engineColourText(const Color(0xFF3366CC))), const Color(0xFF3366CC));
  });
}
