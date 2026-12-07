import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';
import 'package:wallpaper_core/wallpaper_core.dart';

import '../../widgets/common.dart';
import 'workshop_controller.dart';

/// Whether there's a Steam account to download with, signing in first if
/// there isn't.
Future<bool> ensureSteamAccount(BuildContext context, WidgetRef ref) async {
  if (await ref.read(steamAccountProvider.future) != null) return true;
  if (!context.mounted) return false;
  return await showSteamSignIn(context) ?? false;
}

Future<bool?> showSteamSignIn(BuildContext context) => showDialog<bool>(
  context: context,
  useRootNavigator: true,
  barrierDismissible: false,
  builder: (_) => const SteamSignInDialog(),
);

/// Asks for a Steam Guard code: from the email Steam sent, or the Steam
/// Mobile app's authenticator. Null if cancelled.
Future<String?> askSteamGuardCode(BuildContext context, {required bool email}) => showDialog<String>(
  context: context,
  useRootNavigator: true,
  barrierDismissible: false,
  builder: (_) => _TextDialog(
    title: 'Steam Guard code',
    message: email
        ? 'Steam has emailed you a code. Enter it here to finish signing in.'
        : 'Enter the code the Steam Mobile app shows (Steam Guard).',
    label: 'Code',
    action: 'Continue',
  ),
);

/// Signing in to Steam, for Workshop downloads.
class SteamSignInDialog extends ConsumerStatefulWidget {
  const SteamSignInDialog({super.key});

  @override
  ConsumerState<SteamSignInDialog> createState() => _SteamSignInDialogState();
}

class _SteamSignInDialogState extends ConsumerState<SteamSignInDialog> implements SteamLoginPrompts {
  final _account = TextEditingController();
  final _password = TextEditingController();
  final _code = TextEditingController();
  bool _busy = false;
  bool _phone = false;
  bool _passwordGiven = false;
  String? _note;
  String? _error;

  @override
  void dispose() {
    _account.dispose();
    _password.dispose();
    _code.dispose();
    super.dispose();
  }

  bool get _ready => _account.text.trim().isNotEmpty && _password.text.isNotEmpty && !_busy;

  Future<void> _signIn() async {
    final downloads = ref.read(workshopDownloadsProvider);
    if (downloads == null || !_ready) return;
    setState(() {
      _busy = true;
      _error = null;
      _phone = false;
      _passwordGiven = false;
      _note = 'Starting';
    });
    try {
      await downloads.signIn(_account.text.trim(), this, code: _code.text.trim(), note: (note) {
        if (mounted) setState(() => _note = note);
      });
      ref.invalidate(steamAccountProvider);
      if (mounted) Navigator.of(context).pop(true);
    } on Object catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _note = null;
          _phone = false;
          _error = switch (e) {
            SteamLoginException(cancelled: true) => null,
            SteamLoginException(:final message) => message,
            _ => '$e',
          };
        });
      }
    }
  }

  // SteamCMD's questions while signing in.

  @override
  Future<String?> password() async {
    // Asked once per attempt; a second ask means it wasn't taken.
    if (_passwordGiven) return null;
    _passwordGiven = true;
    return _password.text;
  }

  @override
  Future<String?> guardCode({required bool email}) async {
    if (!mounted) return null;
    setState(() => _note = 'Waiting for the Steam Guard code');
    final code = await askSteamGuardCode(context, email: email);
    if (mounted) setState(() => _note = 'Signing in to Steam');
    return code;
  }

  @override
  void confirmOnPhone() {
    if (mounted) setState(() => _phone = true);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodySmall?.copyWith(color: theme.colorScheme.onSurfaceVariant);
    return AlertDialog(
      title: const Text('Sign in to Steam'),
      content: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 420),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            const Text(
              'Workshop items download with your own Steam account, which needs to own Wallpaper Engine.',
            ),
            const SizedBox(height: 16),
            TextField(
              controller: _account,
              enabled: !_busy,
              autofocus: true,
              autofillHints: const [AutofillHints.username],
              decoration: const InputDecoration(labelText: 'Steam account name', border: OutlineInputBorder()),
              onChanged: (_) => setState(() {}),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _password,
              enabled: !_busy,
              obscureText: true,
              autofillHints: const [AutofillHints.password],
              decoration: const InputDecoration(labelText: 'Password', border: OutlineInputBorder()),
              onChanged: (_) => setState(() {}),
              onSubmitted: (_) => _signIn(),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _code,
              enabled: !_busy,
              autocorrect: false,
              textCapitalization: TextCapitalization.characters,
              decoration: const InputDecoration(
                labelText: 'Steam Guard code (optional)',
                helperText: "From the Steam Mobile app's Steam Guard screen. Leave it empty to approve the sign-in "
                    'on your phone instead.',
                helperMaxLines: 3,
                border: OutlineInputBorder(),
              ),
              onSubmitted: (_) => _signIn(),
            ),
            const SizedBox(height: 12),
            Text(
              "Your password goes only to SteamCMD, Valve's own Steam tool, which the app runs on this computer. "
              "Wallpaper Fetcher doesn't keep it: SteamCMD remembers the sign-in itself. The first time, the app "
              'downloads SteamCMD from Valve (about 200 MB once set up).',
              style: muted,
            ),
            if (_phone) ...[
              const SizedBox(height: 16),
              Row(
                children: [
                  Icon(Icons.phone_android, color: theme.colorScheme.primary),
                  const SizedBox(width: 12),
                  const Expanded(
                    child: Text(
                      'Approve the sign-in in the Steam Mobile app on your phone within about a minute. '
                      "If no request shows up there, press Stop and type the code from the app's Steam Guard "
                      'screen instead.',
                    ),
                  ),
                ],
              ),
            ],
            if (_busy && _note != null) ...[
              const SizedBox(height: 16),
              Row(
                children: [
                  const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)),
                  const SizedBox(width: 12),
                  Expanded(child: Text(_note!)),
                ],
              ),
            ],
            if (_error != null) ...[
              const SizedBox(height: 16),
              Text(_error!, style: TextStyle(color: theme.colorScheme.error)),
            ],
          ],
        ),
      ),
      actions: [
        if (_busy)
          TextButton(onPressed: () => ref.read(workshopDownloadsProvider)?.stopSignIn(), child: const Text('Stop'))
        else
          TextButton(onPressed: () => Navigator.of(context).pop(false), child: const Text('Cancel')),
        FilledButton(onPressed: _ready ? _signIn : null, child: const Text('Sign in')),
      ],
    );
  }
}

