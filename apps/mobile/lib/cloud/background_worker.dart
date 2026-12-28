import 'dart:async';
import 'dart:io';
import 'dart:isolate';
import 'dart:ui';

import 'package:flutter/foundation.dart';
import 'package:workmanager/workmanager.dart';

import '../src/rust/frb_generated.dart';
import 'background_log.dart';
import 'onedrive_account.dart';
import 'photo_sync.dart';

/// The name of the sync every few hours. iOS knows it from `ios/Runner/Info.plist` and
/// `ios/Runner/AppDelegate.swift`, and wants it to look like this.
const regularSyncName = 'io.github.kevinmenden.rohditor.regular-sync';

/// iOS ends background work after about 30 seconds, and may then end the app. This leaves the rest
/// to finish the current file. The next sync goes on from there.
///
/// A sync that the app does for the worker is not cancelled, only no longer waited for: iOS suspends
/// it with the app, which syncs again as soon as it is opened.
const _iosTimeLimit = Duration(seconds: 20);

/// The names under which the isolates of one process find each other. The app's takes ports, to
/// which it sends null every [appSignal] while it syncs, and then whether that worked. The worker's
/// takes anything, and stops.
const appPortName = 'rohditor-app-sync';
const workerPortName = 'rohditor-background-sync';
const appSignal = Duration(seconds: 1);

/// Where Android and iOS start the background work: in an isolate that lives only for it, but iOS
/// does what follows leaving the app in the app's own isolate, each time again.
@pragma('vm:entry-point')
void backgroundSyncMain() {
  DartPluginRegistrant.ensureInitialized();
  SyncWorker? worker;
  Workmanager().executeTask((task, _) async {
    if (task == regularSyncName) {
      BackgroundLog(await syncRoot()).add(DateTime.now());
    }
    final current = worker = SyncWorker(
      open: _openSync,
      timeLimit: Platform.isIOS ? _iosTimeLimit : null,
    );
    return current.run();
  }, onTaskStopped: (_, _) async => worker?.stop());
}

Future<(OneDriveAccount, PhotoSync)> _openSync() async {
  await RustLib.init();
  final account = OneDriveAccount();
  final sync = PhotoSync(
    account: account,
    root: await syncRoot(),
    // Only a cloud folder is synced.
    localFolder: '',
  );
  return (account, sync);
}

/// One sync in the background. Each needs a new one of these.
class SyncWorker {
  SyncWorker({
    required this._open,
    this._appTimeout = const Duration(seconds: 5),
    this._timeLimit,
  });

  /// Prepares the account, not loaded yet, and its sync.
  final Future<(OneDriveAccount, PhotoSync)> Function() _open;

  /// How long the app may be silent before it counts as gone.
  final Duration _appTimeout;

  /// After this it stops by itself, if there is a limit.
  final Duration? _timeLimit;
  final _stops = ReceivePort();
  PhotoSync? _sync;

  /// Where the app answers.
  ReceivePort? _answers;
  bool _stopped = false;

  /// Returns whether it is done; if not, Android tries again later. iOS does not.
  Future<bool> run() async {
    // There may be one of the other kind. This one does the rest of its work.
    stopWorker();
    replacePort(workerPortName, _stops.sendPort);
    _stops.listen((_) => unawaited(stop()));
    final limit = _timeLimit;
    final timer = limit == null ? null : Timer(limit, () => unawaited(stop()));
    try {
      return await _askApp() ?? await _syncHere();
    } catch (error) {
      debugPrint('background sync: $error');
      return false;
    } finally {
      timer?.cancel();
      removePort(workerPortName, _stops.sendPort);
      _stops.close();
    }
  }

  /// Stop before the next file. Ends when nothing runs any more.
  Future<void> stop() async {
    _stopped = true;
    _answers?.close();
    final sync = _sync;
    _sync = null;
    final settled = sync?.settled();
    sync?.dispose();
    await settled;
  }

  /// Let the app sync, if it is there: null if not, or not until the end.
  Future<bool?> _askApp() async {
    final app = IsolateNameServer.lookupPortByName(appPortName);
    if (app == null) return null;
    final port = _answers = ReceivePort();
    final answers = StreamIterator(port);
    try {
      app.send(port.sendPort);
      // The phone can close the app at any time and keep the process, and with it the name.
      while (await answers.moveNext().timeout(
        _appTimeout,
        onTimeout: () => false,
      )) {
        final answer = answers.current;
        if (answer is bool) return answer;
      }
      return null;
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
