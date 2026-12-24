import 'dart:async';
import 'dart:isolate';
import 'dart:ui';

import 'package:flutter/foundation.dart';
import 'package:workmanager/workmanager.dart';

import '../src/rust/frb_generated.dart';
import 'onedrive_account.dart';
import 'photo_sync.dart';

/// The names under which the isolates of one process find each other. The app's takes ports, to
/// which it answers twice: that it is there, and whether the sync worked. The worker's takes
/// anything, and stops.
const appPortName = 'rohditor-app-sync';
const workerPortName = 'rohditor-background-sync';

/// Where Android starts the background work.
@pragma('vm:entry-point')
void backgroundSyncMain() {
  DartPluginRegistrant.ensureInitialized();
  final worker = SyncWorker(
    open: () async {
      await RustLib.init();
      final account = OneDriveAccount();
      final sync = PhotoSync(
        account: account,
        root: await syncRoot(),
        // Only a cloud folder is synced.
        localFolder: '',
      );
      return (account, sync);
    },
  );
  Workmanager().executeTask(
    (_, _) => worker.run(),
    onTaskStopped: (_, _) => worker.stop(),
  );
}

/// One sync in the background, in an isolate that lives only for it.
class SyncWorker {
  SyncWorker({
    required this._open,
    this._appTimeout = const Duration(seconds: 5),
  });

  /// Prepares the account, not loaded yet, and its sync.
  final Future<(OneDriveAccount, PhotoSync)> Function() _open;

  /// How long the app may take to say that it is there.
  final Duration _appTimeout;
  final _stops = ReceivePort();
  PhotoSync? _sync;
  bool _stopped = false;

  /// Returns whether it is done; if not, Android tries again later.
  Future<bool> run() async {
    // There may be one of the other kind. This one does the rest of its work.
    stopWorker();
    replacePort(workerPortName, _stops.sendPort);
    _stops.listen((_) => unawaited(stop()));
    try {
      return await _askApp() ?? await _syncHere();
    } catch (error) {
      debugPrint('background sync: $error');
      return false;
    } finally {
      removePort(workerPortName, _stops.sendPort);
      _stops.close();
    }
  }

  /// Stop before the next file. Ends when nothing runs any more.
  Future<void> stop() async {
    _stopped = true;
    final sync = _sync;
    _sync = null;
    final settled = sync?.settled();
    sync?.dispose();
    await settled;
  }

  /// Let the app sync, if it is there: null if not.
  Future<bool?> _askApp() async {
    final app = IsolateNameServer.lookupPortByName(appPortName);
    if (app == null) return null;
    final port = ReceivePort();
    final answers = StreamIterator(port);
    try {
      app.send(port.sendPort);
      // Android may have closed the app and kept the process, and with it the name.
      final isThere = await answers.moveNext().timeout(
        _appTimeout,
        onTimeout: () => false,
      );
      if (!isThere) return null;
      await answers.moveNext();
      return answers.current as bool;
    } finally {
      port.close();
    }
  }

  Future<bool> _syncHere() async {
    if (_stopped) return true;
    final (account, sync) = await _open();
    _sync = sync;
    if (_stopped) {
      await stop();
      return true;
    }
    // The sync starts by itself once the folder is known.
    await account.load();
    await sync.settled();
    final done = _stopped || sync.error == null;
    await stop();
    return done;
  }
}

/// Tell a worker that may be running to stop.
void stopWorker() =>
    IsolateNameServer.lookupPortByName(workerPortName)?.send(null);

/// Give [port] the [name], which an isolate that is gone may still have.
void replacePort(String name, SendPort port) {
  IsolateNameServer.removePortNameMapping(name);
  IsolateNameServer.registerPortWithName(port, name);
}

/// Take the [name] away from [port], unless another one has it by now.
void removePort(String name, SendPort port) {
  if (IsolateNameServer.lookupPortByName(name) == port) {
    IsolateNameServer.removePortNameMapping(name);
  }
}
