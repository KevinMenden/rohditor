import 'dart:async';

import 'package:material_ui/material_ui.dart';

import 'photo_sync.dart';
import 'sync_text.dart';

/// The choices for the space that smart previews may take, in megabytes.
const _cacheChoices = [500, 1000, 2000, 5000, 10000, 20000];

/// How the sync is going, and its settings, for the OneDrive page.
class SyncSection extends StatelessWidget {
  const SyncSection({super.key, required this.sync});

  final PhotoSync sync;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: sync,
      builder: (context, _) => Column(
        children: [
          _status(context),
          for (final skipped in sync.skipped)
            ListTile(
              contentPadding: EdgeInsets.zero,
              leading: const Icon(Icons.warning_amber),
              title: Text(skipped.name),
              subtitle: Text(skippedText(skipped)),
            ),
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.sd_storage_outlined),
            title: const Text('Space for photos'),
            subtitle: const Text('Photos beyond it are not downloaded'),
            trailing: DropdownButton<int>(
              value: sync.cacheMegabytes,
              onChanged: (megabytes) {
                if (megabytes != null) {
                  unawaited(sync.setCacheMegabytes(megabytes));
                }
              },
              items: [
                for (final megabytes in _cacheChoices)
                  DropdownMenuItem(
                    value: megabytes,
                    child: Text(_size(megabytes)),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _status(BuildContext context) {
    final error = sync.error;
    return ListTile(
      contentPadding: EdgeInsets.zero,
      leading: Icon(error == null ? Icons.sync : Icons.sync_problem),
      title: Text(syncText(context, sync)),
      subtitle: error == null
          ? Text(backgroundSyncText(sync.backgroundSyncs.length))
          : Text(
              '$error\n${lastSyncText(context, sync.status?.lastSuccess)}',
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
      trailing: TextButton(
        onPressed: sync.syncing ? null : () => unawaited(sync.sync()),
        child: const Text('Sync now'),
      ),
    );
  }
}

String _size(int megabytes) =>
    megabytes < 1000 ? '$megabytes MB' : '${megabytes ~/ 1000} GB';
