import 'dart:async';
import 'dart:io';
import 'dart:isolate';
import 'dart:ui';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/cloud/background_sync.dart';
import 'package:rohditor_mobile/cloud/background_worker.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:workmanager/workmanager.dart';

import 'fake_app_auth.dart';
import 'fake_rust.dart';

const _folder = CloudFolder(id: 'first', name: 'First');

/// Notes what is registered with the phone.
class _Work implements Workmanager {
  final registered = <String, NetworkType?>{};

  @override
  Future<void> initialize(
    Function callbackDispatcher, {
    bool isInDebugMode = false,
  }) async {}

  @override
  Future<void> cancelByUniqueName(String uniqueName) async =>
      registered.remove(uniqueName);

  @override
  dynamic noSuchMethod(Invocation invocation) {
    final constraints = invocation.namedArguments[#constraints] as Constraints;
    final name = invocation.positionalArguments.first as String;
    registered[name] = constraints.networkType;
    return Future<void>.value();
  }
}

// The isolates talk through real ports, so these tests run in real time.
void main() {
  final binding = TestWidgetsFlutterBinding.ensureInitialized();
  final rust = FakeRust();
  late _Work work;

  setUpAll(() => RustLib.initMock(api: rust));
  setUp(() {
    FlutterSecureStorage.setMockInitialValues({});
    work = _Work();
    rust
      ..syncRoot = Directory.systemTemp.createTempSync('rohditor')
      ..onSync = null
      ..syncs.clear();
  });
  tearDown(() => rust.syncRoot!.deleteSync(recursive: true));

  (OneDriveAccount, PhotoSync) open() {
    final account = OneDriveAccount(
      appAuth: FakeAppAuth(),
      now: () => DateTime(2026),
    );
    return (
      account,
      PhotoSync(account: account, root: '/cloud', localFolder: ''),
    );
  }

  /// The app, which stays open until the end of the test.
  Future<(OneDriveAccount, PhotoSync)> openApp() async {
    final (account, sync) = open();
    final background = BackgroundSync(account: account, sync: sync, work: work)
      ..start();
    addTearDown(() {
      background.dispose();
      sync.dispose();
    });
    await account.load();
    await pumpEventQueue();
    return (account, sync);
  }

  /// Leave a chosen folder in the phone's storage, as from an earlier run of the app.
  Future<void> chooseFolder() async {
    final (account, sync) = open();
    sync.dispose();
    await account.signIn();
    await account.chooseFolder(_folder);
  }

  SyncWorker worker() => SyncWorker(
    open: () async => open(),
    appTimeout: const Duration(milliseconds: 100),
  );

  test('the phone syncs as long as a folder is chosen', () async {
    final (account, _) = await openApp();
    void hide() {
      [
        AppLifecycleState.resumed,
        AppLifecycleState.inactive,
        AppLifecycleState.hidden,
        AppLifecycleState.inactive,
        AppLifecycleState.resumed,
      ].forEach(binding.handleAppLifecycleStateChanged);
    }

    hide();
    await pumpEventQueue();
    expect(work.registered, isEmpty);

    await account.signIn();
    await account.chooseFolder(_folder);
    await pumpEventQueue();
    expect(work.registered, {regularSyncName: NetworkType.unmetered});
    hide();
    await pumpEventQueue();
    expect(
      work.registered[BackgroundSync.leavingName],
      NetworkType.connected,
      reason: 'it waits for a connection, but not for Wi-Fi',
    );

    await account.signOut();
    await pumpEventQueue();
    expect(work.registered, isEmpty);
  });

  test('without the app the worker syncs once', () async {
    await chooseFolder();
    expect(await worker().run(), isTrue);
    expect(rust.syncs.single.settings.cloudFolder, 'first');
    expect(rust.syncs.single.settings.root, '/cloud');
    expect(IsolateNameServer.lookupPortByName(workerPortName), isNull);
  });

  test('a failed sync is left for Android to try again', () async {
    await chooseFolder();
    rust.onSync = (_) async => syncOutcome(end: SyncEnd.failed, error: 'No');
    expect(await worker().run(), isFalse);
  });

  test('without a folder there is nothing to do', () async {
    expect(await worker().run(), isTrue);
    expect(rust.syncs, isEmpty);
  });

  test('the worker leaves the sync to an app that is there', () async {
    await chooseFolder();
    final (_, sync) = await openApp();
    await sync.settled();
    expect(rust.syncs, hasLength(1));

    final alone = SyncWorker(open: () => fail('the app is there'));
    expect(await alone.run(), isTrue);
    expect(rust.syncs, hasLength(2));
    rust.onSync = (_) async => syncOutcome(end: SyncEnd.failed, error: 'No');
    expect(
      await SyncWorker(open: () => fail('the app is there')).run(),
      isFalse,
    );
  });

  test('the worker syncs when only the name of the app is left', () async {
    await chooseFolder();
    final gone = ReceivePort();
    replacePort(appPortName, gone.sendPort);
    addTearDown(() => removePort(appPortName, gone.sendPort));
    gone.close();
    expect(await worker().run(), isTrue);
    expect(rust.syncs, hasLength(1));
  });

  /// An app that says that it syncs, and then nothing more.
  void openSilentApp() {
    final app = ReceivePort();
    replacePort(appPortName, app.sendPort);
    addTearDown(() {
      removePort(appPortName, app.sendPort);
      app.close();
    });
    app.listen((answer) => (answer as SendPort).send(null));
  }

  test('the worker syncs when the app is closed during its sync', () async {
    await chooseFolder();
    openSilentApp();
    expect(await worker().run(), isTrue);
    expect(rust.syncs, hasLength(1));
  });

  test('the worker can be stopped while the app syncs', () async {
    openSilentApp();
    final waiting = SyncWorker(open: () => fail('it was stopped'));
    final result = waiting.run();
    await pumpEventQueue();
    await waiting.stop();
    expect(await result, isTrue);
  });

  test('an app that syncs for long keeps the worker waiting', () async {
    await chooseFolder();
    final (_, sync) = await openApp();
    await sync.settled();
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    final result = SyncWorker(
      open: () => fail('the app is there'),
      appTimeout: appSignal * 1.5,
    ).run();
    await Future<void>.delayed(appSignal * 2.5);
    done.complete(syncOutcome());
    expect(await result, isTrue);
  });

  test('the worker stops when the app is opened', () async {
    await chooseFolder();
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    final result = worker().run();
    await pumpEventQueue();
    final inBackground = rust.syncs.single;
    expect(inBackground.cancelled, isFalse);

    rust.onSync = null;
    final (_, sync) = await openApp();
    await sync.settled();
    expect(inBackground.cancelled, isTrue);
    done.complete(syncOutcome(end: SyncEnd.cancelled));
    expect(await result, isTrue, reason: 'the app does the rest');
    expect(rust.syncs, hasLength(2));
  });

  test('the worker stops at its time limit', () async {
    await chooseFolder();
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    final limited = SyncWorker(
      open: () async => open(),
      timeLimit: const Duration(milliseconds: 100),
    );
    final result = limited.run();
    await pumpEventQueue();
    expect(rust.syncs.single.cancelled, isFalse);
    await Future<void>.delayed(const Duration(milliseconds: 150));
    expect(rust.syncs.single.cancelled, isTrue);
    done.complete(syncOutcome(end: SyncEnd.cancelled));
    expect(await result, isTrue, reason: 'the next one does the rest');
  });

  test('Android can stop the worker', () async {
    await chooseFolder();
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    final running = worker();
    final result = running.run();
    await pumpEventQueue();
    var stopped = false;
    final stop = running.stop().then((_) => stopped = true);
    await pumpEventQueue();
    expect(rust.syncs.single.cancelled, isTrue);
    expect(stopped, isFalse, reason: 'the sync still runs in Rust');
    done.complete(syncOutcome(end: SyncEnd.cancelled));
    await stop;
    await result;
  });
}
