/// A Wallpaper Engine item's own settings ("user properties"), as its author
/// made them: project.json's `general.properties`, which Waywallen also
/// gives as its schema.
library;

/// What kind of setting a property is.
enum EnginePropertyType {
  /// A number in a range (Wallpaper Engine's `slider`).
  slider,

  /// On or off (`bool`).
  toggle,

  /// A colour, `"r g b"` with each from 0 to 1 (`color`).
  color,

  /// One of [EngineProperty.options] (`combo`).
  choice,

  /// Free text (`textinput`).
  text,

  /// A heading for the settings after it (`group`).
  group,

  /// Words only, with no value (`text`).
  label,
}

/// One of a [EnginePropertyType.choice]'s options.
typedef EnginePropertyOption = ({String label, Object? value});

/// One of an item's settings, with its value now.
final class EngineProperty {
  const EngineProperty({
    required this.key,
    required this.label,
    required this.type,
    this.value,
    this.defaultValue,
    this.min = 0,
    this.max = 1,
    this.step,
    this.decimals = 0,
    this.options = const [],
    this.condition,
    this.order = 0,
  });

  /// Its name in project.json, which the wallpaper uses.
  final String key;

  /// What it's called, as plain text.
  final String label;
  final EnginePropertyType type;

  /// Now: a number for sliders, a bool for toggles, `"r g b"` for colours,
  /// one of [options]' values for choices, a string for text.
  final Object? value;

  /// The author's.
  final Object? defaultValue;

  /// For sliders.
  final double min;
  final double max;
  final double? step;
  final int decimals;

  final List<EnginePropertyOption> options;

  /// When it's shown, as Wallpaper Engine writes it (`mode.value == 2`);
  /// see [visibleEngineProperties].
  final String? condition;
  final num order;

  /// Whether it has a value to set (headings and words don't).
  bool get settable => type != EnginePropertyType.group && type != EnginePropertyType.label;

  /// Changed from the author's value.
  bool get changed => settable && !sameEngineValue(value, defaultValue);

  EngineProperty withValue(Object? newValue) => EngineProperty(
    key: key,
    label: label,
    type: type,
    value: newValue,
    defaultValue: defaultValue,
    min: min,
    max: max,
    step: step,
    decimals: decimals,
    options: options,
    condition: condition,
    order: order,
  );

  @override
  String toString() => 'EngineProperty($key, ${type.name}, $value)';
}

/// Whether two values are the same setting: `"1"` and `1`, `"true"` and
/// `true` are, and as in JavaScript `true` and `1`.
bool sameEngineValue(Object? a, Object? b) {
  if (a == b) return true;
  if (a is bool && _number(b) != null) a = a ? 1 : 0;
  if (b is bool && _number(a) != null) b = b ? 1 : 0;
  final (x, y) = (_number(a), _number(b));
  if (x != null && y != null) return x == y;
  return '$a' == '$b';
}

/// Reads [schema] (project.json's `general.properties`, or Waywallen's
/// schema), with [overrides] (the user's values) over the author's.
/// [localization] is the project's own words for `ui_...` labels
/// (`general.localization["en-us"]`). Files and folders aren't offered:
/// the app has no way to pick them for a wallpaper yet. Keys in [skip] are
/// left out.
List<EngineProperty> parseEngineProperties(
  Map<String, Object?> schema, {
  Map<String, Object?> overrides = const {},
  Map<String, Object?> localization = const {},
  Set<String> skip = const {},
}) {
  final out = <EngineProperty>[];
  for (final MapEntry(:key, value: raw) in schema.entries) {
    if (raw is! Map || skip.contains(key)) continue;
    final type = switch ('${raw['type'] ?? ''}'.toLowerCase()) {
      'slider' => EnginePropertyType.slider,
      'bool' => EnginePropertyType.toggle,
      'color' => EnginePropertyType.color,
      'combo' => EnginePropertyType.choice,
      'textinput' => EnginePropertyType.text,
      'group' => EnginePropertyType.group,
      'text' || '' => EnginePropertyType.label,
      _ => null,
    };
    if (type == null) continue;
    final label = _words(raw['text'], localization);
    if (label.isEmpty && (type == EnginePropertyType.label || type == EnginePropertyType.group)) continue;
    final defaultValue = _coerce(type, raw['value']);
    final override = overrides.containsKey(key) ? _coerce(type, overrides[key]) : null;
    final condition = raw['condition'];
    out.add(
      EngineProperty(
        key: key,
        label: label.isEmpty ? _humanize(key) : label,
        type: type,
        value: override ?? defaultValue,
        defaultValue: defaultValue,
        min: _number(raw['min']) ?? 0,
        max: _number(raw['max']) ?? 1,
        step: _number(raw['step']),
        decimals: _number(raw['precision'])?.round() ?? (raw['fraction'] == true ? 2 : 0),
        options: [
          for (final o in raw['options'] as List? ?? const [])
            if (o is Map) (label: _words(o['label'], localization), value: o['value']),
        ],
        condition: condition is String && condition.trim().isNotEmpty ? condition : null,
        order: _number(raw['order']) ?? 0,
      ),
    );
  }
  out.sort((a, b) {
    final byOrder = a.order.compareTo(b.order);
    return byOrder != 0 ? byOrder : a.key.compareTo(b.key);
  });
  return out;
}

