import 'dart:async';
import 'dart:isolate';

import 'package:flutter/widgets.dart';
import 'package:workmanager/workmanager.dart';

import 'background_worker.dart';
import 'onedrive_account.dart';
import 'photo_sync.dart';

/// Has the phone sync the photos also while the app is not open, as long as a cloud folder is
/// chosen: Android with WorkManager, iOS with a background refresh task.
///
/// That work runs in an isolate of its own ([SyncWorker]), and in the same process if the app still
/// has one. Only one of them should sync at a time and renew the sign-in, so the worker leaves the
/// sync to this isolate when there is one, and stops when the app is opened.
///
/// iOS decides by itself when the regular sync runs, if at all, and ignores the constraints. It
/// starts the sync after leaving at once, and only once.
class BackgroundSync {
  BackgroundSync({
    required this._account,
    required this._sync,
    Workmanager? work,
  }) : _work = work ?? Workmanager();

  static const leavingName = 'sync-after-leaving';

  /// `AppDelegate.swift` has it too.
  static const interval = Duration(hours: 4);

  final OneDriveAccount _account;
  final PhotoSync _sync;
  final Workmanager _work;
  final _requests = ReceivePort();
  late final AppLifecycleListener _lifecycle;

  /// Whether the regular sync is registered, null while that is not known.
  bool? _registered;

  void start() {
    replacePort(appPortName, _requests.sendPort);
    _requests.listen((answer) => unawaited(_syncFor(answer as SendPort)));
    // One that starts from now on finds the port above.
    stopWorker();
    _lifecycle = AppLifecycleListener(onHide: _hidden);
    _schedule(() async {
      await _work.initialize(backgroundSyncMain);
      _account.addListener(_accountChanged);
      _accountChanged();
    });
  }

  void dispose() {
    removePort(appPortName, _requests.sendPort);
    _requests.close();
    _lifecycle.dispose();
    _account.removeListener(_accountChanged);
  }

  /// Sync for the worker: say that this isolate is there until it is done, then whether it worked.
  Future<void> _syncFor(SendPort answer) async {
    answer.send(null);
    final signals = Timer.periodic(appSignal, (_) => answer.send(null));
    await _sync.sync();
    signals.cancel();
    answer.send(_sync.error == null);
  }

  void _accountChanged() {
    if (!_account.loaded) return;
    final wanted = _account.folder != null;
    if (wanted == _registered) return;
    _registered = wanted;
    _schedule(wanted ? _registerRegular : _cancelAll);
  }

  /// Send what was edited last, now or as soon as there is a connection.
  void _hidden() {
    if (_account.folder != null) _schedule(_registerLeaving);
  }

  Future<void> _registerRegular() => _work.registerPeriodicTask(
    regularSyncName,
    regularSyncName,
    frequency: interval,
    initialDelay: interval,
    // It may download many smart previews.
    constraints: Constraints(
      networkType: NetworkType.unmetered,
      requiresBatteryNotLow: true,
    ),
    // Leaves the time of the next one as it is. On iOS the interval starts again.
    existingWorkPolicy: ExistingPeriodicWorkPolicy.update,
  );

  Future<void> _registerLeaving() => _work.registerOneOffTask(
    leavingName,
    leavingName,
    constraints: Constraints(networkType: NetworkType.connected),
    // An earlier one may wait for hours after it failed a few times.
    existingWorkPolicy: ExistingWorkPolicy.replace,
  );

  Future<void> _cancelAll() async {
    await _work.cancelByUniqueName(regularSyncName);
    await _work.cancelByUniqueName(leavingName);
  }

  /// The app works without background work too, so a failure is only logged.
  void _schedule(Future<void> Function() change) => unawaited(
    change().catchError((Object error) {
      debugPrint('background sync: $error');
    }),
  );
}
