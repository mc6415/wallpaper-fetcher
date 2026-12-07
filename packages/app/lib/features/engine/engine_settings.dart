import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../providers.dart';
import '../../widgets/common.dart';

/// An item's own settings (Wallpaper Engine's user properties), for its
/// sheet: collapsed until opened, and absent when it has none.
class EngineSettings extends ConsumerStatefulWidget {
  const EngineSettings({super.key, required this.item});

  final EngineRef item;

  @override
  ConsumerState<EngineSettings> createState() => _EngineSettingsState();
}

class _EngineSettingsState extends ConsumerState<EngineSettings> {
  /// Values chosen but not read back yet (a slider being dragged, a change
  /// on its way), shown meanwhile.
  final _pending = <String, Object?>{};
  bool _saving = false;

  /// Sets [values] by key; null puts one back to its author's value.
  Future<void> _setAll(List<EngineProperty> properties, Map<String, Object?> values) async {
    final authors = {for (final p in properties) p.key: p.defaultValue};
    setState(() {
      for (final MapEntry(:key, :value) in values.entries) {
        _pending[key] = value ?? authors[key];
      }
      _saving = true;
    });
    try {
      await ref.read(enginePlayerProvider)!.setProperties(widget.item, values);
    } on Object catch (e) {
      if (mounted) showSnack(context, "Couldn't change that: $e");
    }
    ref.invalidate(enginePropertiesProvider(widget.item));
    try {
      await ref.read(enginePropertiesProvider(widget.item).future);
    } on Object {
      // Shown by the provider's error state.
    }
    if (mounted) {
      setState(() {
        values.keys.forEach(_pending.remove);
        _saving = false;
      });
    }
  }

  Future<void> _set(EngineProperty p, Object? value) => _setAll([p], {p.key: value});

  /// All back to their author's values in one go, so a scene on screen
  /// restarts once.
  Future<void> _resetAll(List<EngineProperty> properties) =>
      _setAll(properties, {for (final p in properties.where((p) => p.changed)) p.key: null});

  @override
  Widget build(BuildContext context) {
    final loaded = ref.watch(enginePropertiesProvider(widget.item)).value;
    if (loaded == null || !loaded.any((p) => p.settable)) return const SizedBox.shrink();
    final all = [for (final p in loaded) _pending.containsKey(p.key) ? p.withValue(_pending[p.key]) : p];
    final shown = visibleEngineProperties(all);
    final changed = all.where((p) => p.changed).length;
    final theme = Theme.of(context);

    return ExpansionTile(
      tilePadding: EdgeInsets.zero,
      childrenPadding: EdgeInsets.zero,
      leading: const Icon(Icons.tune),
      title: const Text('Settings'),
      subtitle: Text(
        changed == 0 ? "As its author made it" : '$changed changed',
        style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant),
      ),
      children: [
        for (final p in shown) _control(context, p),
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  'Used now on screens showing it, and whenever it plays.',
                  style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant),
                ),
              ),
              TextButton(
                onPressed: changed == 0 || _saving ? null : () => _resetAll(all),
                child: const Text('Reset all'),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget? _reset(EngineProperty p) => p.changed
      ? IconButton(
          tooltip: 'Back to its author\'s setting',
          icon: const Icon(Icons.restart_alt),
          onPressed: _saving ? null : () => _set(p, null),
        )
      : null;

  Widget _control(BuildContext context, EngineProperty p) {
    final theme = Theme.of(context);
    switch (p.type) {
      case EnginePropertyType.group:
        return Padding(
          padding: const EdgeInsets.only(top: 12, bottom: 4),
          child: Text(p.label, style: theme.textTheme.titleSmall),
        );
      case EnginePropertyType.label:
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Text(
            p.label,
            style: theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant),
          ),
        );
      case EnginePropertyType.toggle:
        return SwitchListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(p.label),
          secondary: _reset(p),
          value: p.value == true,
          onChanged: _saving ? null : (v) => _set(p, v),
        );
      case EnginePropertyType.slider:
        // A project with its range the wrong way round still gets a slider.
        final (min, max) = p.min <= p.max ? (p.min, p.max) : (p.max, p.min);
        final value = ((p.value as num?)?.toDouble() ?? min).clamp(min, max);
        final step = p.step;
        final divisions = step != null && step > 0 ? ((max - min) / step).round() : null;
        final text = value.toStringAsFixed(p.decimals);
        return ListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(p.label),
          trailing: _reset(p),
          subtitle: Row(
            children: [
              Expanded(
                child: Slider(
                  value: value,
                  min: min,
                  max: max == min ? min + 1 : max,
                  divisions: divisions != null && divisions > 0 && divisions <= 1000 ? divisions : null,
                  label: text,
                  semanticFormatterCallback: (v) => '${p.label} ${v.toStringAsFixed(p.decimals)}',
                  onChanged: _saving ? null : (v) => setState(() => _pending[p.key] = v),
                  onChangeEnd: (v) => _set(p, v),
                ),
              ),
              SizedBox(width: 48, child: Text(text, textAlign: TextAlign.end)),
            ],
          ),
        );
      case EnginePropertyType.choice:
        final index = p.options.indexWhere((o) => sameEngineValue(o.value, p.value));
        return ListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(p.label),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              DropdownButton<int>(
                value: index < 0 ? null : index,
                hint: Text('${p.value ?? ''}'),
                onChanged: _saving ? null : (i) => i == null ? null : _set(p, p.options[i].value),
                items: [
                  for (final (i, o) in p.options.indexed)
                    DropdownMenuItem(value: i, child: Text(o.label.isEmpty ? '${o.value}' : o.label)),
                ],
              ),
              ?_reset(p),
            ],
          ),
        );
      case EnginePropertyType.color:
        final colour = engineColour(p.value) ?? Colors.black;
        return ListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(p.label),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Tooltip(
                message: 'Change ${p.label.toLowerCase()}',
                child: InkWell(
                  customBorder: const CircleBorder(),
                  onTap: _saving
                      ? null
                      : () async {
                          final picked = await pickEngineColour(context, p.label, colour);
                          if (picked != null) await _set(p, engineColourText(picked));
                        },
                  child: Container(
                    width: 32,
                    height: 32,
                    decoration: BoxDecoration(
                      color: colour,
                      shape: BoxShape.circle,
                      border: Border.all(color: theme.colorScheme.outline),
                    ),
                  ),
                ),
              ),
              ?_reset(p),
            ],
          ),
        );
      case EnginePropertyType.text:
        return ListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(p.label),
          trailing: _reset(p),
          subtitle: TextFormField(
            key: ValueKey('${p.key}=${p.value}'),
            initialValue: '${p.value ?? ''}',
            enabled: !_saving,
            decoration: const InputDecoration(isDense: true, helperText: 'Press Enter to use it'),
            onFieldSubmitted: (v) => _set(p, v),
          ),
        );
    }
  }
}