/// Those of [all] shown with the values they have: a property whose
/// condition doesn't hold is hidden, as in Wallpaper Engine. A condition
/// that can't be read hides nothing.
List<EngineProperty> visibleEngineProperties(List<EngineProperty> all) {
  final values = {for (final p in all) p.key: p.value};
  return [
    for (final p in all)
      if (p.condition == null || _holds(p.condition!, values)) p,
  ];
}

/// [value] as Waywallen's `property set` takes it.
String engineValueText(Object? value) => switch (value) {
  null => '',
  final bool b => '$b',
  final double d when d == d.roundToDouble() && d.abs() < 1e15 => '${d.toInt()}',
  _ => '$value',
};

Object? _coerce(EnginePropertyType type, Object? raw) => switch (type) {
  EnginePropertyType.slider => _number(raw),
  EnginePropertyType.toggle => raw is bool ? raw : (raw == null ? null : '$raw'.toLowerCase() == 'true'),
  EnginePropertyType.color || EnginePropertyType.text => raw == null ? null : '$raw',
  EnginePropertyType.choice => raw,
  EnginePropertyType.group || EnginePropertyType.label => null,
};

double? _number(Object? v) => switch (v) {
  final num n => n.toDouble(),
  final String s => double.tryParse(s.trim()),
  _ => null,
};

/// A label as plain text: the project's own words for `ui_` keys, without
/// HTML.
String _words(Object? text, Map<String, Object?> localization) {
  var s = text == null ? '' : '$text';
  final local = localization[s];
  if (local is String) {
    s = local;
  } else if (s.startsWith('ui_') && !s.contains(' ')) {
    return _humanize(s);
  }
  s = s
      .replaceAll(RegExp(r'<(style|script)[^>]*>.*?</\1>', caseSensitive: false, dotAll: true), '')
      .replaceAll(RegExp(r'<br\s*/?>|</p>|<hr[^>]*>', caseSensitive: false), '\n')
      .replaceAll(RegExp(r'<[^>]*>'), '')
      .replaceAllMapped(RegExp(r'&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);'), (m) => _entity(m[1]!) ?? m[0]!);
  return s.split('\n').map((l) => l.replaceAll(RegExp(r'\s+'), ' ').trim()).where((l) => l.isNotEmpty).join('\n');
}

const _entities = {
  'nbsp': ' ', 'lt': '<', 'gt': '>', 'quot': '"', 'apos': "'", 'amp': '&',
  'permil': '‰', 'deg': '°', 'times': '×', 'middot': '·', 'hellip': '…',
  'mdash': '—', 'ndash': '–', 'laquo': '«', 'raquo': '»', 'copy': '©', 'reg': '®',
};

/// An HTML entity's text: `#39`, `#x2030` or a common name.
String? _entity(String name) {
  if (name.startsWith('#')) {
    final hex = name.startsWith('#x') || name.startsWith('#X');
    final code = int.tryParse(name.substring(hex ? 2 : 1), radix: hex ? 16 : 10);
    return code == null || code <= 0 || code > 0x10FFFF ? null : String.fromCharCode(code);
  }
  return _entities[name.toLowerCase()];
}

