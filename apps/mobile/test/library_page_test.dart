import 'dart:async';
import 'dart:io';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/edit/dial.dart';
import 'package:rohditor_mobile/library/photo_tile.dart';
import 'package:rohditor_mobile/main.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

Photo _photo(
  String name, {
  double? aspectRatio,
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
  int otherVersions = 0,
}) => Photo(
  rawFile: '/photos/$name',
  name: name,
  aspectRatio: aspectRatio,
  smartPreview: smartPreview,
  otherVersions: otherVersions,
);

void main() {
  final rust = FakeRust();
  late Directory folder;

  setUpAll(() {
    RustLib.initMock(api: rust);
    folder = Directory.systemTemp.createTempSync('rohditor');
    rust.thumbnailPath = writeThumbnail(folder);
  });
  tearDownAll(() => folder.deleteSync(recursive: true));
  setUp(() {
    rust.photos = [];
    rust
      ..thumbnails.clear()
      ..written.clear()
      ..onSync = null
      ..syncs.clear()
      ..fetched.clear()
      ..opened.clear()
      ..syncStatus = const SyncStatus(pending: [], previewsInCloud: [])
      ..syncRoot = folder;
    rust.photosHold = null;
    rust.writes = true;
    rust.writeHold = null;
    rust.written.clear();
    rust.thumbnails.clear();
  });

  /// A photo whose badge says [state].
  Finder tile(String state) => find.bySemanticsLabel(RegExp(', $state\$'));

  /// Change the exposure in the viewer, which is open.
  Future<void> edit(WidgetTester tester) async {
    await tester.tap(find.text('Edit'));
    await tester.pump(const Duration(seconds: 1));
    await tester.drag(find.byType(Dial), const Offset(-120, 0));
    await tester.pump(const Duration(seconds: 1));
    await tester.tap(find.text('Done'));
    await tester.pump(const Duration(seconds: 1));
  }

  /// Start the app, with a chosen cloud folder if [synced].
  Future<void> show(WidgetTester tester, {bool synced = false}) async {
    FlutterSecureStorage.setMockInitialValues({
      if (synced) ...{
        'onedrive_refresh_token': 'refresh',
        'onedrive_folder': '{"id": "year", "name": "OneDrive/2026"}',
      },
    });
    final account = OneDriveAccount();
    final sync = PhotoSync(
      account: account,
      root: '/cloud',
      localFolder: '/photos',
    );
    addTearDown(sync.dispose);
    await tester.pumpWidget(
      PhoneApp(thumbnailFolder: '/thumbs', account: account, sync: sync),
    );
    await account.load();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));
  }

  testWidgets('an empty folder says where to copy photos', (tester) async {
    await show(tester);
    expect(find.textContaining('No photos yet'), findsOneWidget);
    expect(find.textContaining('/photos'), findsOneWidget);
  });

  testWidgets('a folder that cannot be read says so', (tester) async {
    rust.photos = null;
    await show(tester);
    expect(find.text('Could not read /photos'), findsOneWidget);
  });

  testWidgets('photos show the state of their preview', (tester) async {
    rust.photos = [
      _photo('a.ARW'),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.outOfDate),
      _photo('c.ARW', smartPreview: SmartPreviewStatus.missing),
      _photo('d.ARW', smartPreview: SmartPreviewStatus.unreadable),
    ];
    await show(tester);
    expect(find.bySemanticsLabel('a.ARW'), findsOneWidget);
    expect(tile('Out of date'), findsOneWidget);
    expect(tile('No preview'), findsOneWidget);
    expect(tile('Damaged preview'), findsOneWidget);
    // Photos without a picture have their name there.
    expect(find.text('b.ARW'), findsNothing);
    expect(find.text('c.ARW'), findsOneWidget);
    expect(find.textContaining('4 photos'), findsOneWidget);
    // Only those with a usable smart preview get a thumbnail.
    expect(rust.thumbnails.toSet(), {'/photos/a.ARW', '/photos/b.ARW'});
    expect(find.byType(Image), findsNWidgets(2));
  });

  testWidgets('a photo that cannot be shown says what helps', (tester) async {
    rust.photos = [
      _photo('a.ARW', smartPreview: SmartPreviewStatus.tooOld),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.tooNew),
      _photo('c.ARW', smartPreview: SmartPreviewStatus.unreadable),
      _photo('d.ARW', smartPreview: SmartPreviewStatus.missing),
    ];
    await show(tester);
    for (final (badge, text) in [
      ('Preview too old', 'by an older Rohditor. To write it again, open'),
      ('Preview too new', 'Update this app'),
      ('Damaged preview', 'is damaged'),
      ('No preview', 'no smart preview yet'),
    ]) {
      await tester.tap(tile(badge));
      await tester.pumpAndSettle();
      expect(find.textContaining(text), findsOneWidget);
    }
    expect(rust.thumbnails, isEmpty);
  });

  testWidgets('pulling the library down reads the folder again', (
    tester,
  ) async {
    rust.photos = [_photo('a.ARW')];
    await show(tester);
    rust.photos = [_photo('a.ARW'), _photo('b.ARW')];
    await tester.fling(
      find.byType(CustomScrollView),
      const Offset(0, 300),
      1000,
    );
    await tester.pumpAndSettle();
    expect(find.byType(PhotoTile), findsNWidgets(2));
    // The edit may have changed too.
    expect(rust.thumbnails, [
      '/photos/a.ARW',
      '/photos/a.ARW',
      '/photos/b.ARW',
    ]);
  });

  testWidgets('rows show whole photos, and only the visible ones are built', (
    tester,
  ) async {
    rust.photos = [
      for (var i = 0; i < 1000; i++)
        _photo('$i.ARW', aspectRatio: i.isEven ? 1.5 : 2 / 3),
    ];
    await show(tester);
    expect(tester.takeException(), isNull);
    expect(find.byType(PhotoTile).evaluate().length, lessThan(60));
    final sizes = [
      for (final photo in [0, 1])
        tester.getSize(find.byType(PhotoTile).at(photo)),
    ];
    expect(sizes[0].aspectRatio, closeTo(1.5, 0.01));
    expect(sizes[1].aspectRatio, closeTo(2 / 3, 0.01));
    expect(sizes[0].height, sizes[1].height);

    // The title becomes a bar that the photos go under.
    final title = tester.getSize(find.text('Library')).height;
    // A scroll keeps the tiles that stay as they are.
    final last = find.bySemanticsLabel(RegExp(r'^20\.ARW$'));
    PhotoTile tileOf(Finder label) => tester.widget(
      find.ancestor(of: label, matching: find.byType(PhotoTile)),
    );
    final before = tileOf(last);
    await tester.drag(find.byType(CustomScrollView), const Offset(0, -50));
    await tester.pump();
    expect(tileOf(last), same(before));
    await tester.drag(find.byType(CustomScrollView), const Offset(0, -3000));
    await tester.pump();
    expect(tester.getSize(find.text('Library')).height, lessThan(title * 0.7));
    expect(find.byType(PhotoTile).evaluate().length, lessThan(60));
  });

  testWidgets('only a photo with a smart preview opens', (tester) async {
    rust.photos = [
      _photo('a.ARW'),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.missing),
    ];
    await show(tester);
    await tester.tap(tile('No preview'));
    await tester.pumpAndSettle();
    expect(find.byType(ViewerPage), findsNothing);

    await tester.tap(find.byType(Image));
    // The viewer's progress indicator never settles.
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(find.byType(ViewerPage), findsOneWidget);
    expect(find.text('a.ARW'), findsOneWidget);
  });

  testWidgets('a slow read does not undo a later one', (tester) async {
    rust.photos = [_photo('a.ARW')];
    await show(tester);
    final slow = Completer<void>();
    rust.photosHold = slow.future;
    final refresh = tester.widget<RefreshIndicator>(
      find.byType(RefreshIndicator),
    );
    final first = refresh.onRefresh();
    rust.photosHold = null;
    rust.photos = [_photo('a.ARW'), _photo('b.ARW')];
    await refresh.onRefresh();
    slow.complete();
    await first;
    await tester.pumpAndSettle();
    expect(find.byType(PhotoTile), findsNWidgets(2));
  });

  testWidgets(
    'a change that is not saved is reported after the viewer closed',
    (tester) async {
      rust.photos = [_photo('a.ARW')];
      await show(tester);
      await tester.tap(find.byType(Image));
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));
      final hold = Completer<void>();
      rust.writeHold = hold.future;
      rust.writes = false;
      await edit(tester);
      await tester.pageBack();
      await tester.pumpAndSettle();
      expect(find.byType(ViewerPage), findsNothing);
      hold.complete();
      await tester.pump();
      await tester.pump();
      expect(find.text('Could not save: The disk is full'), findsOneWidget);
    },
  );

  testWidgets('a photo changed in the viewer is read again, the others stay', (
    tester,
  ) async {
    rust.photos = [_photo('a.ARW'), _photo('b.ARW')];
    await show(tester);
    await tester.tap(find.byType(Image).first);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await edit(tester);
    rust.thumbnails.clear();
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(rust.written, hasLength(1));
    expect(rust.thumbnails, ['/photos/a.ARW']);
  });

  testWidgets('the photos of the cloud folder are synced and shown', (
    tester,
  ) async {
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    await show(tester, synced: true);
    expect(rust.syncs.single.settings.cloudFolder, 'year');
    expect(find.text('Getting your photos…'), findsOneWidget);
    expect(find.textContaining('Syncing…'), findsOneWidget);

    // The library fills while the sync still runs.
    rust.photos = [_photo('a.ARW', smartPreview: SmartPreviewStatus.missing)];
    await tester.pump(const Duration(seconds: 3));
    await tester.pump();
    expect(tile('No preview'), findsOneWidget);
    rust.photos = [_photo('a.ARW')];
    await tester.pump(const Duration(seconds: 3));
    await tester.pump();
    expect(rust.thumbnails, ['/photos/a.ARW']);

    // A pulled edit can change any thumbnail.
    done.complete(syncOutcome(pulled: ['a.ARW.rohdit']));
    await tester.pumpAndSettle();
    expect(rust.thumbnails, ['/photos/a.ARW', '/photos/a.ARW']);
    expect(find.textContaining('Not synced yet'), findsOneWidget);
  });

  testWidgets('a slow read is not overtaken while a sync runs', (tester) async {
    rust
      ..photos = [_photo('a.ARW')]
      ..onSync = ((_) => Completer<SyncOutcome>().future);
    await show(tester, synced: true);
    final hold = Completer<void>();
    rust.photosHold = hold.future;
    rust.photos = [_photo('a.ARW'), _photo('b.ARW')];
    await tester.pump(const Duration(seconds: 3));
    await tester.pump(const Duration(seconds: 3));
    hold.complete();
    await tester.pump();
    await tester.pump();
    expect(find.byType(PhotoTile), findsNWidgets(2));
  });

  testWidgets('a photo with two versions of its edit has a badge', (
    tester,
  ) async {
    rust.photos = [
      _photo('a.ARW', otherVersions: 1),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.outOfDate),
      _photo(
        'c.ARW',
        smartPreview: SmartPreviewStatus.outOfDate,
        otherVersions: 1,
      ),
    ];
    await show(tester);
    expect(tile('2 versions'), findsNWidgets(2));
    expect(tile('Out of date'), findsOneWidget);
  });

  testWidgets('a photo that is only in the cloud is downloaded when opened', (
    tester,
  ) async {
    rust
      ..photos = [_photo('a.ARW', smartPreview: SmartPreviewStatus.inCloud)]
      ..photoNow = _photo('a.ARW')
      ..syncStatus = const SyncStatus(
        pending: [],
        previewsInCloud: ['a.ARW.rohsmart'],
      );
    await show(tester, synced: true);
    await tester.pumpAndSettle();
    expect(rust.listedInCloud, ['a.ARW.rohsmart']);
    rust.photos = [_photo('a.ARW')];
    await tester.tap(tile('In OneDrive'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(rust.fetched, ['/photos/a.ARW']);
    expect(rust.opened, hasLength(1));
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(find.byType(Image), findsOneWidget);
  });

  testWidgets('an empty library says how the first sync ended', (tester) async {
    final done = Completer<SyncOutcome>();
    rust.onSync = (_) => done.future;
    await show(tester, synced: true);
    expect(find.text('Getting your photos…'), findsOneWidget);
    done.complete(syncOutcome(end: SyncEnd.failed, error: 'No connection'));
    await tester.pumpAndSettle();
    expect(find.text('No connection'), findsOneWidget);
  });

  testWidgets('a photo that a sync removed leaves the library', (tester) async {
    final done = Completer<SyncOutcome>();
    rust
      ..photos = [_photo('a.ARW')]
      ..onSync = (_) => done.future;
    await show(tester, synced: true);
    expect(find.byType(Image), findsOneWidget);
    rust.photos = [];
    done.complete(syncOutcome());
    await tester.pumpAndSettle();
    expect(find.byType(Image), findsNothing);
  });

  testWidgets('a sync follows a change in the viewer and a return to the app', (
    tester,
  ) async {
    rust.photos = [_photo('a.ARW')];
    await show(tester, synced: true);
    await tester.pumpAndSettle();
    expect(rust.syncs, hasLength(1));
    await tester.tap(find.byType(Image));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    await edit(tester);
    rust.syncStatus = const SyncStatus(
      pending: ['a.ARW.rohdit'],
      previewsInCloud: [],
    );
    rust.onSync = (_) async =>
        syncOutcome(end: SyncEnd.failed, error: 'No connection');
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(rust.syncs, hasLength(2));
    expect(find.textContaining('1 photo waiting to sync'), findsOneWidget);

    rust.syncStatus = const SyncStatus(pending: [], previewsInCloud: []);
    rust.onSync = null;
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    await tester.pumpAndSettle();
    expect(rust.syncs, hasLength(3));
    expect(find.textContaining('waiting'), findsNothing);
  });
}
