import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/library/folder_grid.dart';
import 'package:rohditor_mobile/library/photo_tile.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/photo_view.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';
import 'show_app.dart';

/// Going through the subfolders in the library.
void main() {
  final rust = FakeRust();
  late String thumbnail;

  setUpAll(() {
    RustLib.initMock(api: rust);
    final folder = Directory.systemTemp.createTempSync('rohditor');
    addTearDown(() => folder.deleteSync(recursive: true));
    thumbnail = rust.thumbnailPath = writeThumbnail(folder);
    rust.syncRoot = folder;
  });
  setUp(() {
    final first = libraryPhoto('1', folder: '2026/coast', aspectRatio: 2);
    rust
      ..photos = [libraryPhoto('main', aspectRatio: 2)]
      ..subfolders = [
        Subfolder(path: '2026', name: '2026', photos: 4, cover: first),
        const Subfolder(path: 'raws', name: 'raws', photos: 1),
      ]
      ..folders = {
        '2026': FolderContents(
          subfolders: [
            Subfolder(
              path: '2026/coast',
              name: 'coast',
              photos: 3,
              cover: first,
            ),
          ],
          photos: [libraryPhoto('year', folder: '2026', aspectRatio: 2)],
        ),
        '2026/coast': FolderContents(
          subfolders: const [],
          photos: [
            first,
            for (final name in ['2', '3'])
              libraryPhoto(name, folder: '2026/coast', aspectRatio: 2),
          ],
        ),
        'raws': FolderContents(
          subfolders: const [],
          photos: [
            libraryPhoto(
              'far',
              folder: 'raws',
              smartPreview: SmartPreviewStatus.inCloud,
            ),
          ],
        ),
      }
      ..thumbnails.clear()
      ..opened.clear()
      ..syncs.clear()
      ..onSync = null
      ..syncStatus = const SyncStatus(pending: [], previewsInCloud: []);
  });

  Finder folder(String label) => find.bySemanticsLabel(label);

  Finder tile(String name) => find.byWidgetPredicate(
    (widget) => widget is PhotoTile && widget.photo.name == name,
  );

  Future<void> open(WidgetTester tester, String label) async {
    await tester.tap(folder(label));
    await tester.pumpAndSettle();
  }

  /// Back by the button or gesture of the system.
  Future<void> systemBack(WidgetTester tester) async {
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
  }

  testWidgets('folders open inside each other, and back goes up one level', (
    tester,
  ) async {
    await showApp(tester);
    expect(find.text('Library'), findsOneWidget);
    expect(find.textContaining('2 folders  ·  1 photo'), findsOneWidget);
    expect(folder('raws, 1 photo'), findsOneWidget);
    // Above the photos.
    expect(
      tester.getRect(find.byType(FolderTile).first).bottom,
      lessThan(tester.getRect(tile('main')).top),
    );
    expect(find.byTooltip('Back'), findsNothing);

    await open(tester, '2026, 4 photos');
    expect(tile('year'), findsOneWidget);
    expect(tile('main'), findsNothing);
    await open(tester, 'coast, 3 photos');
    expect(find.text('coast'), findsOneWidget);
    expect(find.textContaining('3 photos'), findsOneWidget);
    expect(find.byType(PhotoTile), findsNWidgets(3));

    await systemBack(tester);
    expect(tile('year'), findsOneWidget);
    await tester.tap(find.byTooltip('Back'));
    await tester.pumpAndSettle();
    expect(find.text('Library'), findsOneWidget);
    expect(tile('main'), findsOneWidget);
  });

  testWidgets('a folder shows its cover, or that there is none', (
    tester,
  ) async {
    await showApp(tester);
    final covers = find.descendant(
      of: find.byType(FolderTile),
      matching: find.byType(Image),
    );
    expect(covers, findsOneWidget);
    expect(rust.thumbnails.toSet(), {'/photos/2026/coast/1', '/photos/main'});
    expect(find.byIcon(Icons.folder_outlined), findsOneWidget);
  });

  testWidgets('the viewer stays in its folder and goes back to its tile', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = const Size(800, 1800);
    tester.view.padding = const FakeViewPadding(top: 80, bottom: 40);
    addTearDown(tester.view.reset);
    await showApp(tester);

    // Below the folders, whose height the way of the photo has to know.
    final place = tester.getRect(tile('main'));
    await tester.tap(tile('main'));
    await tester.pump();
    await tester.pump();
    final picture = tester.widget<ViewerPage>(find.byType(ViewerPage));
    expect(picture.photos, hasLength(1));
    expect(picture.from!.top, closeTo(place.top, 0.5));
    expect(picture.from!.left, closeTo(place.left, 0.5));
    await tester.pump(const Duration(seconds: 1));
    await systemBack(tester);

    await open(tester, '2026, 4 photos');
    await open(tester, 'coast, 3 photos');
    await tester.tap(tile('2'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    final viewer = tester.widget<ViewerPage>(find.byType(ViewerPage));
    expect([for (final photo in viewer.photos) photo.name], ['1', '2', '3']);
    expect(find.text('2 of 3'), findsOneWidget);
    expect(find.byType(PhotoView), findsWidgets);
    await systemBack(tester);
    expect(find.byType(ViewerPage), findsNothing);
    expect(find.text('coast'), findsOneWidget);
  });

  testWidgets('selecting stays in the folder, and back ends it first', (
    tester,
  ) async {
    await showApp(tester);
    await open(tester, '2026, 4 photos');
    await tester.longPress(tile('year'));
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    // Another folder would hide what is selected.
    await open(tester, 'coast, 3 photos');
    expect(find.text('1 selected'), findsOneWidget);
    expect(find.byTooltip('Back'), findsNothing);
    await systemBack(tester);
    expect(find.text('2026'), findsOneWidget);
    await systemBack(tester);
    expect(find.text('Library'), findsOneWidget);
  });

  testWidgets('a folder that is still in OneDrive is downloaded first', (
    tester,
  ) async {
    await showApp(tester, synced: true);
    await tester.pumpAndSettle();
    expect(rust.syncs, hasLength(1));
    expect(rust.syncs.last.openFolder, '');
    final running = Completer<SyncOutcome>();
    rust.onSync = (_) => running.future;
    await tester.tap(folder('raws, 1 photo'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(find.text('far'), findsOneWidget, reason: 'it has no picture yet');
    expect(rust.syncs, hasLength(2));
    expect(rust.syncs.last.openFolder, 'raws');

    // Another folder during the same sync.
    await tester.binding.handlePopRoute();
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
    expect(rust.syncs.last.openFolder, '');
    running.complete(syncOutcome());
    await tester.pumpAndSettle();
  });

  testWidgets('going back downloads what the subfolder pushed out', (
    tester,
  ) async {
    await showApp(tester, synced: true);
    await tester.pumpAndSettle();
    await open(tester, '2026, 4 photos');
    expect(rust.syncs, hasLength(1), reason: 'everything is here');
    rust.photos = [
      libraryPhoto('main', smartPreview: SmartPreviewStatus.inCloud),
    ];
    await systemBack(tester);
    expect(rust.syncs, hasLength(2));
    expect(rust.syncs.last.openFolder, '');
  });

  testWidgets('a running sync says what is in the cloud', (tester) async {
    final running = Completer<SyncOutcome>();
    rust.onSync = (sync) {
      sync.previewsInCloud = ['new/1.ARW.rohsmart'];
      return running.future;
    };
    await showApp(tester, synced: true);
    await tester.pump(const Duration(seconds: 3));
    expect(rust.listedInCloud, ['new/1.ARW.rohsmart']);
    running.complete(syncOutcome());
    await tester.pumpAndSettle();
  });

  testWidgets('a photo that made room for others keeps its picture', (
    tester,
  ) async {
    rust
      ..subfolders = []
      ..photos = [
        libraryPhoto(
          'kept',
          aspectRatio: 2 / 3,
          smartPreview: SmartPreviewStatus.inCloud,
          keptThumbnail: thumbnail,
        ),
      ];
    await showApp(tester);
    expect(find.byType(Image), findsOneWidget);
    expect(find.text('kept'), findsNothing);
    expect(rust.thumbnails, isEmpty);
    expect(tester.getSize(tile('kept')).aspectRatio, closeTo(2 / 3, 0.01));
  });

  testWidgets('a folder whose photos are all gone says so', (tester) async {
    await showApp(tester);
    await open(tester, '2026, 4 photos');
    rust.folders = {};
    rust.subfolders = [];
    await tester.fling(
      find.byType(CustomScrollView),
      const Offset(0, 300),
      1000,
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('no photos in this folder'), findsOneWidget);
    await systemBack(tester);
    expect(find.byType(FolderTile), findsNothing);
    expect(tile('main'), findsOneWidget);
  });

  testWidgets('another main folder closes the subfolders of the last one', (
    tester,
  ) async {
    final account = await showApp(tester, synced: true);
    await tester.pumpAndSettle();
    await open(tester, '2026, 4 photos');
    await open(tester, 'coast, 3 photos');
    rust.photos = [libraryPhoto('new')];
    rust.subfolders = [];
    await account.chooseFolder(const CloudFolder(id: 'other', name: 'Other'));
    await tester.pumpAndSettle();
    expect(find.text('Library'), findsOneWidget);
    expect(tile('new'), findsOneWidget);
    expect(find.byType(FolderTile), findsNothing);
    expect(rust.syncs.last.openFolder, '');
  });

  testWidgets('what changed in a folder shows in the one above', (
    tester,
  ) async {
    await showApp(tester);
    await open(tester, '2026, 4 photos');
    rust.subfolders = [const Subfolder(path: '2026', name: '2026', photos: 5)];
    await systemBack(tester);
    expect(folder('2026, 5 photos'), findsOneWidget);
    expect(folder('raws, 1 photo'), findsNothing);
  });
}