/// `ui_browse_properties_scheme_color` → `Scheme color`.
String _humanize(String key) {
  var s = key;
  for (final prefix in ['ui_browse_properties_', 'ui_editor_properties_', 'ui_']) {
    if (s.startsWith(prefix)) {
      s = s.substring(prefix.length);
      break;
    }
  }
  s = s.replaceAll('_', ' ').trim();
  return s.isEmpty ? key : s[0].toUpperCase() + s.substring(1);
}

// Conditions: JavaScript-like expressions over `name.value`, with literals,
// comparisons, `!`, `&&`, `||` and brackets, which is all Wallpaper Engine's
// editor writes.

bool _holds(String condition, Map<String, Object?> values) {
  try {
    final parser = _Condition(condition, values);
    final result = parser.or();
    if (!parser.done) return true;
    return _truthy(result);
  } on FormatException {
    return true;
  }
}

bool _truthy(Object? v) => switch (v) {
  null => false,
  final bool b => b,
  final num n => n != 0 && !n.isNaN,
  final String s => s.isNotEmpty,
  _ => true,
};

class _Condition {
  _Condition(this.source, this.values) : tokens = _tokens(source);

  final String source;
  final Map<String, Object?> values;
  final List<String> tokens;
  int at = 0;

  bool get done => at >= tokens.length;
  String? get next => done ? null : tokens[at];

  bool take(String t) {
    if (next == t) {
      at++;
      return true;
    }
    return false;
  }

  static List<String> _tokens(String s) {
    final out = <String>[];
    final pattern = RegExp(
      r"""\s*(===|!==|==|!=|<=|>=|&&|\|\||[()!<>]|-?\d+(?:\.\d+)?|'(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*"|[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)""",
    );
    var i = 0;
    while (i < s.length) {
      if (s.substring(i).trim().isEmpty) break;
      final m = pattern.matchAsPrefix(s, i);
      if (m == null) throw FormatException('unreadable condition', s, i);
      out.add(m.group(1)!);
      i = m.end;
    }
    return out;
  }

  Object? or() {
    var left = and();
    while (take('||')) {
      final right = and();
      left = _truthy(left) ? left : right;
    }
    return left;
  }

  Object? and() {
    var left = unary();
    while (take('&&')) {
      final right = unary();
      left = _truthy(left) ? right : left;
    }
    return left;
  }

  Object? unary() => take('!') ? !_truthy(unary()) : comparison();

  Object? comparison() {
    final left = primary();
    for (final op in ['===', '!==', '==', '!=', '<=', '>=', '<', '>']) {
      if (take(op)) {
        final right = primary();
        return switch (op) {
          '==' || '===' => sameEngineValue(left, right),
          '!=' || '!==' => !sameEngineValue(left, right),
          _ => _compare(op, left, right),
        };
      }
    }
    return left;
  }

  static bool _compare(String op, Object? a, Object? b) {
    final (x, y) = (_number(a is bool ? (a ? 1 : 0) : a), _number(b is bool ? (b ? 1 : 0) : b));
    if (x == null || y == null) return false;
    return switch (op) {
      '<' => x < y,
      '>' => x > y,
      '<=' => x <= y,
      _ => x >= y,
    };
  }

  Object? primary() {
    final t = next;
    if (t == null) throw FormatException('condition ends early', source);
    at++;
    if (t == '(') {
      final v = or();
      if (!take(')')) throw FormatException('unclosed bracket', source);
      return v;
    }
    if (t.startsWith("'") || t.startsWith('"')) return t.substring(1, t.length - 1).replaceAllMapped(RegExp(r'\\(.)'), (m) => m[1]!);
    final n = double.tryParse(t);
    if (n != null) return n;
    switch (t) {
      case 'true':
        return true;
      case 'false':
        return false;
      case 'null' || 'undefined':
        return null;
    }
    if (RegExp(r'^[A-Za-z_$]').hasMatch(t)) {
      final parts = t.split('.');
      // `name.value`, as the editor writes them; a bare name means the same.
      return values[parts.first];
    }
    throw FormatException('unexpected $t', source);
  }
}
