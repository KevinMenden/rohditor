import 'dart:async';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/folder_picker.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/onedrive_page.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';

import 'fake_app_auth.dart';
import 'fake_rust.dart';

const _photos = CloudFolder(id: 'photos', name: 'Photos');
const _year = CloudFolder(id: 'year', name: '2026');
const _music = CloudFolder(id: 'music', name: 'Music');

void main() {
  final rust = FakeRust();
  late FakeAppAuth appAuth;
  late OneDriveAccount account;
  late PhotoSync sync;

  setUpAll(() => RustLib.initMock(api: rust));
  setUp(() {
    FlutterSecureStorage.setMockInitialValues({});
    rust
      ..cloudError = null
      ..cloudHold = null
      ..cloudFolders = {
        'root': [_music, _photos],
        'photos': [_year],
        'year': [],
        'music': [],
      };
    appAuth = FakeAppAuth();
    account = OneDriveAccount(appAuth: appAuth, now: () => appAuth.now);
    rust
      ..syncRoot = Directory.systemTemp.createTempSync('rohditor')
      ..onSync = null
      ..syncs.clear()
      ..syncStatus = const SyncStatus(pending: [], previewsInCloud: []);
    sync = PhotoSync(account: account, root: '/cloud', localFolder: '/photos');
  });
  tearDown(() {
    sync.dispose();
    rust.syncRoot!.deleteSync(recursive: true);
  });

  Future<void> show(WidgetTester tester) async {
    await account.load();
    await tester.pumpWidget(
      MaterialApp(
        home: OneDrivePage(account: account, sync: sync),
      ),
    );
  }

  Future<void> tap(WidgetTester tester, String text) async {
    await tester.tap(find.text(text));
    await tester.pumpAndSettle();
  }

  /// Sign in, which opens the picker because no folder is chosen yet.
  Future<void> openPicker(WidgetTester tester) async {
    await show(tester);
    await tap(tester, 'Sign in');
    expect(find.byType(FolderPicker), findsOneWidget);
  }

  testWidgets('signing in leads to choosing a folder', (tester) async {
    await openPicker(tester);
    await tap(tester, 'Photos');
    await tap(tester, '2026');
    expect(find.text('No folders in here'), findsOneWidget);
    await tap(tester, 'Use this folder');

    expect(find.byType(FolderPicker), findsNothing);
    expect(find.text('OneDrive/Photos/2026'), findsOneWidget);
    expect(account.folder?.id, 'year');
    expect(rust.cloudTokens.toSet(), {'access 1'});
  });

  testWidgets('the top folder can be chosen, with its real id', (tester) async {
    await openPicker(tester);
    await tap(tester, 'Use this folder');
    expect(account.folder, const CloudFolder(id: 'root', name: 'OneDrive'));
  });

  testWidgets('back goes up one folder, then closes the picker', (
    tester,
  ) async {
    await openPicker(tester);
    await tap(tester, 'Photos');
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.text('Music'), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.byType(FolderPicker), findsNothing);
    expect(account.folder, isNull);
    expect(find.text('None chosen'), findsOneWidget);
  });

  testWidgets('the answer for a folder that was left is dropped', (
    tester,
  ) async {
    await openPicker(tester);
    final hold = Completer<void>();
    rust.cloudHold = hold.future;
    await tester.tap(find.text('Photos'));
    await tester.pump();
    rust.cloudHold = null;
    await tester.pageBack();
    await tester.pumpAndSettle();
    hold.complete();
    await tester.pumpAndSettle();
    expect(find.text('Music'), findsOneWidget);
    expect(find.text('2026'), findsNothing);
  });

  testWidgets('a failed list can be tried again', (tester) async {
    rust.cloudError = const CloudError(
      signInRequired: false,
      message: 'No connection',
    );
    await openPicker(tester);
    expect(find.text('No connection'), findsOneWidget);
    rust.cloudError = null;
    await tap(tester, 'Try again');
    expect(find.text('Photos'), findsOneWidget);
  });

  testWidgets('a refused token is replaced when trying again', (tester) async {
    rust.cloudError = const CloudError(
      signInRequired: true,
      message: 'Not accepted',
    );
    await openPicker(tester);
    rust.cloudError = null;
    await tap(tester, 'Try again');
    expect(find.text('Photos'), findsOneWidget);
    expect(rust.cloudTokens.last, 'access 2');
  });

  testWidgets('a lost sign-in leads back to the button for it', (tester) async {
    await openPicker(tester);
    account.rejectAccessToken();
    appAuth.error = appAuthError('invalid_grant', 'The token was revoked');
    await tap(tester, 'Photos');
    expect(find.text('You need to sign in again.'), findsOneWidget);
    await tap(tester, 'Back');
    expect(find.text('Sign in'), findsOneWidget);
  });

  testWidgets('a failed sign-in says why, turning back says nothing', (
    tester,
  ) async {
    await show(tester);
    appAuth.error = appAuthError('server_error', 'Microsoft is down');
    await tap(tester, 'Sign in');
    expect(find.text('Could not sign in: Microsoft is down'), findsOneWidget);
    appAuth.error = appAuthCancelled;
    await tap(tester, 'Sign in');
    expect(find.textContaining('Could not sign in'), findsNothing);
    expect(find.text('Sign in'), findsOneWidget);
  });

  testWidgets('a chosen folder is synced, and the page says how it went', (
    tester,
  ) async {
    rust.onSync = (_) async => syncOutcome(
      skipped: [
        const SkippedSidecar(
          name: 'a.ARW.rohdit',
          reason: SyncSkipReason.damagedInCloud,
        ),
      ],
    );
    await openPicker(tester);
    expect(find.text('Sync now'), findsNothing);
    await tap(tester, 'Use this folder');
    expect(rust.syncs.single.settings.cloudFolder, 'root');
    expect(find.text('Not synced yet'), findsOneWidget);
    expect(
      find.text('Background sync: not in the last 24 hours'),
      findsOneWidget,
    );
    expect(find.text('a.ARW.rohdit'), findsOneWidget);
    expect(find.text('The file in OneDrive cannot be read'), findsOneWidget);

    final today = DateTime.now();
    rust
      ..onSync = null
      ..syncStatus = SyncStatus(
        pending: const [],
        previewsInCloud: const [],
        lastSuccess: today.millisecondsSinceEpoch ~/ 1000,
      );
    await tap(tester, 'Sync now');
    final time = TimeOfDay.fromDateTime(today);
    expect(
      find.text(
        'Last synced ${const DefaultMaterialLocalizations().formatTimeOfDay(time)}',
      ),
      findsOneWidget,
    );
    expect(find.text('a.ARW.rohdit'), findsNothing);

    rust
      ..onSync = ((_) async =>
          syncOutcome(end: SyncEnd.failed, error: 'No connection'))
      ..syncStatus = const SyncStatus(
        pending: ['a.ARW.rohdit'],
        previewsInCloud: [],
      );
    await tap(tester, 'Sync now');
    expect(find.text('1 photo waiting to sync'), findsOneWidget);
    expect(find.textContaining('No connection'), findsOneWidget);
    // Stops trying again.
    await tap(tester, 'Sign out');
  });

  testWidgets('the space for photos can be changed', (tester) async {
    await openPicker(tester);
    await tap(tester, 'Use this folder');
    await tap(tester, '2 GB');
    await tester.tap(find.text('5 GB').last);
    await tester.pumpAndSettle();
    final limits = rust.syncs.map((s) => s.settings.previewCacheMegabytes);
    expect(limits, [2000, 5000]);

    final restarted = PhotoSync(account: account, root: '', localFolder: '');
    await restarted.load();
    expect(restarted.cacheMegabytes, 5000);
    restarted.dispose();
  });

  testWidgets('signing out brings the sign-in button back', (tester) async {
    await openPicker(tester);
    await tap(tester, 'Use this folder');
    await tap(tester, 'Sign out');
    expect(find.text('Sign in'), findsOneWidget);
    expect(account.signedIn, isFalse);
  });
}
