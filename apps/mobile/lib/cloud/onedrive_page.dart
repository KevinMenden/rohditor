import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';
import 'folder_picker.dart';
import 'onedrive_account.dart';

/// Signing in to OneDrive and out again, and choosing the folder that holds the photos.
class OneDrivePage extends StatefulWidget {
  const OneDrivePage({super.key, required this.account});

  final OneDriveAccount account;

  @override
  State<OneDrivePage> createState() => _OneDrivePageState();
}

class _OneDrivePageState extends State<OneDrivePage> {
  /// Whether the browser is open for the sign-in.
  bool _signingIn = false;
  String? _error;

  Future<void> _signIn() async {
    setState(() {
      _signingIn = true;
      _error = null;
    });
    var signedIn = false;
    String? error;
    try {
      signedIn = await widget.account.signIn();
    } catch (caught) {
      error = '$caught';
    }
    if (!mounted) return;
    setState(() {
      _signingIn = false;
      _error = error;
    });
    if (signedIn && widget.account.folder == null) await _chooseFolder();
  }

  Future<void> _chooseFolder() async {
    final folder = await Navigator.of(context).push(
      MaterialPageRoute<CloudFolder>(
        builder: (_) => FolderPicker(account: widget.account),
      ),
    );
    if (folder != null) await widget.account.chooseFolder(folder);
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('OneDrive')),
      body: SafeArea(
        child: ListenableBuilder(
          listenable: widget.account,
          builder: (_, _) => _body(),
        ),
      ),
    );
  }

  Widget _body() {
    final account = widget.account;
    if (!account.loaded || _signingIn) {
      return const Center(child: CircularProgressIndicator());
    }
    final error = _error;
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        const Text(
          'Sign in to your personal Microsoft account and choose the folder that holds your '
          'photos. Rohditor cannot sync them yet.',
        ),
        const SizedBox(height: 16),
        if (error != null) ...[
          Text(
            error,
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
          const SizedBox(height: 16),
        ],
        if (account.signedIn) ...[
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.folder_outlined),
            title: const Text('Photo folder'),
            subtitle: Text(account.folder?.name ?? 'None chosen'),
            trailing: const Icon(Icons.chevron_right),
            onTap: () => unawaited(_chooseFolder()),
          ),
          const SizedBox(height: 16),
          OutlinedButton(
            onPressed: () => unawaited(account.signOut()),
            child: const Text('Sign out'),
          ),
        ] else
          FilledButton(
            onPressed: () => unawaited(_signIn()),
            child: const Text('Sign in'),
          ),
      ],
    );
  }
}
