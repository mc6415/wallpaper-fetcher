import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../providers.dart';
import '../../widgets/common.dart';

/// Mute and volume for all Wallpaper Engine sound, for the Engine tab's bar.
class EngineSoundControls extends ConsumerStatefulWidget {
  const EngineSoundControls({super.key});

  /// How often to look again, for changes made elsewhere (the desktop's
  /// volume control, an item starting or stopping).
  static const refreshEvery = Duration(seconds: 5);

  @override
  ConsumerState<EngineSoundControls> createState() => _EngineSoundControlsState();
}

class _EngineSoundControlsState extends ConsumerState<EngineSoundControls> {
  /// The level being dragged to, shown until the next reading.
  int? _dragging;

  /// The newest level not yet sent; sending one at a time keeps a drag from
  /// queueing up dozens.
  int? _queued;
  Future<void>? _sending;
  bool _muting = false;
  late final Timer _refresh;

  @override
  void initState() {
    super.initState();
    _refresh = Timer.periodic(EngineSoundControls.refreshEvery, (_) {
      if (_dragging == null && _sending == null && !_muting) ref.invalidate(engineSoundProvider);
      // Also switched from the command line.
      ref.invalidate(engineAudioResponseProvider);
    });
  }

  @override
  void dispose() {
    _refresh.cancel();
    super.dispose();
  }

  void _send(int percent) {
    _queued = percent;
    _sending ??= _flush();
  }

  Future<void> _flush() async {
    try {
      for (var percent = _queued; percent != null; percent = _queued) {
        _queued = null;
        await ref.read(enginePlayerProvider)!.setVolume(percent);
      }
    } on Object catch (e) {
      _queued = null;
      if (mounted) showSnack(context, "Couldn't change the volume: $e");
    } finally {
      _sending = null;
    }
  }

  Future<void> _finish(int percent) async {
    _send(percent);
    await _sending;
    if (!mounted) return;
    ref.invalidate(engineSoundProvider);
    try {
      await ref.read(engineSoundProvider.future);
    } on Object {
      // Shown by the provider's own error state.
    }
    if (mounted) setState(() => _dragging = null);
  }

  Future<void> _toggleMute(bool muted) async {
    setState(() => _muting = true);
    try {
      await ref.read(enginePlayerProvider)!.setMuted(!muted);
    } on Object catch (e) {
      if (mounted) showSnack(context, "Couldn't ${muted ? 'unmute' : 'mute'} Wallpaper Engine: $e");
    }
    if (!mounted) return;
    ref.invalidate(engineSoundProvider);
    setState(() => _muting = false);
  }

  @override
  Widget build(BuildContext context) {
    final sound = ref.watch(engineSoundProvider).value;
    if (sound == null) return const SizedBox.shrink();
    final volume = (_dragging ?? sound.volume ?? 100).clamp(0, 100);
    final theme = Theme.of(context);

    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        IconButton(
          tooltip: sound.muted ? 'Unmute Wallpaper Engine' : 'Mute Wallpaper Engine',
          onPressed: _muting ? null : () => _toggleMute(sound.muted),
          icon: Icon(switch (volume) {
            _ when sound.muted => Icons.volume_off,
            0 => Icons.volume_mute,
            < 50 => Icons.volume_down,
            _ => Icons.volume_up,
          }),
        ),
        SizedBox(
          width: 160,
          child: Slider(
            value: volume.toDouble(),
            max: 100,
            divisions: 20,
            label: '$volume%',
            semanticFormatterCallback: (v) => 'Wallpaper Engine volume ${v.round()}%',
            onChanged: (v) {
              setState(() => _dragging = v.round());
              _send(v.round());
            },
            onChangeEnd: (v) => _finish(v.round()),
          ),
        ),
        Tooltip(
          message: sound.playing
              ? 'Volume for all Wallpaper Engine items'
              : 'Nothing from Wallpaper Engine is making sound now. The next item that does starts at this volume.',
          child: SizedBox(
            width: 44,
            child: Text(
              sound.muted ? 'Muted' : '$volume%',
              style: theme.textTheme.labelLarge?.copyWith(
                color: sound.playing && !sound.muted ? null : theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Lets scenes that move with music listen to what the computer plays, or
/// not. Hidden where that can't be switched (Waywallen's scenes always do).
class EngineAudioResponseButton extends ConsumerStatefulWidget {
  const EngineAudioResponseButton({super.key});

  @override
  ConsumerState<EngineAudioResponseButton> createState() => _EngineAudioResponseButtonState();
}

class _EngineAudioResponseButtonState extends ConsumerState<EngineAudioResponseButton> {
  bool _saving = false;

  Future<void> _set(bool on) async {
    setState(() => _saving = true);
    try {
      await ref.read(enginePlayerProvider)!.setAudioResponse(on);
    } on Object catch (e) {
      if (mounted) showSnack(context, "Couldn't change that: $e");
    }
    if (!mounted) return;
    ref.invalidate(engineAudioResponseProvider);
    setState(() => _saving = false);
  }

  @override
  Widget build(BuildContext context) {
    final on = ref.watch(engineAudioResponseProvider).value;
    if (on == null) return const SizedBox.shrink();
    return IconButton(
      isSelected: on,
      tooltip: on
          ? 'Scenes that move with music listen to what this computer plays. '
                'The sound is only measured, never kept. Click to give them silence.'
          : 'Scenes that move with music get silence. Click to let them listen to what this computer plays.',
      onPressed: _saving ? null : () => _set(!on),
      icon: const Icon(Icons.music_off_outlined),
      selectedIcon: const Icon(Icons.graphic_eq),
    );
  }
}