/// `"r g b"` (each 0–1, as Wallpaper Engine keeps colours) as a colour.
/// A few items give `#rrggbb` instead.
Color? engineColour(Object? value) {
  final hex = RegExp(r'^#([0-9a-fA-F]{6})$').firstMatch('${value ?? ''}'.trim());
  if (hex != null) return Color(0xFF000000 | int.parse(hex[1]!, radix: 16));
  final parts = '${value ?? ''}'.trim().split(RegExp(r'[\s,]+')).map(double.tryParse).toList();
  if (parts.length < 3 || parts.take(3).any((v) => v == null)) return null;
  int channel(double v) => (v.clamp(0, 1) * 255).round();
  return Color.fromARGB(255, channel(parts[0]!), channel(parts[1]!), channel(parts[2]!));
}

/// A colour as Wallpaper Engine keeps it: `"r g b"`, each 0–1.
String engineColourText(Color c) {
  String channel(double v) => (v.clamp(0, 1)).toStringAsFixed(3).replaceFirst(RegExp(r'\.?0+$'), '');
  return '${channel(c.r)} ${channel(c.g)} ${channel(c.b)}';
}

/// Asks for a colour: a few to pick from, or a hex code.
Future<Color?> pickEngineColour(BuildContext context, String label, Color current) {
  return showDialog<Color>(
    context: context,
    builder: (context) => _ColourDialog(label: label, current: current),
  );
}

class _ColourDialog extends StatefulWidget {
  const _ColourDialog({required this.label, required this.current});

  final String label;
  final Color current;

  @override
  State<_ColourDialog> createState() => _ColourDialogState();
}

class _ColourDialogState extends State<_ColourDialog> {
  static const _swatches = [
    Color(0xFFFFFFFF), Color(0xFF9E9E9E), Color(0xFF424242), Color(0xFF000000),
    Color(0xFFF44336), Color(0xFFFF9800), Color(0xFFFFEB3B), Color(0xFF8BC34A),
    Color(0xFF4CAF50), Color(0xFF009688), Color(0xFF00BCD4), Color(0xFF2196F3),
    Color(0xFF3F51B5), Color(0xFF673AB7), Color(0xFF9C27B0), Color(0xFFE91E63),
  ];

  late Color _colour = widget.current;
  late final _hex = TextEditingController(text: _toHex(widget.current));

  static String _toHex(Color c) => '#${(c.toARGB32() & 0xFFFFFF).toRadixString(16).padLeft(6, '0').toUpperCase()}';

  static Color? _fromHex(String text) {
    final s = text.trim().replaceFirst('#', '');
    if (!RegExp(r'^[0-9a-fA-F]{6}$').hasMatch(s)) return null;
    return Color(0xFF000000 | int.parse(s, radix: 16));
  }

  void _pick(Color c) => setState(() {
    _colour = c;
    _hex.text = _toHex(c);
  });

  @override
  void dispose() {
    _hex.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return AlertDialog(
      title: Text(widget.label),
      content: SizedBox(
        width: 288,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                for (final c in _swatches)
                  InkWell(
                    customBorder: const CircleBorder(),
                    onTap: () => _pick(c),
                    child: Container(
                      width: 28,
                      height: 28,
                      decoration: BoxDecoration(
                        color: c,
                        shape: BoxShape.circle,
                        border: Border.all(
                          color: c == _colour ? theme.colorScheme.primary : theme.colorScheme.outline,
                          width: c == _colour ? 3 : 1,
                        ),
                      ),
                    ),
                  ),
              ],
            ),
            const SizedBox(height: 16),
            Row(
              children: [
                Container(
                  width: 40,
                  height: 40,
                  decoration: BoxDecoration(
                    color: _colour,
                    borderRadius: BorderRadius.circular(8),
                    border: Border.all(color: theme.colorScheme.outline),
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: TextField(
                    controller: _hex,
                    decoration: const InputDecoration(labelText: 'Hex code', isDense: true),
                    inputFormatters: [FilteringTextInputFormatter.allow(RegExp(r'[#0-9a-fA-F]')), LengthLimitingTextInputFormatter(7)],
                    onChanged: (text) {
                      final c = _fromHex(text);
                      if (c != null) setState(() => _colour = c);
                    },
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(onPressed: () => Navigator.pop(context, _colour), child: const Text('Use it')),
      ],
    );
  }
}
