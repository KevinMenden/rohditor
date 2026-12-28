import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/edit/dial.dart';
import 'package:rohditor_mobile/library/photo_tile.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/photo_view.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';
import 'show_app.dart';

/// The way of a photo between the library and the viewer, on a screen of 400 x 900 or sideways.
void main() {
  final rust = FakeRust();

  setUpAll(() {
    RustLib.initMock(api: rust);
    final folder = Directory.systemTemp.createTempSync('rohditor');
    addTearDown(() => folder.deleteSync(recursive: true));
    rust.thumbnailPath = writeThumbnail(folder);
  });
  setUp(() {
    rust.opened.clear();
    // As wide as the fake photo is once it is open.
    rust.photos = [
      for (var i = 0; i < 100; i++) libraryPhoto('$i', aspectRatio: 2),
    ];
  });

  Finder tile(int index) => find.byWidgetPredicate(
    (widget) => widget is PhotoTile && widget.photo.name == '$index',
  );

  /// Where the picture of the open photo is on the screen.
  Rect picture(WidgetTester tester) {
    final view = find.byWidgetPredicate(
      (widget) => widget is PhotoView && widget.showsProgress,
    );
    final inside = find.descendant(
      of: find.descendant(of: view, matching: find.byType(InteractiveViewer)),
      matching: find.byType(SizedBox),
    );
    return tester.getRect(inside.first);
  }

  void expectClose(Rect actual, Rect expected, {double within = 1}) {
    for (final (a, b) in [
      (actual.left, expected.left),
      (actual.top, expected.top),
      (actual.right, expected.right),
      (actual.bottom, expected.bottom),
    ]) {
      expect(a, closeTo(b, within), reason: '$actual is not $expected');
    }
  }

  Future<void> library(
    WidgetTester tester, {
    Size size = const Size(400, 900),
  }) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = size * 2;
    tester.view.padding = const FakeViewPadding(top: 80, bottom: 40);
    addTearDown(tester.view.reset);
    await showApp(tester);
  }

  /// Wait until the photo is loaded and at rest.
  Future<void> settle(WidgetTester tester) async {
    for (var round = 0; round < 10; round++) {
      await tester.pump(const Duration(milliseconds: 100));
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 5)),
      );
    }
    await tester.pumpAndSettle();
  }

  Future<void> open(WidgetTester tester, int index) async {
    await tester.tap(tile(index));
    await settle(tester);
    expect(find.byType(ViewerPage), findsOneWidget);
  }

  /// The steps of the picture until the page is closed.
  Future<List<Rect>> close(WidgetTester tester) async {
    final steps = <Rect>[];
    while (find.byType(ViewerPage).evaluate().isNotEmpty) {
      steps.add(picture(tester));
      expect(steps.length, lessThan(100), reason: 'it does not close');
      await tester.pump(const Duration(milliseconds: 10));
    }
    return steps;
  }

  for (final (name, size) in [
    ('upright', const Size(400, 900)),
    ('sideways', const Size(900, 400)),
  ]) {
    testWidgets('a photo grows out of its tile and goes back, $name', (
      tester,
    ) async {
      await library(tester, size: size);
      final place = tester.getRect(tile(4));
      await tester.tap(tile(4));
      await tester.pump();
      await tester.pump();
      expectClose(picture(tester), place);
      expect(
        find.descendant(
          of: find.byType(PhotoView).first,
          matching: find.byType(Image),
        ),
        findsOneWidget,
      );
      await tester.pump(const Duration(milliseconds: 100));
      expect(picture(tester).width, greaterThan(place.width + 1));
      await settle(tester);
      final rest = picture(tester);
      expect(rest.size.aspectRatio, closeTo(2, 0.01));
      expect(rest.center.dx, closeTo(size.width / 2, 1));

      await tester.tap(find.byTooltip('Back'));
      await tester.pump();
      final steps = await close(tester);
      expectClose(steps.first, rest);
      // The library may have scrolled to show the whole tile.
      expectClose(steps.last, tester.getRect(tile(4)), within: 2);
      // The tile is there in the same frame.
      expect(tester.widget<PhotoTile>(tile(4)).away, isFalse);
    });
  }

  testWidgets('it closes to the tile of the photo that is open by then', (
    tester,
  ) async {
    await library(tester);
    await open(tester, 1);
    for (var i = 0; i < 30; i++) {
      await tester.timedDragFrom(
        const Offset(200, 400),
        const Offset(-150, 0),
        const Duration(milliseconds: 100),
      );
      await settle(tester);
    }
    expect(find.text('32 of 100'), findsOneWidget);
    expect(tile(31), findsNothing);
    await tester.tap(find.byTooltip('Back'));
    await tester.pump();
    final steps = await close(tester);
    final place = tester.getRect(tile(31));
    expectClose(steps.last, place, within: 2);
    // Below the header and on the screen.
    expect(place.top, greaterThanOrEqualTo(40 + 52));
    expect(place.bottom, lessThanOrEqualTo(900 - 20));
  });

  testWidgets('it fades out when its tile is gone', (tester) async {
    await library(tester);
    await open(tester, 1);
    final rest = picture(tester);
    rust.photos = [libraryPhoto('0')];
    final refresh = tester.widget<RefreshIndicator>(
      find.byType(RefreshIndicator, skipOffstage: false),
    );
    await refresh.onRefresh();
    await tester.pump();
    await tester.tap(find.byTooltip('Back'));
    await tester.pump();
    final steps = await close(tester);
    expect(steps.length, greaterThan(5));
    expectClose(steps.last, rest);
  });

  testWidgets('it fades where motion is reduced', (tester) async {
    tester.platformDispatcher.accessibilityFeaturesTestValue =
        const FakeAccessibilityFeatures(reduceMotion: true);
    addTearDown(tester.platformDispatcher.clearAccessibilityFeaturesTestValue);
    await library(tester);
    await tester.tap(tile(1));
    await tester.pump();
    await tester.pump();
    expect(picture(tester).width, 400);
    await settle(tester);
    await tester.tap(find.byTooltip('Back'));
    await tester.pump();
    final steps = await close(tester);
    expect(steps.length, greaterThan(5));
    expect(steps.last.width, 400);
  });

  testWidgets('a swipe down closes it, and letting go early does not', (
    tester,
  ) async {
    await library(tester);
    final place = tester.getRect(tile(1));
    await open(tester, 1);
    final rest = picture(tester);
    final finger = await tester.startGesture(rest.center);
    for (var step = 0; step < 4; step++) {
      await finger.moveBy(const Offset(2, 20));
      await tester.pump(const Duration(milliseconds: 100));
    }
    // It follows the finger and gets smaller, and the library is behind it.
    expect(picture(tester).center.dy, closeTo(rest.center.dy + 70, 15));
    expect(picture(tester).width, lessThan(rest.width - 10));
    expect(tile(5).hitTestable(at: Alignment.center), findsNothing);
    expect(tile(5), findsOneWidget);
    expect(tester.widget<PhotoTile>(tile(1)).away, isTrue);
    await finger.up();
    await settle(tester);
    expectClose(picture(tester), rest);
    expect(tile(5), findsNothing, reason: 'the library is not drawn');

    final second = await tester.startGesture(rest.center);
    for (var step = 0; step < 8; step++) {
      await second.moveBy(const Offset(0, 20));
      await tester.pump(const Duration(milliseconds: 100));
    }
    final dragged = picture(tester);
    await second.up();
    await tester.pump();
    final steps = await close(tester);
    expectClose(steps.first, dragged);
    expectClose(steps.last, place, within: 2);
    expect(rust.opened.every((photo) => photo.isDisposed), isTrue);
  });

  testWidgets('going back while a finger drags it only closes the viewer', (
    tester,
  ) async {
    await library(tester);
    await open(tester, 1);
    final finger = await tester.startGesture(picture(tester).center);
    for (var step = 0; step < 8; step++) {
      await finger.moveBy(const Offset(0, 20));
      await tester.pump(const Duration(milliseconds: 100));
    }
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    await finger.up();
    await tester.pumpAndSettle();
    expect(find.byType(ViewerPage), findsNothing);
    expect(find.text('Library'), findsOneWidget);
  });

  testWidgets('a flick closes it, but not while zoomed in or editing', (
    tester,
  ) async {
    await library(tester);
    await open(tester, 1);
    final middle = picture(tester).center;
    Future<void> flick() async {
      await tester.timedDragFrom(
        middle,
        const Offset(0, 80),
        const Duration(milliseconds: 60),
      );
      await settle(tester);
    }

    Future<void> doubleTap() async {
      await tester.tapAt(middle);
      await tester.pump(kDoubleTapMinTime);
      await tester.tapAt(middle);
      await settle(tester);
    }

    await doubleTap();
    await flick();
    expect(find.byType(ViewerPage), findsOneWidget);
    await doubleTap();
    await tester.tap(find.text('Edit'));
    await settle(tester);
    await flick();
    expect(find.byType(Dial), findsOneWidget);
    await tester.tap(find.text('Done'));
    await settle(tester);
    await flick();
    expect(find.byType(ViewerPage), findsNothing);
  });

  testWidgets('a zoomed photo goes back to its tile too', (tester) async {
    await library(tester);
    final place = tester.getRect(tile(1));
    await open(tester, 1);
    final spot = picture(tester).center + const Offset(60, 10);
    await tester.tapAt(spot);
    await tester.pump(kDoubleTapMinTime);
    await tester.tapAt(spot);
    await settle(tester);
    expect(picture(tester).width, closeTo(1000, 1));
    await tester.tap(find.byTooltip('Back'));
    await tester.pump();
    final steps = await close(tester);
    expectClose(steps.last, place, within: 4);
  });

  testWidgets('on iOS, a swipe from the left edge goes back', (tester) async {
    await library(tester);
    await open(tester, 3);
    Future<void> swipe(double from) async {
      await tester.timedDragFrom(
        Offset(from, 400),
        const Offset(200, 0),
        const Duration(milliseconds: 200),
      );
      await settle(tester);
    }

    await swipe(100);
    expect(find.text('3 of 100'), findsOneWidget);
    await swipe(5);
    expect(find.byType(ViewerPage), findsNothing);
  }, variant: TargetPlatformVariant.only(TargetPlatform.iOS));
}
