import 'dart:async';
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/edit/dial.dart';
import 'package:rohditor_mobile/library/thumbnails.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/filmstrip.dart';
import 'package:rohditor_mobile/viewer/hold_detector.dart';
import 'package:rohditor_mobile/viewer/photo_view.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

Photo _photo(
  int number, {
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
}) => Photo(
  rawFile: '/photos/$number.ARW',
  name: '$number.ARW',
  aspectRatio: 2,
  smartPreview: smartPreview,
  otherVersions: 0,
);

/// A sync that only notes the smart previews it is asked for.
class _Sync extends PhotoSync {
  _Sync() : super(account: OneDriveAccount(), root: '', localFolder: '');

  final previews = <String>[];

  /// Called with each of them, in place of the download.
  VoidCallback? onPreview;

  @override
  int photosVersion = 0;

  void bringPhotos() {
    photosVersion++;
    notifyListeners();
  }

  @override
  Future<void> openPreview(Photo photo) async {
    previews.add(photo.name);
    onPreview?.call();
  }
}

/// Swiping between photos, on a screen of 400 x 900.
void main() {
  final rust = FakeRust();
  final changed = <String>[];
  late _Sync sync;

  setUpAll(() {
    RustLib.initMock(api: rust);
    final folder = Directory.systemTemp.createTempSync('rohditor');
    addTearDown(() => folder.deleteSync(recursive: true));
    rust.thumbnailPath = writeThumbnail(folder);
  });
  setUp(() {
    rust
      ..opened.clear()
      ..written.clear();
    changed.clear();
    sync = _Sync();
  });

  /// Let decoded pixels, which come from outside the test's fake clock, and animations arrive.
  Future<void> settle(WidgetTester tester) async {
    for (var round = 0; round < 10; round++) {
      await tester.pump(const Duration(milliseconds: 100));
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 10)),
      );
    }
    await tester.pumpAndSettle();
  }

  Future<void> show(
    WidgetTester tester,
    List<Photo> photos, {
    int first = 0,
  }) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = const Size(800, 1800);
    addTearDown(tester.view.reset);
    rust.photos = photos;
    await tester.pumpWidget(
      MaterialApp(
        home: ViewerPage(
          photos: photos,
          first: first,
          sync: sync,
          thumbnails: Thumbnails('/thumbs'),
          onChanged: (photo) => changed.add(photo.name),
          tileOf: (_) => null,
        ),
      ),
    );
    await settle(tester);
  }

  /// The photos in memory.
  List<String> open() => [
    for (final photo in rust.opened)
      if (!photo.isDisposed) photo.rawFile.split('/').last,
  ];

  const middle = Offset(200, 350);

  Future<void> swipe(WidgetTester tester, double dx) => tester.timedDragFrom(
    middle,
    Offset(dx, 0),
    const Duration(milliseconds: 100),
  );

  /// The view of the photo in the middle.
  Finder current() => find.byWidgetPredicate(
    (widget) => widget is PhotoView && widget.showsProgress,
  );

  TransformationController transform(WidgetTester tester) => tester
      .widget<InteractiveViewer>(
        find.descendant(
          of: current(),
          matching: find.byType(InteractiveViewer),
        ),
      )
      .transformationController!;

  double scale(WidgetTester tester) =>
      transform(tester).value.getMaxScaleOnAxis();

  Future<void> doubleTap(WidgetTester tester, Offset at) async {
    await tester.tapAt(at);
    await tester.pump(kDoubleTapMinTime);
    await tester.tapAt(at);
    await settle(tester);
  }

  testWidgets('a swipe goes to the next and the previous photo', (
    tester,
  ) async {
    await show(tester, [for (var i = 1; i <= 5; i++) _photo(i)], first: 1);
    expect(find.text('2.ARW'), findsOneWidget);
    expect(find.text('2 of 5'), findsOneWidget);
    expect(open(), ['2.ARW', '3.ARW', '1.ARW']);

    // The next photo follows the finger.
    final finger = await tester.startGesture(middle);
    await finger.moveBy(const Offset(-30, 0));
    await finger.moveBy(const Offset(-100, 0));
    await tester.pump();
    final next = find.byType(PhotoView).last;
    expect(tester.getTopLeft(next).dx, closeTo(400 + 16 - 130, 0.01));
    // Held still, it goes back.
    await tester.pump(const Duration(seconds: 1));
    await finger.moveBy(Offset.zero, timeStamp: const Duration(seconds: 1));
    await finger.up(timeStamp: const Duration(seconds: 2));
    await settle(tester);
    expect(find.text('2 of 5'), findsOneWidget);

    await swipe(tester, -100);
    await settle(tester);
    expect(find.text('3.ARW'), findsOneWidget);
    expect(open(), unorderedEquals(['2.ARW', '3.ARW', '4.ARW']));
    await swipe(tester, 100);
    await settle(tester);
    expect(find.text('2.ARW'), findsOneWidget);
    expect(changed, isEmpty);
  });

  testWidgets('the row ends at the first and the last photo', (tester) async {
    await show(tester, [_photo(1), _photo(2)]);
    await swipe(tester, 200);
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);
    await swipe(tester, -200);
    await settle(tester);
    await swipe(tester, -200);
    await settle(tester);
    expect(find.text('2 of 2'), findsOneWidget);
    expect(tester.getTopLeft(current()).dx, 0);
  });

  testWidgets('50 quick swipes always show a picture and keep few in memory', (
    tester,
  ) async {
    await show(tester, [for (var i = 1; i <= 51; i++) _photo(i)]);
    for (var i = 0; i < 50; i++) {
      await swipe(tester, -150);
      // The next one comes while the row still moves.
      await tester.pump(const Duration(milliseconds: 80));
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 5)),
      );
      await tester.pump();
      expect(
        find.descendant(of: current(), matching: find.byType(RawImage)),
        findsWidgets,
      );
      expect(open().length, lessThanOrEqualTo(4), reason: 'one may be closing');
    }
    await settle(tester);
    expect(find.text('51 of 51'), findsOneWidget);
    expect(open(), unorderedEquals(['50.ARW', '51.ARW']));
  });

  testWidgets('a double tap zooms in at its spot and out again', (
    tester,
  ) async {
    await show(tester, [_photo(1)]);
    final spot = tester.getCenter(current()) + const Offset(80, 20);
    final box = tester.getTopLeft(current());
    final before = transform(tester).toScene(spot - box);
    await doubleTap(tester, spot);
    expect(scale(tester), closeTo(2.5, 0.01));
    final after = transform(tester).toScene(spot - box);
    expect(after.dx, closeTo(before.dx, 0.5));
    expect(rust.opened.single.rendered, [800, 2560]);
    expect(find.text('Edit').hitTestable(), findsOneWidget);

    await doubleTap(tester, spot);
    expect(scale(tester), 1);
  });

  testWidgets('a zoomed photo moves, and only its edge leads to the next', (
    tester,
  ) async {
    await show(tester, [_photo(1), _photo(2)]);
    await doubleTap(tester, tester.getCenter(current()));

    // Reaches the right edge, but did not start there.
    await tester.dragFrom(middle, const Offset(-390, 0));
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);
    // Back from the edge, and to it again.
    await tester.dragFrom(middle, const Offset(100, 0));
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);
    await tester.dragFrom(middle, const Offset(-390, 0));
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);

    await swipe(tester, -150);
    await settle(tester);
    expect(find.text('2 of 2'), findsOneWidget);
    await swipe(tester, 150);
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);
    expect(scale(tester), 1, reason: 'it was left');
  });

  testWidgets('a finger that held the photo can still swipe', (tester) async {
    await show(tester, [_photo(1), _photo(2)]);
    final finger = await tester.startGesture(middle);
    await tester.pump(holdDelay);
    await settle(tester);
    expect(find.text('Original'), findsOneWidget);
    for (var step = 0; step < 6; step++) {
      await finger.moveBy(const Offset(-50, 0));
      await tester.pump();
    }
    expect(find.text('Original'), findsNothing);
    await finger.up();
    await settle(tester);
    expect(find.text('2 of 2'), findsOneWidget);
    expect(find.byType(Filmstrip).hitTestable(), findsOneWidget);
  });

  testWidgets('a pinch does not swipe, nor does the finger left of it', (
    tester,
  ) async {
    await show(tester, [_photo(1), _photo(2)]);
    final left = await tester.startGesture(middle - const Offset(80, 0));
    final right = await tester.startGesture(middle + const Offset(80, 0));
    // Together, so that the photo stays at its size.
    for (var step = 0; step < 6; step++) {
      await left.moveBy(const Offset(-20, 0));
      await right.moveBy(const Offset(-20, 0));
      await tester.pump();
    }
    await right.up();
    await left.moveBy(const Offset(-60, 0));
    await left.up();
    await settle(tester);
    expect(find.text('1 of 2'), findsOneWidget);
    expect(tester.getTopLeft(current()).dx, 0);
  });

  testWidgets(
    'a tap hides the bars and the filmstrip, also for the next photo',
    (tester) async {
      await show(tester, [_photo(1), _photo(2)]);
      Future<void> tap() async {
        await tester.tapAt(middle);
        await tester.pump(kDoubleTapTimeout);
        await settle(tester);
      }

      expect(find.byType(Filmstrip).hitTestable(), findsOneWidget);
      await tap();
      expect(find.byType(Filmstrip).hitTestable(), findsNothing);
      expect(find.text('Edit').hitTestable(), findsNothing);
      expect(find.text('1 of 2').hitTestable(), findsNothing);
      await swipe(tester, -150);
      await settle(tester);
      expect(find.byType(Filmstrip).hitTestable(), findsNothing);
      await tap();
      expect(find.byType(Filmstrip).hitTestable(), findsOneWidget);
      expect(find.text('2 of 2').hitTestable(), findsOneWidget);
    },
  );

  testWidgets('the filmstrip goes to other photos and follows the swipes', (
    tester,
  ) async {
    await show(tester, [for (var i = 1; i <= 30; i++) _photo(i)], first: 9);
    final strip = tester.getCenter(find.byType(Filmstrip));
    double offset() => tester
        .state<ScrollableState>(
          find.descendant(
            of: find.byType(Filmstrip),
            matching: find.byType(Scrollable),
          ),
        )
        .position
        .pixels;
    expect(offset(), 9 * 40);

    await tester.tapAt(strip + const Offset(80, 0));
    await settle(tester);
    expect(find.text('12 of 30'), findsOneWidget);
    expect(offset(), 11 * 40);

    // It comes to rest with a photo in the middle.
    await tester.timedDragFrom(
      strip,
      const Offset(130, 0),
      const Duration(seconds: 2),
    );
    await settle(tester);
    expect(offset() % 40, 0);
    expect(offset(), lessThan(11 * 40));
    expect(find.text('${offset() ~/ 40 + 1} of 30'), findsOneWidget);
    expect(open(), hasLength(3));

    final before = offset();
    final finger = await tester.startGesture(middle);
    await finger.moveBy(const Offset(-104, 0));
    await tester.pumpAndSettle();
    expect(offset(), closeTo(before + 10, 0.01), reason: 'a quarter of it');
    await finger.moveBy(const Offset(104, 0));
    await finger.up();
    await settle(tester);
    expect(offset(), before);
    await swipe(tester, -150);
    await settle(tester);
    expect(offset(), before + 40);

    // It can be used while the photos still come to rest.
    await swipe(tester, -150);
    await tester.pump(const Duration(milliseconds: 50));
    expect(offset() % 40, isNot(0));
    await tester.tapAt(strip + const Offset(160, 0));
    await settle(tester);
    final tapped = offset();
    expect(tapped, greaterThanOrEqualTo(before + 160));
    expect(find.text('${tapped ~/ 40 + 1} of 30'), findsOneWidget);

    final semantics = tester.ensureSemantics();
    await tester.pumpAndSettle();
    tester.semantics.increase(find.semantics.byFlag(SemanticsFlag.isSlider));
    await settle(tester);
    expect(offset(), tapped + 40);
    semantics.dispose();
  });

  testWidgets('a change is saved and reported when the photo is left', (
    tester,
  ) async {
    await show(tester, [_photo(1), _photo(2), _photo(3)]);
    await tester.tap(find.text('Edit'));
    await settle(tester);

    // There is no swiping while the photo is edited.
    await swipe(tester, -150);
    await settle(tester);
    expect(find.byType(Dial), findsOneWidget);

    await tester.drag(find.byType(Dial), const Offset(-60, 0));
    await settle(tester);
    expect(rust.written, hasLength(1));
    final hold = Completer<void>();
    rust.writeHold = hold.future;
    addTearDown(() => rust.writeHold = null);
    await tester.tap(find.byTooltip('Undo'));
    await tester.tap(find.text('Done'));
    await settle(tester);
    expect(find.text('1 of 3'), findsOneWidget);
    for (var i = 0; i < 2; i++) {
      await swipe(tester, -150);
      await settle(tester);
    }
    expect(find.text('3 of 3'), findsOneWidget);
    expect(open(), contains('1.ARW'), reason: 'it is still being saved');
    expect(changed, isEmpty);

    // Back beside it, it is not opened from the old sidecar.
    int openings() =>
        rust.opened.where((photo) => photo.rawFile.endsWith('/1.ARW')).length;
    await swipe(tester, 150);
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);
    expect(openings(), 1);

    hold.complete();
    await settle(tester);
    expect(openings(), 2);
    expect(rust.written.last, 'exposure 0.0, contrast 0.0');
    expect(changed, ['1.ARW']);
    expect(open(), unorderedEquals(['1.ARW', '2.ARW', '3.ARW']));
  });

  testWidgets('only a photo that stays open is downloaded', (tester) async {
    const inCloud = SmartPreviewStatus.inCloud;
    await show(tester, [
      _photo(1),
      _photo(2, smartPreview: inCloud),
      _photo(3, smartPreview: inCloud),
    ]);
    expect(sync.previews, ['1.ARW']);
    expect(open(), ['1.ARW']);

    sync.onPreview = () => rust.photos = [_photo(1), _photo(2), _photo(3)];
    for (var i = 0; i < 2; i++) {
      await swipe(tester, -150);
      await tester.pump(const Duration(milliseconds: 200));
    }
    expect(find.text('3 of 3'), findsOneWidget);
    expect(sync.previews, ['1.ARW']);
    expect(find.byTooltip('Share').hitTestable(), findsNothing);
    // The progress indicator turns until the download has begun.
    await tester.pump(const Duration(seconds: 1));
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);
    expect(sync.previews, ['1.ARW', '3.ARW']);
    expect(open(), ['3.ARW']);
  });

  testWidgets('a download that fails is tried again on the way back', (
    tester,
  ) async {
    await show(tester, [
      _photo(1),
      _photo(2, smartPreview: SmartPreviewStatus.inCloud),
    ]);
    Future<void> go(double dx) async {
      await swipe(tester, dx);
      // To rest, and then open for a moment.
      await tester.pump(const Duration(seconds: 1));
      await tester.pump(const Duration(seconds: 1));
      await settle(tester);
    }

    sync.onPreview = () => throw 'No connection';
    await go(-150);
    expect(find.text('No connection'), findsOneWidget);
    // What arrives may be of a newer version, which only shows now.
    sync.onPreview = () {
      rust
        ..photos = [
          _photo(1),
          _photo(2, smartPreview: SmartPreviewStatus.tooNew),
        ]
        ..opens = false;
    };
    addTearDown(() => rust.opens = true);
    await go(150);
    await go(-150);
    expect(sync.previews, ['1.ARW', '2.ARW', '2.ARW']);
    expect(find.text('No connection'), findsNothing);
    expect(find.text('The smart preview is damaged'), findsOneWidget);
  });

  testWidgets('a photo that a sync downloads is loaded without a download', (
    tester,
  ) async {
    await show(tester, [
      _photo(1),
      for (var i = 2; i <= 3; i++)
        _photo(i, smartPreview: SmartPreviewStatus.inCloud),
    ]);
    expect(open(), ['1.ARW']);
    rust.photos = [for (var i = 1; i <= 3; i++) _photo(i)];
    sync.bringPhotos();
    await settle(tester);
    expect(open(), ['1.ARW', '2.ARW']);
    await swipe(tester, -150);
    await settle(tester);
    expect(open(), ['1.ARW', '2.ARW', '3.ARW']);
  });

  testWidgets('a preview that made room for others is loaded once it is back', (
    tester,
  ) async {
    rust.opens = false;
    addTearDown(() => rust.opens = true);
    sync.onPreview = () => rust.opens = sync.previews.contains('2.ARW');
    await show(tester, [_photo(1), _photo(2)]);
    expect(find.text('The smart preview is damaged'), findsWidgets);
    await swipe(tester, -150);
    // To rest, and then open for a moment.
    await tester.pump(const Duration(seconds: 1));
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);
    expect(sync.previews, ['1.ARW', '2.ARW']);
    expect(open(), ['2.ARW']);
    expect(find.text('Edit').hitTestable(), findsOneWidget);
  });

  testWidgets('the name and the place fit with a large font', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await show(tester, [_photo(1), _photo(2)]);
    expect(tester.takeException(), isNull);
    expect(tester.getBottomLeft(find.text('1 of 2')).dy, lessThan(52));
  });

  testWidgets('only the open photo stays when memory runs low', (tester) async {
    await show(tester, [for (var i = 1; i <= 5; i++) _photo(i)], first: 2);
    expect(open(), hasLength(3));
    tester.binding.handleMemoryPressure();
    // Without a frame, as in the background.
    await tester.idle();
    expect(open(), ['3.ARW']);
    await settle(tester);
    expect(open(), ['3.ARW']);
    await swipe(tester, -150);
    await settle(tester);
    expect(open(), unorderedEquals(['3.ARW', '4.ARW', '5.ARW']));
  });
}
