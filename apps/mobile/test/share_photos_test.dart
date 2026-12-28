import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/library/photo_tile.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';
import 'show_app.dart';

/// Selecting photos in the library and sharing them together.
void main() {
  final rust = FakeRust();

  /// The names of the files that each share sheet got.
  final shared = <List<String>>[];

  /// What the sheet says when it closes: the app that was chosen, or nothing.
  var chosenApp = 'signal';

  setUpAll(() {
    RustLib.initMock(api: rust);
    final folder = Directory.systemTemp.createTempSync('rohditor');
    addTearDown(() => folder.deleteSync(recursive: true));
    rust
      ..thumbnailPath = writeThumbnail(folder)
      ..syncRoot = folder;
  });
  setUp(() {
    shared.clear();
    chosenApp = 'signal';
    rust
      ..opened.clear()
      ..fetched.clear()
      ..onFetch = null
      ..missingLut = null
      ..openHold = null;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    const paths = MethodChannel('plugins.flutter.io/path_provider');
    messenger.setMockMethodCallHandler(paths, (_) async => '/cache');
    addTearDown(() => messenger.setMockMethodCallHandler(paths, null));
    const share = MethodChannel('dev.fluttercommunity.plus/share');
    messenger.setMockMethodCallHandler(share, (call) async {
      final paths = (call.arguments as Map)['paths'] as List;
      shared.add([for (final path in paths) '$path'.split('/').last]);
      return chosenApp;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(share, null));
  });

  Finder tile(String name) => find.byWidgetPredicate(
    (widget) => widget is PhotoTile && widget.photo.name == name,
  );

  bool? selected(WidgetTester tester, String name) =>
      tester.widget<PhotoTile>(tile(name)).selected;

  /// Hold the first of the photos, and tap the others.
  Future<void> select(WidgetTester tester, List<String> names) async {
    await tester.longPress(tile(names.first));
    for (final name in names.skip(1)) {
      await tester.tap(tile(name));
    }
    await tester.pumpAndSettle();
  }

  testWidgets('holding a photo selects it, and then taps select', (
    tester,
  ) async {
    rust.photos = [for (final name in 'abc'.split('')) libraryPhoto(name)];
    await showApp(tester);
    await select(tester, ['a', 'c']);
    expect(find.text('2 selected'), findsOneWidget);
    expect(
      [
        for (final name in ['a', 'b', 'c']) selected(tester, name),
      ],
      [true, false, true],
    );
    expect(find.byType(ViewerPage), findsNothing);
    expect(find.byTooltip('OneDrive'), findsNothing);

    await tester.tap(tile('a'));
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
    // Without the last one, nothing is left to select for.
    await tester.tap(tile('c'));
    await tester.pumpAndSettle();
    expect(find.text('Library'), findsOneWidget);
    expect(selected(tester, 'a'), isNull);

    await select(tester, ['b']);
    await tester.tap(find.byTooltip('End selecting'));
    await tester.pumpAndSettle();
    expect(find.text('Library'), findsOneWidget);

    await select(tester, ['b']);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text('Library'), findsOneWidget);
  });

  testWidgets('a selected photo that is gone is not counted', (tester) async {
    rust.photos = [libraryPhoto('a'), libraryPhoto('b')];
    await showApp(tester);
    await select(tester, ['a', 'b']);
    rust.photos = [libraryPhoto('b')];
    final refresh = tester.widget<RefreshIndicator>(
      find.byType(RefreshIndicator),
    );
    await refresh.onRefresh();
    await tester.pumpAndSettle();
    expect(find.text('1 selected'), findsOneWidget);
  });

  testWidgets('the photos are shared together, in the order of the library', (
    tester,
  ) async {
    rust.photos = [for (final name in 'abc'.split('')) libraryPhoto(name)];
    await showApp(tester);
    chosenApp = '';
    await select(tester, ['c', 'a']);
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(shared, [
      ['a.jpg', 'c.jpg'],
    ]);
    expect(rust.opened.every((photo) => photo.isDisposed), isTrue);
    // The sheet was closed without an app, so the user may want to try again.
    expect(find.text('2 selected'), findsOneWidget);

    chosenApp = 'signal';
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(shared, hasLength(2));
    expect(find.text('Library'), findsOneWidget);
  });

  testWidgets('shows how far it is, and can be cancelled', (tester) async {
    rust.photos = [for (final name in 'abc'.split('')) libraryPhoto(name)];
    await showApp(tester);
    await select(tester, ['a', 'b', 'c']);
    final hold = Completer<void>();
    rust.openHold = hold.future;
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(find.text('1 of 3'), findsOneWidget);
    final second = Completer<void>();
    rust.openHold = second.future;
    hold.complete();
    await tester.pumpAndSettle();
    expect(find.text('2 of 3'), findsOneWidget);
    expect(rust.opened.single.isDisposed, isTrue);

    await tester.tap(find.text('Cancel'));
    // The dialog is still on its way out.
    second.complete();
    await tester.pumpAndSettle();
    expect(rust.opened, hasLength(2));
    expect(rust.opened.last.isDisposed, isTrue);
    expect(shared, isEmpty);
    expect(find.text('3 selected'), findsOneWidget);
  });

  testWidgets('downloads photos, and names those that are left out', (
    tester,
  ) async {
    rust.photos = [
      libraryPhoto('a', smartPreview: SmartPreviewStatus.inCloud),
      libraryPhoto('b', smartPreview: SmartPreviewStatus.inCloud),
      libraryPhoto('c', smartPreview: SmartPreviewStatus.missing),
      libraryPhoto('d'),
    ];
    rust.onFetch = () async {
      if (rust.fetched.last == '/photos/b') {
        throw const CloudError(signInRequired: false, message: 'No connection');
      }
    };
    await showApp(tester, synced: true);
    await tester.pumpAndSettle();
    await select(tester, ['a', 'b', 'c', 'd']);
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(rust.fetched, ['/photos/a', '/photos/b', '/photos/d']);
    expect(find.text('2 photos can’t be shared'), findsOneWidget);
    expect(find.text('No connection'), findsOneWidget);
    expect(find.text('No preview'), findsOneWidget);
    expect(shared, isEmpty);
    await tester.tap(find.text('Share the other 2'));
    await tester.pumpAndSettle();
    expect(shared, [
      ['a.jpg', 'd.jpg'],
    ]);
  });

  testWidgets('names photos whose LUT is not on the phone', (tester) async {
    rust
      ..photos = [libraryPhoto('a'), libraryPhoto('b')]
      ..missingLut = 'Faded film';
    await showApp(tester);
    await select(tester, ['a', 'b']);
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(find.text('2 photos will look different'), findsOneWidget);
    expect(find.textContaining('LUT “Faded film”'), findsNWidgets(2));
    expect(shared, isEmpty);
    await tester.tap(find.text('Share anyway'));
    await tester.pumpAndSettle();
    expect(shared, [
      ['a.jpg', 'b.jpg'],
    ]);
  });

  testWidgets('opens no sheet when no photo can be shared', (tester) async {
    rust.photos = [libraryPhoto('a', smartPreview: SmartPreviewStatus.missing)];
    await showApp(tester);
    await select(tester, ['a']);
    await tester.tap(find.byTooltip('Share'));
    await tester.pumpAndSettle();
    expect(find.text('1 photo can’t be shared'), findsOneWidget);
    await tester.tap(find.text('Close'));
    await tester.pumpAndSettle();
    expect(shared, isEmpty);
    expect(find.text('1 selected'), findsOneWidget);
  });
}
