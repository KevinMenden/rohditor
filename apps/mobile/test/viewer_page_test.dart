import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

const _photo = Photo(
  rawFile: '/photos/a.ARW',
  name: 'a.ARW',
  rating: 0,
  smartPreview: SmartPreviewStatus.current,
);

/// The photo's width on the test screen in device pixels.
const _fitted = 800;

void main() {
  final rust = FakeRust();

  setUpAll(() => RustLib.initMock(api: rust));
  setUp(() {
    rust.opens = true;
    rust.opened.clear();
  });

  Future<void> show(WidgetTester tester) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = const Size(800, 1600);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(const MaterialApp(home: ViewerPage(photo: _photo)));
  }

  /// Wait until the image of a render with [longEdge] is on the screen.
  Future<void> waitForRender(WidgetTester tester, int longEdge) async {
    // Decoding pixels happens outside the test's fake clock.
    await tester.runAsync(() async {
      for (var tries = 0; tries < 200; tries++) {
        await tester.pump();
        final images = tester.widgetList<RawImage>(find.byType(RawImage));
        if (images.any((image) => image.image?.width == longEdge - 3)) return;
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      fail('no render of $longEdge pixels was shown');
    });
  }

  Future<void> pinchOut(WidgetTester tester) async {
    final center = tester.getCenter(find.byType(InteractiveViewer));
    final left = await tester.startGesture(center - const Offset(20, 0));
    final right = await tester.startGesture(center + const Offset(20, 0));
    for (var step = 0; step < 5; step++) {
      await left.moveBy(const Offset(-10, 0));
      await right.moveBy(const Offset(10, 0));
      await tester.pump();
    }
    await left.up();
    await right.up();
    await tester.pump();
  }

  double scale(WidgetTester tester) => tester
      .widget<InteractiveViewer>(find.byType(InteractiveViewer))
      .transformationController!
      .value
      .getMaxScaleOnAxis();

  testWidgets('renders for the screen first and in full when zoomed in', (
    tester,
  ) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    final photo = rust.opened.single;
    expect(photo.rendered, [_fitted]);

    await pinchOut(tester);
    expect(scale(tester), greaterThan(1.5));
    await waitForRender(tester, 2560);
    expect(photo.rendered, [_fitted, 2560]);

    // The system runs out of memory: back to the size of the screen.
    tester.binding.handleMemoryPressure();
    await waitForRender(tester, _fitted);
    expect(scale(tester), 1);
    expect(photo.rendered, [_fitted, 2560, _fitted]);

    await tester.pumpWidget(const SizedBox());
    expect(photo.isDisposed, isTrue);
  });

  testWidgets('drops a full render that runs out of memory on the way', (
    tester,
  ) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    final photo = rust.opened.single;
    final hold = photo.hold = Completer<void>();
    await pinchOut(tester);
    expect(photo.rendered, [_fitted, 2560]);

    tester.binding.handleMemoryPressure();
    await tester.pump();
    expect(scale(tester), 1);

    hold.complete();
    // Give the late render the time to be decoded and shown, if it were.
    await tester.runAsync(
      () => Future<void>.delayed(const Duration(milliseconds: 100)),
    );
    await tester.pump();
    final image = tester.widget<RawImage>(find.byType(RawImage)).image;
    expect(image?.width, _fitted - 3);
    expect(photo.rendered, [_fitted, 2560]);
  });

  /// Where the photo is on the screen. Without its app bar that is 400 logical pixels wide.
  Rect photoRect(WidgetTester tester) => tester.getRect(find.byType(RawImage));

  testWidgets('a zoomed photo cannot be moved out of the screen', (
    tester,
  ) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    await pinchOut(tester);
    final viewport = tester.getRect(find.byType(InteractiveViewer));
    for (final far in [const Offset(5000, 5000), const Offset(-5000, -5000)]) {
      await tester.dragFrom(viewport.center, far);
      await tester.pumpAndSettle();
      final photo = photoRect(tester);
      expect(photo.width, greaterThan(viewport.width));
      expect(photo.left, lessThanOrEqualTo(viewport.left + 0.01));
      expect(photo.right, greaterThanOrEqualTo(viewport.right - 0.01));
      // It is still lower than the screen, so it stays in the middle.
      expect(photo.height, lessThan(viewport.height));
      expect(photo.center.dy, closeTo(viewport.center.dy, 0.01));
    }
    await waitForRender(tester, 2560);
  });

  testWidgets('turning the phone keeps the zoomed part in the middle', (
    tester,
  ) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    await pinchOut(tester);
    await tester.dragFrom(const Offset(200, 400), const Offset(-60, 0));
    await tester.pumpAndSettle();
    // The part of the photo in the middle of the screen, from 0 to 1.
    double middle() {
      final viewport = tester.getRect(find.byType(InteractiveViewer));
      final photo = photoRect(tester);
      return (viewport.center.dx - photo.left) / photo.width;
    }

    final before = middle();
    final zoom = scale(tester);
    expect(before, greaterThan(0.52));

    tester.view.physicalSize = const Size(1600, 800);
    await tester.pump();
    expect(tester.takeException(), isNull);
    expect(middle(), closeTo(before, 0.001));
    expect(scale(tester), closeTo(zoom, 0.001));
    await waitForRender(tester, 2560);
  });

  testWidgets('says why a photo cannot be opened', (tester) async {
    rust.opens = false;
    await show(tester);
    await tester.pumpAndSettle();
    expect(find.text('The smart preview is damaged'), findsOneWidget);
  });
}
