import 'dart:async';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';

import 'fake_app_auth.dart';
import 'fake_rust.dart';

const _first = CloudFolder(id: 'first', name: 'First');
const _second = CloudFolder(id: 'second', name: 'Second');

void main() {
  final rust = FakeRust();
  late FakeAppAuth appAuth;
  late OneDriveAccount account;
  late PhotoSync sync;

  setUpAll(() => RustLib.initMock(api: rust));
  setUp(() {
    FlutterSecureStorage.setMockInitialValues({});
    rust
      ..syncRoot = Directory.systemTemp.createTempSync('rohditor')
      ..onSync = null
      ..syncs.clear()
      ..fetched.clear()
      ..onFetch = null
      ..syncStatus = const SyncStatus(pending: [], previewsInCloud: []);
    appAuth = FakeAppAuth();
    account = OneDriveAccount(appAuth: appAuth, now: () => appAuth.now);
    sync = PhotoSync(account: account, root: '/cloud', localFolder: '/photos');
  });
  tearDown(() {
    sync.dispose();
    rust.syncRoot!.deleteSync(recursive: true);
  });

  /// Sign in and choose [_first], with [run] as what each sync does.
  Future<void> start(
    WidgetTester tester, [
    Future<SyncOutcome> Function(FakeCloudSync)? run,
  ]) async {
    rust.onSync = run;
    await account.load();
    await account.signIn();
    await account.chooseFolder(_first);
    await tester.pump();
  }

  Iterable<String> syncedFolders() =>
      rust.syncs.map((s) => s.settings.cloudFolder);

  testWidgets('without a cloud folder the local one is shown', (tester) async {
    expect(sync.photoFolder, isNull, reason: 'not known yet');
    await account.load();
    expect(sync.photoFolder, '/photos');
    await sync.sync();
    expect(rust.syncs, isEmpty);
  });

  testWidgets('a cloud folder is shown before its first sync ends', (
    tester,
  ) async {
    final done = Completer<SyncOutcome>();
    await start(tester, (_) => done.future);
    expect(sync.syncing, isTrue);
    final folder = sync.photoFolder!;
    expect(folder, '${rust.syncRoot!.path}/first/photos');
    expect(Directory(folder).existsSync(), isTrue);

    done.complete(syncOutcome());
    await tester.pump();
    expect(sync.syncing, isFalse);
    expect(sync.photosVersion, 0, reason: 'nothing came');
    expect(rust.syncs.single.isDisposed, isTrue);
  });

  testWidgets('a failed sync is tried again after a while', (tester) async {
    await start(
      tester,
      (_) async => syncOutcome(end: SyncEnd.failed, error: 'No connection'),
    );
    expect(sync.error, 'No connection');
    rust.onSync = (_) async => syncOutcome(pulled: ['a.ARW.rohdit']);
    await tester.pump(PhotoSync.retryDelay);
    await tester.pump();
    expect(rust.syncs, hasLength(2));
    expect(sync.error, isNull);
    expect(sync.photosVersion, 1);
    await tester.pump(PhotoSync.retryDelay * 3);
    expect(rust.syncs, hasLength(2), reason: 'it worked');
  });

  testWidgets(
    'a sync that only brought a conflict copy or a LUT changed the photos',
    (tester) async {
      await start(
        tester,
        (_) async => syncOutcome(conflictCopies: ['a.ARW.conflict-x.rohdit']),
      );
      expect(sync.photosVersion, 1);
      rust.onSync = (_) async => syncOutcome(luts: ['0a.rohlut']);
      unawaited(sync.sync());
      await tester.pump();
      expect(sync.photosVersion, 2, reason: 'photos look different with a LUT');
    },
  );

  testWidgets('what changes during a sync gets one more', (tester) async {
    final done = Completer<SyncOutcome>();
    await start(tester, (_) => done.future);
    unawaited(sync.sync());
    unawaited(sync.sync());
    expect(rust.syncs, hasLength(1));
    done.complete(syncOutcome());
    await tester.pump();
    expect(rust.syncs, hasLength(2));
    expect(sync.syncing, isFalse);
  });

  testWidgets('another folder cancels the sync of the old one', (tester) async {
    final done = Completer<SyncOutcome>();
    await start(tester, (s) async {
      return s.settings.cloudFolder == 'first'
          ? await done.future
          : syncOutcome();
    });
    await account.chooseFolder(_second);
    expect(rust.syncs.single.cancelled, isTrue);
    done.complete(
      syncOutcome(end: SyncEnd.failed, error: 'late', pulled: ['a']),
    );
    await tester.pump();
    expect(syncedFolders(), ['first', 'second']);
    expect(sync.photoFolder, endsWith('/second/photos'));
    expect((sync.error, sync.photosVersion), (null, 0));
  });

  testWidgets('a refused access token is replaced at once', (tester) async {
    final tokens = <String?>[];
    await start(tester, (s) async {
      tokens.add(await s.accessToken());
      return tokens.length == 1
          ? syncOutcome(
              end: SyncEnd.signInRequired,
              error: 'Refused',
              pulled: ['a.ARW.rohdit'],
            )
          : syncOutcome();
    });
    expect(tokens, ['access 1', 'access 2']);
    expect(sync.photosVersion, 1, reason: 'the refused run brought one');
    expect(sync.error, isNull);
  });

  Photo photo(SmartPreviewStatus status) => Photo(
    rawFile: '/photos/a.ARW',
    name: 'a.ARW',
    rating: 0,
    smartPreview: status,
    otherVersions: 0,
  );

  testWidgets('a sync makes way for a download and goes on after it', (
    tester,
  ) async {
    await start(tester, (s) async {
      while (!s.cancelled && rust.fetched.isEmpty) {
        await Future<void>.delayed(const Duration(milliseconds: 1));
      }
      return syncOutcome(
        end: s.cancelled ? SyncEnd.cancelled : SyncEnd.finished,
      );
    });
    final download = Completer<void>();
    rust.onFetch = () => download.future;
    final opened = sync.openPreview(photo(SmartPreviewStatus.inCloud));
    await tester.pump(const Duration(milliseconds: 5));
    expect(rust.syncs.single.cancelled, isTrue);
    unawaited(sync.sync());
    await tester.pump(const Duration(milliseconds: 5));
    expect(rust.syncs, hasLength(1), reason: 'it waits for the download');

    rust.syncStatus = const SyncStatus(pending: ['b'], previewsInCloud: []);
    download.complete();
    await opened;
    expect(sync.status?.pending, ['b']);
    await tester.pump(const Duration(milliseconds: 5));
    expect(rust.syncs.length, greaterThan(1));
    expect(sync.syncing, isFalse);
  });

  testWidgets('a sync waits for all downloads, also later ones', (
    tester,
  ) async {
    await start(tester);
    final downloads = [Completer<void>(), Completer<void>()];
    rust.onFetch = () => downloads[rust.fetched.length - 1].future;
    final first = sync.openPreview(photo(SmartPreviewStatus.inCloud));
    await tester.pump();
    unawaited(sync.sync());
    await tester.pump();
    final second = sync.openPreview(photo(SmartPreviewStatus.inCloud));
    downloads[0].complete();
    await first;
    await tester.pump();
    expect(rust.fetched, hasLength(2));
    expect(rust.syncs, hasLength(1), reason: 'the second one still runs');
    downloads[1].complete();
    await second;
    await tester.pump();
    expect(rust.syncs.length, greaterThan(1));
    expect(sync.syncing, isFalse);
  });

  testWidgets('a download that fails says why and lets syncs go on', (
    tester,
  ) async {
    await start(tester);
    rust.onFetch = () async =>
        throw const CloudError(signInRequired: false, message: 'Offline');
    await expectLater(
      sync.openPreview(photo(SmartPreviewStatus.inCloud)),
      throwsA('Offline'),
    );
    await tester.pump();
    expect(rust.syncs, hasLength(2));
  });

  testWidgets('a photo that is here is only noted as used', (tester) async {
    await start(tester);
    await sync.openPreview(photo(SmartPreviewStatus.current));
    expect(rust.fetched, ['/photos/a.ARW']);
    expect(rust.syncs, hasLength(1));
  });

  testWidgets('a lost sign-in leads back to the local folder', (tester) async {
    await start(tester, (s) async {
      return await s.accessToken() == null || appAuth.error != null
          ? syncOutcome(end: SyncEnd.signInRequired, error: 'Refused')
          : syncOutcome();
    });
    appAuth.error = appAuthError('invalid_grant', 'Revoked');
    await sync.sync();
    await tester.pump();
    expect(account.signedIn, isFalse);
    expect(sync.photoFolder, '/photos');
    expect(sync.syncing, isFalse);
  });
}
