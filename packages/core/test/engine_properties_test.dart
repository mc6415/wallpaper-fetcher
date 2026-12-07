// Wallpaper Engine items play on Linux only (KDE Plasma so far), so these don't run elsewhere.
@TestOn('linux')
library;

import 'package:test/test.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

void main() {
  group('parseEngineProperties', () {
    test('reads each kind, in order, with the user\'s values over the author\'s', () {
      final properties = parseEngineProperties(
        {
          'speed': {'order': 2, 'text': 'Speed', 'type': 'slider', 'value': 0.5, 'min': 0, 'max': 2, 'step': 0.1, 'precision': 1},
          'schemecolor': {'order': 0, 'text': 'ui_browse_properties_scheme_color', 'type': 'color', 'value': '0 0 1'},
          'clock': {
            'order': 1,
            'text': 'ui_clock_mode',
            'type': 'combo',
            'value': '0',
            'options': [
              {'label': 'ui_24h', 'value': '0'},
              {'label': '12H', 'value': '1'},
            ],
          },
          'rain': {'order': 3, 'text': '<b>Rain</b>', 'type': 'bool', 'value': true},
          'name': {'order': 4, 'text': 'Name', 'type': 'textinput', 'value': 'me'},
          'section': {'order': 5, 'text': 'Extras', 'type': 'group'},
          'note': {'order': 6, 'text': "<hr><a href='x'>Like it?<br>Thanks!</a>", 'type': 'text'},
          'picture': {'order': 7, 'text': 'Background', 'type': 'file', 'value': ''},
          'image': {'order': 8, 'text': "<img src='x.png'>", 'type': 'text'},
          'offset': {'order': 9, 'text': 'Pos. X (&permil;) &#8211; &amp; &bogus;', 'type': 'slider', 'value': 0},
        },
        overrides: {'rain': 'false', 'speed': 1.5, 'clock': '1'},
        localization: {'ui_clock_mode': 'Clock', 'ui_24h': '24 hours'},
      );
      expect(properties.map((p) => p.key), ['schemecolor', 'clock', 'speed', 'rain', 'name', 'section', 'note', 'offset']);
      final byKey = {for (final p in properties) p.key: p};
      expect(byKey['schemecolor']!.label, 'Scheme color');
      expect(byKey['schemecolor']!.type, EnginePropertyType.color);
      expect(byKey['clock']!.label, 'Clock');
      expect(byKey['clock']!.options.map((o) => o.label), ['24 hours', '12H']);
      expect(byKey['clock']!.changed, isTrue);
      expect(byKey['speed']!.value, 1.5);
      expect(byKey['speed']!.defaultValue, 0.5);
      expect((byKey['speed']!.min, byKey['speed']!.max, byKey['speed']!.step, byKey['speed']!.decimals), (0, 2, 0.1, 1));
      expect(byKey['rain']!.label, 'Rain');
      expect(byKey['rain']!.value, isFalse);
      expect(byKey['name']!.type, EnginePropertyType.text);
      expect(byKey['section']!.settable, isFalse);
      expect(byKey['note']!.label, 'Like it?\nThanks!');
      expect(byKey['note']!.changed, isFalse);
      expect(byKey['offset']!.label, 'Pos. X (‰) – & &bogus;');
    });

    test('Waywallen\'s labels lose their style sheets', () {
      final p = parseEngineProperties({
        'c': {'text': '<style>\n  img { max-width: 100%; }\n  </style>\nScheme color', 'type': 'color', 'value': '1 1 1'},
      }).single;
      expect(p.label, 'Scheme color');
    });
  });

  group('visibleEngineProperties', () {
    List<String> shown(Map<String, Object?> values, Map<String, String> conditions) {
      final schema = <String, Object?>{
        for (final MapEntry(:key, :value) in values.entries)
          key: {'text': key, 'type': value is bool ? 'bool' : 'combo', 'value': value},
        for (final MapEntry(:key, :value) in conditions.entries)
          key: {'text': key, 'type': 'bool', 'value': true, 'condition': value},
      };
      return visibleEngineProperties(parseEngineProperties(schema)).map((p) => p.key).where(conditions.containsKey).toList();
    }

    test('hides what its condition rules out', () {
      expect(
        shown(
          {'custom': true, 'mode': '2', 'source': ''},
          {
            'a': 'custom.value == true',
            'b': 'custom.value == false',
            'c': '!custom.value',
            'd': 'mode.value == 2',
            'e': "mode.value != '2'",
            'f': "source.value == '' || source.value == 'image'",
            'g': 'custom.value && (mode.value > 1)',
            'h': 'mode.value >= 3',
            'i': 'missing.value',
            'j': 'custom.value == 1',
            'k': 'custom.value == 0',
          },
        ),
        ['a', 'd', 'f', 'g', 'j'],
      );
    });

    test('a condition it can\'t read hides nothing', () {
      expect(shown({'x': true}, {'a': 'x.value ==', 'b': 'x.value ~ 3', 'c': '(x.value'}), ['a', 'b', 'c']);
    });
  });

  test('values go to Waywallen as text', () {
    expect(engineValueText(true), 'true');
    expect(engineValueText(150.0), '150');
    expect(engineValueText(0.25), '0.25');
    expect(engineValueText('1 0 0'), '1 0 0');
  });
}
