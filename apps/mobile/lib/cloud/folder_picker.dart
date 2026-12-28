import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../src/rust/api.dart';
import 'onedrive_account.dart';

/// Browses the folders in OneDrive. Closes with the chosen one, whose name is its path to show.
class FolderPicker extends StatefulWidget {
  const FolderPicker({super.key, required this.account});

  final OneDriveAccount account;

  @override
  State<FolderPicker> createState() => _FolderPickerState();
}

class _FolderPickerState extends State<FolderPicker> {
  /// The opened folders below the top one. The last is the one shown.
  final _path = <CloudFolder>[];
  CloudFolderContents? _contents;
  CloudError? _error;

  /// Counts the lists asked for, to drop the answer for a folder that was left meanwhile.
  int _request = 0;

  @override
  void initState() {
    super.initState();
    unawaited(_list());
  }

  Future<void> _list() async {
    final request = ++_request;
    setState(() {
      _contents = null;
      _error = null;
    });
    CloudFolderContents? contents;
    CloudError? error;
    try {
      contents = await listCloudFolder(
        id: _path.lastOrNull?.id,
        accessToken: widget.account.accessToken,
      );
    } on CloudError catch (caught) {
      error = caught;
      if (caught.signInRequired) widget.account.rejectAccessToken();
    }
    if (!mounted || request != _request) return;
    setState(() {
      _contents = contents;
      _error = error;
    });
  }

  void _open(CloudFolder folder) {
    _path.add(folder);
    unawaited(_list());
  }

  void _up() {
    _path.removeLast();
    unawaited(_list());
  }

  void _choose(CloudFolderContents contents) {
    final name = ['OneDrive', ..._path.map((folder) => folder.name)].join('/');
    Navigator.of(context).pop(CloudFolder(id: contents.id, name: name));
  }

  @override
  Widget build(BuildContext context) {
    final contents = _contents;
    return PopScope(
      // Back goes up one folder, and closes the picker at the top.
      canPop: _path.isEmpty,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) _up();
      },
      child: Scaffold(
        appBar: AppBar(
          title: Text(_path.lastOrNull?.name ?? 'OneDrive'),
          actions: [
            IconButton(
              icon: const Icon(Icons.close),
              tooltip: 'Cancel',
              onPressed: () => Navigator.of(context).pop(),
            ),
          ],
        ),
        body: SafeArea(child: _body()),
        bottomNavigationBar: SafeArea(
          minimum: const EdgeInsets.all(16),
          child: FilledButton(
            onPressed: contents == null ? null : () => _choose(contents),
            child: const Text('Use this folder'),
          ),
        ),
      ),
    );
  }

  Widget _body() {
    final error = _error;
    if (error != null) return _failure(error);
    final contents = _contents;
    if (contents == null) {
      return const Center(child: CircularProgressIndicator.adaptive());
    }
    final folders = contents.subfolders;
    if (folders.isEmpty) {
      return const Center(child: Text('No folders in here'));
    }
    return ListView.builder(
      itemCount: folders.length,
      itemBuilder: (_, index) => ListTile(
        leading: const Icon(Icons.folder_outlined),
        title: Text(folders[index].name),
        trailing: const Icon(Icons.chevron_right),
        onTap: () => _open(folders[index]),
      ),
    );
  }

  /// After a lost sign-in the user goes back to the page that has the button for it.
  Widget _failure(CloudError error) {
    final signedOut = !widget.account.signedIn;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(32),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              signedOut ? 'You need to sign in again.' : error.message,
              textAlign: TextAlign.center,
            ),
            const SizedBox(height: 16),
            OutlinedButton(
              onPressed: signedOut
                  ? () => Navigator.of(context).pop()
                  : () => unawaited(_list()),
              child: Text(signedOut ? 'Back' : 'Try again'),
            ),
          ],
        ),
      ),
    );
  }
}