/// SteamCMD's questions during downloads, for when its saved sign-in has
/// run out: asked in dialogs over [context] (the root navigator's, so it
/// outlives the screen that started the download).
class DialogSteamPrompts implements SteamLoginPrompts {
  DialogSteamPrompts(this.context);

  final BuildContext context;

  @override
  Future<String?> password() async {
    if (!context.mounted) return null;
    return showDialog<String>(
      context: context,
      barrierDismissible: false,
      builder: (_) => const _TextDialog(
        title: 'Sign in to Steam again',
        message: "Steam's saved sign-in has run out. Enter your password to carry on downloading.",
        label: 'Password',
        action: 'Sign in',
        obscure: true,
      ),
    );
  }

  @override
  Future<String?> guardCode({required bool email}) async =>
      context.mounted ? askSteamGuardCode(context, email: email) : null;

  @override
  void confirmOnPhone() {
    if (context.mounted) showSnack(context, 'Approve the Steam sign-in in the Steam Mobile app on your phone.');
  }
}

class _TextDialog extends StatefulWidget {
  const _TextDialog({
    required this.title,
    required this.message,
    required this.label,
    required this.action,
    this.obscure = false,
  });

  final String title;
  final String message;
  final String label;
  final String action;
  final bool obscure;

  @override
  State<_TextDialog> createState() => _TextDialogState();
}

class _TextDialogState extends State<_TextDialog> {
  final _text = TextEditingController();

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _done() {
    if (_text.text.trim().isNotEmpty) Navigator.of(context).pop(widget.obscure ? _text.text : _text.text.trim());
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: Text(widget.title),
    content: ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 420),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(widget.message),
          const SizedBox(height: 16),
          TextField(
            controller: _text,
            autofocus: true,
            obscureText: widget.obscure,
            decoration: InputDecoration(labelText: widget.label, border: const OutlineInputBorder()),
            onChanged: (_) => setState(() {}),
            onSubmitted: (_) => _done(),
          ),
        ],
      ),
    ),
    actions: [
      TextButton(onPressed: () => Navigator.of(context).pop(), child: const Text('Cancel')),
      FilledButton(onPressed: _text.text.trim().isEmpty ? null : _done, child: Text(widget.action)),
    ],
  );
}
