import 'dart:async';
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/edit/adjustment_buttons.dart';
import 'package:rohditor_mobile/edit/adjustment_format.dart';
import 'package:rohditor_mobile/edit/dial.dart';
import 'package:rohditor_mobile/library/thumbnails.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/hold_detector.dart';
import 'package:rohditor_mobile/viewer/viewed_photo.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

const _photo = Photo(
  rawFile: '/photos/a.ARW',
  name: 'a.ARW',
  smartPreview: SmartPreviewStatus.current,
  otherVersions: 0,
);

Photo _changedPhoto({
  int otherVersions = 0,
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
}) => Photo(
  rawFile: _photo.rawFile,
  name: _photo.name,
  smartPreview: smartPreview,
  otherVersions: otherVersions,
);

/// A sync whose results the test makes up.
class _Sync extends PhotoSync {
  _Sync() : super(account: OneDriveAccount(), root: '', localFolder: '');

  @override
  int photosVersion = 0;

  void bringPhotos() {
    photosVersion++;
    notifyListeners();
  }
}

/// The photo's width on the test screen in device pixels.
const _fitted = 800;

void main() {
  final rust = FakeRust();
  var changes = 0;
  late _Sync sync;

  setUpAll(() {
    RustLib.initMock(api: rust);
    final folder = Directory.systemTemp.createTempSync('rohditor');
    addTearDown(() => folder.deleteSync(recursive: true));
    rust.thumbnailPath = writeThumbnail(folder);
  });
  setUp(() {
    rust.opens = true;
    rust.opened.clear();
    rust.editLock = null;
    rust.written.clear();
    rust.writes = true;
    changes = 0;
    rust.outdated = false;
    rust.openHold = null;
    rust.photoNow = _photo;
    sync = _Sync();
  });

  Future<void> show(WidgetTester tester, {Photo photo = _photo}) async {
    tester.view.devicePixelRatio = 2;
    tester.view.physicalSize = const Size(800, 1800);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      MaterialApp(
        home: ViewerPage(
          photos: [photo],
          first: 0,
          sync: sync,
          thumbnails: Thumbnails('/thumbs'),
          onChanged: (_) => changes++,
          tileOf: (_) => null,
        ),
      ),
    );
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

  /// Wait until the version of the edit on the screen is the one on disk, which can be kept.
  Future<void> waitForVersion(WidgetTester tester) async {
    await tester.runAsync(() async {
      for (var tries = 0; tries < 200; tries++) {
        await tester.pump();
        final keep = find.widgetWithText(TextButton, 'Keep this version');
        if (tester.widget<TextButton>(keep).enabled) return;
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      fail('the version was not shown');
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
    // Until it can no longer become a double tap.
    await tester.pump(kDoubleTapMinTime);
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

  group('sharing', () {
    /// What reached the share sheet of the system, which stays open until [closeSheet] completes.
    final shared = <Object?>[];
    late Completer<String> closeSheet;

    setUp(() {
      shared.clear();
      closeSheet = Completer();
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      const paths = MethodChannel('plugins.flutter.io/path_provider');
      messenger.setMockMethodCallHandler(paths, (_) async => '/cache');
      addTearDown(() => messenger.setMockMethodCallHandler(paths, null));
      const share = MethodChannel('dev.fluttercommunity.plus/share');
      messenger.setMockMethodCallHandler(share, (call) {
        shared.add((call.arguments as Map)['paths']);
        return closeSheet.future;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(share, null));
    });

    bool canShare(WidgetTester tester) =>
        tester
            .widget<IconButton>(find.widgetWithIcon(IconButton, Icons.share))
            .onPressed !=
        null;

    Future<void> tapShare(WidgetTester tester) async {
      await tester.runAsync(() async {
        await tester.tap(find.byTooltip('Share'));
        await Future<void>.delayed(const Duration(milliseconds: 50));
      });
      await tester.pump();
    }

    testWidgets('hands the edited photo to other apps, one sheet at a time', (
      tester,
    ) async {
      await show(tester);
      await waitForRender(tester, _fitted);
      final photo = rust.opened.single;
      photo.dragAdjustment(adjustment: Adjustment.exposure, value: 1);

      await tapShare(tester);
      expect(photo.sharedExposures, [1]);
      expect(shared.single, [matches(RegExp(r'^/cache/shared/\d+/a\.jpg$'))]);
      expect(canShare(tester), isFalse);

      // Closed without choosing an app.
      await tester.runAsync(() async => closeSheet.complete(''));
      await tester.pump();
      expect(canShare(tester), isTrue);
      expect(find.byType(SnackBar), findsNothing);
    });

    testWidgets('says so when the photo cannot be written', (tester) async {
      await show(tester);
      await waitForRender(tester, _fitted);
      rust.writes = false;
      await tapShare(tester);
      expect(shared, isEmpty);
      expect(find.text('Could not share: The disk is full'), findsOneWidget);
      expect(canShare(tester), isTrue);
    });

    testWidgets('works for a photo that cannot be edited', (tester) async {
      rust.editLock = EditLock.newerVersion;
      await show(tester);
      await waitForRender(tester, _fitted);
      expect(canShare(tester), isTrue);
    });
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

  /// Open the viewer with its dial.
  Future<FakePhoto> showDial(WidgetTester tester) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    return rust.opened.single;
  }

  group('holding the photo', () {
    const beforeWidth = _fitted - 5;
    const edited = _fitted - 3;

    int? shownWidth(WidgetTester tester) =>
        tester.widget<RawImage>(find.byType(RawImage)).image?.width;

    /// Put a finger down and keep it still for long enough.
    Future<TestGesture> hold(WidgetTester tester) async {
      final finger = await tester.startGesture(
        tester.getCenter(find.byType(InteractiveViewer)),
      );
      await tester.pump(holdDelay);
      await tester.pump();
      return finger;
    }

    /// Give a render the time to be decoded and shown.
    Future<void> settle(WidgetTester tester) async {
      await tester.runAsync(() async {
        for (var tries = 0; tries < 10; tries++) {
          await tester.pump();
          await Future<void>.delayed(const Duration(milliseconds: 10));
        }
      });
      await tester.pump();
    }

    testWidgets('shows the Before until the finger is lifted', (tester) async {
      await show(tester);
      await waitForRender(tester, _fitted);
      final before = photoRect(tester);
      final photo = rust.opened.single;

      var finger = await hold(tester);
      await settle(tester);
      expect(shownWidth(tester), beforeWidth);
      expect(find.text('Original'), findsOneWidget);
      expect(photoRect(tester), before);
      await finger.up();
      await tester.pumpAndSettle();
      expect(shownWidth(tester), edited);
      expect(find.text('Original'), findsNothing);
      expect(find.text('Edit').hitTestable(), findsOneWidget, reason: 'no tap');

      // It is there at once the second time.
      finger = await hold(tester);
      expect(shownWidth(tester), beforeWidth);
      expect(photo.renderedBefores, [_fitted]);

      // Until the system runs out of memory.
      tester.binding.handleMemoryPressure();
      await tester.pump();
      expect(shownWidth(tester), edited);
      await finger.up();
      finger = await hold(tester);
      await settle(tester);
      expect(shownWidth(tester), beforeWidth);
      expect(photo.renderedBefores, [_fitted, _fitted]);
      await finger.up();
      await tester.pumpAndSettle();
    });

    testWidgets('works while editing', (tester) async {
      final photo = await showDial(tester);
      await tester.drag(find.byType(Dial), const Offset(-60, 0));
      await tester.pumpAndSettle();
      await settle(tester);
      final finger = await hold(tester);
      await settle(tester);
      expect(shownWidth(tester), beforeWidth);
      await finger.up();
      await tester.pumpAndSettle();
      expect(shownWidth(tester), edited);
      expect(photo.exposure, greaterThan(0));
      expect(rust.written, hasLength(1));
    });

    testWidgets('a finger that moves or a second one shows the edit', (
      tester,
    ) async {
      await show(tester);
      await waitForRender(tester, _fitted);
      final photo = rust.opened.single;
      final center = tester.getCenter(find.byType(InteractiveViewer));

      // Too early for a hold.
      var finger = await tester.startGesture(center);
      await finger.moveBy(const Offset(0, 30));
      await tester.pump(holdDelay * 2);
      await finger.up();
      finger = await tester.startGesture(center);
      var second = await tester.startGesture(center + const Offset(40, 0));
      await tester.pump(holdDelay * 2);
      await second.up();
      await tester.pump(holdDelay * 2);
      await finger.up();
      expect(photo.renderedBefores, isEmpty);

      // Both also end a hold, and then zoom and move the photo.
      finger = await hold(tester);
      await settle(tester);
      expect(shownWidth(tester), beforeWidth);
      second = await tester.startGesture(center + const Offset(40, 0));
      await tester.pump();
      expect(shownWidth(tester), edited);
      for (var step = 0; step < 5; step++) {
        await second.moveBy(const Offset(20, 0));
        await tester.pump();
      }
      await second.up();
      await finger.up();
      await tester.pump();
      expect(scale(tester), greaterThan(1.5));
      await waitForRender(tester, 2560);

      finger = await hold(tester);
      expect(shownWidth(tester), beforeWidth);
      final left = photoRect(tester).left;
      for (var step = 0; step < 5; step++) {
        await finger.moveBy(const Offset(-20, 0));
        await tester.pump();
      }
      expect(find.text('Original'), findsNothing);
      expect(photoRect(tester).left, lessThan(left));
      await finger.up();
      await tester.pumpAndSettle();
    });

    testWidgets('a Before that is ready too late is not shown', (tester) async {
      await show(tester);
      await waitForRender(tester, _fitted);
      final photo = rust.opened.single;
      final render = photo.hold = Completer<void>();
      final finger = await hold(tester);
      expect(shownWidth(tester), edited);
      expect(find.text('Original'), findsNothing);
      await finger.up();
      render.complete();
      await settle(tester);
      expect(shownWidth(tester), edited);

      final again = await hold(tester);
      expect(shownWidth(tester), beforeWidth);
      expect(photo.renderedBefores, [_fitted]);

      // A sync brings another edit, whose Before may be cropped differently.
      rust.outdated = true;
      sync.bringPhotos();
      await tester.pumpAndSettle();
      expect(find.text('Original'), findsNothing);
      await again.up();
      await tester.pumpAndSettle();
    });
  });

  VoidCallback? pressed(WidgetTester tester, String tooltip) => tester
      .widget<IconButton>(
        find.ancestor(
          of: find.byTooltip(tooltip),
          matching: find.byType(IconButton),
        ),
      )
      .onPressed;

  testWidgets('the dial renders small while it moves and is saved at its end', (
    tester,
  ) async {
    final photo = await showDial(tester);
    // A denser screen, on which the photo is larger than the renders of a drag.
    tester.view.devicePixelRatio = 4;
    tester.view.physicalSize = const Size(1600, 3200);
    await waitForRender(tester, 1600);
    photo.rendered.clear();

    final dial = tester.getCenter(find.byType(Dial));
    final finger = await tester.startGesture(dial);
    await finger.moveBy(const Offset(-40, 0));
    await finger.moveBy(const Offset(-40, 0));
    await waitForRender(tester, dragLongEdge);
    expect(photo.exposure, greaterThan(0));
    expect(photo.rendered.toSet(), {dragLongEdge});
    expect(rust.written, isEmpty);

    await finger.up();
    await waitForRender(tester, 1600);
    final exposure = photo.exposure.toStringAsFixed(1);
    expect(rust.written, ['exposure $exposure, contrast 0.0']);
    // With its button, and large above the dial.
    expect(find.textContaining('+'), findsNWidgets(2));

    // The whole drag is one step.
    await tester.tap(find.byTooltip('Undo'));
    await tester.pumpAndSettle();
    expect(photo.exposure, 0);
    expect(pressed(tester, 'Undo'), isNull);
    await tester.tap(find.byTooltip('Redo'));
    await tester.pumpAndSettle();
    expect(photo.exposure.toStringAsFixed(1), exposure);
    expect(rust.written.length, 3);

    expect(changes, 0);
    await tester.pumpWidget(const SizedBox());
    expect(changes, 1);
    expect(photo.isDisposed, isTrue);
  });

  Future<void> chooseInMenu(WidgetTester tester, String text) async {
    await tester.tap(find.byTooltip('More'));
    await tester.pumpAndSettle();
    await tester.tap(find.text(text));
    await tester.pumpAndSettle();
  }

  testWidgets('one adjustment or all are reset', (tester) async {
    final photo = await showDial(tester);
    Future<void> drag() async {
      await tester.drag(find.byType(Dial), const Offset(-60, 0));
      await tester.pumpAndSettle();
    }

    Future<void> doubleTap() async {
      await tester.tap(find.byType(Dial));
      await tester.pump(const Duration(milliseconds: 100));
      await tester.tap(find.byType(Dial));
      await tester.pumpAndSettle();
    }

    await doubleTap();
    expect(rust.written, isEmpty, reason: 'there is nothing to reset');
    await drag();
    await tester.tap(find.bySemanticsLabel('Contrast').first);
    await tester.pumpAndSettle();
    await drag();
    expect(photo.exposure, greaterThan(0));
    expect(photo.contrast, greaterThan(0));

    await doubleTap();
    expect(photo.contrast, 0);
    expect(photo.exposure, greaterThan(0));
    await tester.tap(find.byTooltip('Undo'));
    await tester.pumpAndSettle();
    expect(photo.contrast, greaterThan(0));

    await chooseInMenu(tester, 'Reset Contrast');
    expect(photo.contrast, 0);
    await chooseInMenu(tester, 'Reset all');
    expect(photo.exposure, 0);
    expect(rust.written.last, 'exposure 0.0, contrast 0.0');
  });

  testWidgets('the dial catches where a reset leads', (tester) async {
    final photo = await showDial(tester);
    final haptics = <Object?>[];
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'HapticFeedback.vibrate') {
          haptics.add(call.arguments);
        }
        return null;
      },
    );
    final finger = await tester.startGesture(
      tester.getCenter(find.byType(Dial)),
    );
    await finger.moveBy(const Offset(-20, 0));
    Future<void> move(double dx) async {
      await finger.moveBy(Offset(dx, 0));
      await tester.pump();
    }

    // Ten points are a tenth of a stop, and the first eight only leave the catch.
    await move(-18);
    expect(photo.exposure, closeTo(0.1, 1e-9));
    await move(-10);
    expect(photo.exposure, closeTo(0.2, 1e-9));
    expect(haptics, everyElement('HapticFeedbackType.selectionClick'));
    haptics.clear();
    await move(25);
    expect(photo.exposure, 0);
    expect(haptics, ['HapticFeedbackType.mediumImpact']);
    await move(5);
    expect(photo.exposure, 0);
    await move(16);
    expect(photo.exposure, closeTo(-0.1, 1e-9));
    await move(5000);
    expect(photo.exposure, -5);
    await finger.up();
    await tester.pumpAndSettle();
    expect(rust.written, ['exposure -5.0, contrast 0.0']);
  });

  testWidgets('the photo gets the room of the controls while the dial moves', (
    tester,
  ) async {
    await showDial(tester);
    final before = tester.getRect(find.byType(InteractiveViewer));
    final dial = tester.getRect(find.byType(Dial));
    final finger = await tester.startGesture(dial.center);
    await finger.moveBy(const Offset(-40, 0));
    await finger.moveBy(const Offset(-40, 0));
    await tester.pumpAndSettle();
    final during = tester.getRect(find.byType(InteractiveViewer));
    expect(during.height, greaterThan(before.height + 100));
    expect(tester.getRect(find.byType(Dial)), dial, reason: 'it stays put');
    expect(find.byTooltip('Undo').hitTestable(), findsNothing);

    await finger.up();
    await tester.pumpAndSettle();
    expect(tester.getRect(find.byType(InteractiveViewer)), before);
    expect(find.byTooltip('Undo').hitTestable(), findsOneWidget);
  });

  testWidgets('the dial also stays put beside the photo', (tester) async {
    await showDial(tester);
    tester.view.physicalSize = const Size(1688, 780);
    await tester.pumpAndSettle();
    final dial = tester.getRect(find.byType(Dial));
    final finger = await tester.startGesture(dial.center);
    await finger.moveBy(const Offset(-40, 0));
    await finger.moveBy(const Offset(-40, 0));
    await tester.pumpAndSettle();
    expect(find.byTooltip('Undo').hitTestable(), findsNothing);
    expect(tester.getRect(find.byType(Dial)), dial);
    await finger.up();
    await tester.pumpAndSettle();
  });

  testWidgets('a screen reader moves the dial', (tester) async {
    final photo = await showDial(tester);
    final semantics = tester.ensureSemantics();
    await tester.pumpAndSettle();
    final dial = find.semantics.byFlag(SemanticsFlag.isSlider);
    expect(dial.evaluate().single.value, '0.00 EV');
    tester.semantics.increase(dial);
    await tester.pumpAndSettle();
    expect(photo.exposure, closeTo(0.1, 1e-9));
    expect(rust.written, hasLength(1));
    semantics.dispose();
  });

  testWidgets('a tap on the photo hides the bars, and back ends the editing', (
    tester,
  ) async {
    await showDial(tester);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byType(Dial), findsNothing);
    expect(find.text('Edit').hitTestable(), findsOneWidget);

    final viewer = find.byType(InteractiveViewer);
    final before = tester.getSize(viewer).height;
    await tester.tap(viewer);
    // It could become a double tap.
    await tester.pump(kDoubleTapTimeout);
    await tester.pumpAndSettle();
    expect(find.text('Edit').hitTestable(), findsNothing);
    expect(tester.getSize(viewer).height, greaterThan(before));
    await tester.tap(viewer);
    // It could become a double tap.
    await tester.pump(kDoubleTapTimeout);
    await tester.pumpAndSettle();
    expect(find.text('Edit').hitTestable(), findsOneWidget);
    expect(rust.opened.single.rendered, [_fitted], reason: 'it only moved');
  });

  testWidgets('a photo that must not be changed has no controls and says why', (
    tester,
  ) async {
    rust.editLock = EditLock.newerVersion;
    await show(tester);
    await waitForRender(tester, _fitted);
    expect(find.textContaining('newer Rohditor'), findsOneWidget);
    expect(find.text('Edit'), findsNothing);
    await tester.pumpWidget(const SizedBox());
    expect(changes, 0);
  });

  testWidgets('the other version can be used, and one is kept', (tester) async {
    rust.photoNow = _changedPhoto(otherVersions: 1);
    await show(tester, photo: rust.photoNow);
    await waitForRender(tester, _fitted);
    rust.outdated = true;
    await tester.tap(find.text('Use the other version'));
    await tester.pumpAndSettle();
    expect(rust.written.single, startsWith('other version, as '));
    expect(rust.opened, hasLength(2));
    expect(rust.opened.first.isDisposed, isTrue);
    await waitForVersion(tester);
    expect(rust.opened.last.rendered, isNotEmpty);

    rust
      ..photoNow = _photo
      ..outdated = false;
    await tester.tap(find.text('Keep this version'));
    await tester.pumpAndSettle();
    expect(rust.written.last, 'this version, not 1');
    expect(find.textContaining('two devices'), findsNothing);
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
    expect(changes, 1);
  });

  testWidgets('only the version on the screen can be kept', (tester) async {
    rust.photoNow = _changedPhoto(otherVersions: 1);
    await show(tester, photo: rust.photoNow);
    await tester.pump();
    final keep = find.widgetWithText(TextButton, 'Keep this version');
    expect(tester.widget<TextButton>(keep).enabled, isFalse);
    await waitForRender(tester, _fitted);
    final hold = Completer<void>();
    rust
      ..outdated = true
      ..openHold = hold.future;
    await tester.tap(find.text('Use the other version'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Keep this version'));
    await tester.pumpAndSettle();
    expect(rust.written, hasLength(1), reason: 'the other one is not shown');

    hold.complete();
    await waitForVersion(tester);
    rust.outdated = false;
    await tester.tap(find.text('Keep this version'));
    await tester.pumpAndSettle();
    expect(rust.written.last, 'this version, not 1');
  });

  testWidgets('a version that a sync replaced is not kept but shown anew', (
    tester,
  ) async {
    rust.photoNow = _changedPhoto(otherVersions: 1);
    await show(tester, photo: rust.photoNow);
    await waitForRender(tester, _fitted);
    // The viewer hears of it only when the whole sync has ended.
    rust.outdated = true;
    await tester.tap(find.text('Keep this version'));
    await tester.pumpAndSettle();
    expect(rust.written, isEmpty);
    expect(rust.opened, hasLength(2));
    expect(find.text('Keep this version'), findsOneWidget);
  });

  testWidgets('a version that cannot be opened cannot be kept', (tester) async {
    rust.photoNow = _changedPhoto(otherVersions: 1);
    await show(tester, photo: rust.photoNow);
    await waitForRender(tester, _fitted);
    rust
      ..outdated = true
      ..opens = false;
    await tester.tap(find.text('Use the other version'));
    await tester.pumpAndSettle();
    expect(find.text('The smart preview is damaged'), findsOneWidget);
    expect(find.text('Keep this version'), findsNothing);
  });

  testWidgets('a photo that a sync changed is shown anew', (tester) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    rust.photoNow = _changedPhoto(otherVersions: 1);
    sync.bringPhotos();
    await tester.pumpAndSettle();
    expect(find.text('Keep this version'), findsOneWidget);
    expect(rust.opened, hasLength(1), reason: 'its edit is the same');

    rust.outdated = true;
    sync.bringPhotos();
    await tester.pumpAndSettle();
    expect(rust.opened, hasLength(2));
    await tester.pumpWidget(const SizedBox());
    await tester.pump();
    expect(rust.opened.every((photo) => photo.isDisposed), isTrue);
    expect(changes, 0);
  });

  testWidgets('a photo that a sync changes while it opens is shown anew', (
    tester,
  ) async {
    final hold = Completer<void>();
    rust.openHold = hold.future;
    await show(tester);
    await tester.pump();
    rust
      ..photoNow = _changedPhoto(otherVersions: 1)
      ..outdated = true;
    sync.bringPhotos();
    await tester.pump();

    hold.complete();
    await waitForRender(tester, _fitted);
    expect(rust.opened, hasLength(2));
    expect(find.text('Keep this version'), findsOneWidget);
  });

  testWidgets('a sync does not take the value of a dial that is held still', (
    tester,
  ) async {
    final photo = await showDial(tester);
    final dial = tester.getCenter(find.byType(Dial));
    final finger = await tester.startGesture(dial);
    await finger.moveBy(const Offset(-40, 0));
    await finger.moveBy(const Offset(-40, 0));
    await tester.pumpAndSettle();

    rust.outdated = true;
    sync.bringPhotos();
    await tester.pumpAndSettle();
    expect(photo.isDisposed, isFalse);

    await finger.up();
    await tester.pumpAndSettle();
    expect(photo.exposure, greaterThan(0));
    final exposure = photo.exposure.toStringAsFixed(1);
    expect(rust.written, ['exposure $exposure, contrast 0.0']);
  });

  testWidgets('a preview that is out of date is pointed out', (tester) async {
    rust.photoNow = _changedPhoto(smartPreview: SmartPreviewStatus.outOfDate);
    await show(tester, photo: rust.photoNow);
    await waitForRender(tester, _fitted);
    expect(find.textContaining('preview is out of date'), findsOneWidget);
    expect(find.textContaining('whose preview it shares'), findsNothing);
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    expect(find.textContaining('preview is out of date'), findsNothing);
  });

  testWidgets('a copy is told that it shares the preview', (tester) async {
    rust.photoNow = Photo(
      rawFile: _photo.rawFile,
      copy: 2,
      name: 'a.ARW, Copy 2',
      smartPreview: SmartPreviewStatus.outOfDate,
      otherVersions: 0,
    );
    await show(tester, photo: rust.photoNow);
    await waitForRender(tester, _fitted);
    expect(find.textContaining('whose preview it shares'), findsOneWidget);
  });

  testWidgets(
    'a LUT that is not on the phone is named until a sync brings it',
    (tester) async {
      rust
        ..photoNow = _photo
        ..missingLut = 'Film';
      await show(tester);
      await waitForRender(tester, _fitted);
      expect(find.textContaining('The LUT "Film" is not'), findsOneWidget);

      rust
        ..missingLut = null
        ..outdated = true;
      sync.bringPhotos();
      await tester.pumpAndSettle();
      expect(find.textContaining('LUT'), findsNothing);
    },
  );

  testWidgets('says when a change could not be saved', (tester) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    rust.writes = false;
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    await tester.drag(find.byType(Dial), const Offset(-60, 0));
    await tester.pumpAndSettle();
    expect(find.text('Could not save: The disk is full'), findsOneWidget);
  });

  testWidgets('the controls fit beside the photo and on a small phone', (
    tester,
  ) async {
    await showDial(tester);
    for (final size in [const Size(1280, 720), const Size(640, 1136)]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      final photo = tester.getRect(find.byType(InteractiveViewer));
      final dial = tester.getRect(find.byType(Dial));
      expect(photo.overlaps(dial), isFalse);
      expect(photo.shortestSide, greaterThan(150));
    }
  });

  testWidgets('editing begins with the exposure every time', (tester) async {
    await showDial(tester);
    Adjustment chosen() =>
        tester.widget<AdjustmentButtons>(find.byType(AdjustmentButtons)).chosen;
    await tester.tap(find.bySemanticsLabel('Contrast'));
    await tester.pumpAndSettle();
    expect(chosen(), Adjustment.contrast);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Edit'));
    await tester.pumpAndSettle();
    expect(chosen(), Adjustment.exposure);
  });

  testWidgets('adjustments that do not fit are scrolled to', (tester) async {
    Adjustment? chosen;
    await tester.pumpWidget(
      MaterialApp(
        home: Center(
          child: SizedBox(
            width: 360,
            child: AdjustmentButtons(
              adjustments: [
                for (final adjustment in Adjustment.values)
                  AdjustmentState(
                    adjustment: adjustment,
                    value: 0,
                    minimum: -1,
                    maximum: 1,
                    neutral: 0,
                    initial: 0,
                    changed: false,
                  ),
              ],
              chosen: Adjustment.exposure,
              onChoose: (adjustment) => chosen = adjustment,
            ),
          ),
        ),
      ),
    );
    // Half of the seventh one shows that there are more.
    final row = tester.getRect(find.byType(AdjustmentButtons));
    final cut = tester.getCenter(find.bySemanticsLabel('Temperature'));
    expect(cut.dx, closeTo(row.right - 6, 1));
    final last = find.bySemanticsLabel('Vignette');
    await tester.ensureVisible(last);
    await tester.pumpAndSettle();
    await tester.tap(last);
    expect(chosen, Adjustment.vignette);
  });

  test('values read as on the desktop', () {
    String text(Adjustment adjustment, double value, {double neutral = 0}) =>
        AdjustmentState(
          adjustment: adjustment,
          value: value,
          minimum: 2000,
          maximum: 25000,
          neutral: neutral,
          initial: neutral,
          changed: true,
        ).text;
    expect(text(Adjustment.exposure, 0.351), '+0.35 EV');
    expect(text(Adjustment.exposure, -0.001), '0.00 EV');
    expect(text(Adjustment.temperature, 5200.4), '5200 K');
    expect(text(Adjustment.saturation, 0.75, neutral: 1), '-25');
    expect(text(Adjustment.tint, 0.004), '0');
  });

  test('temperature moves evenly in mireds', () {
    const state = AdjustmentState(
      adjustment: Adjustment.temperature,
      value: 5200,
      minimum: 2000,
      maximum: 25000,
      neutral: 6500,
      initial: 5000,
      changed: true,
    );
    expect(state.valueAt(0), closeTo(5000, 0.01));
    expect(state.valueAt(state.ticksOf(5200)), closeTo(5200, 0.01));
    // A tick is 5 mireds: 195 instead of 200.
    expect(state.valueAt(1), closeTo(1e6 / 195, 0.01));
    expect(state.valueAt(-1000), 2000);
    expect(state.valueAt(1000), closeTo(25000, 0.01));
    // The lowest temperature is 300 mireds away, the highest only 160.
    expect(state.distance, closeTo((200 - 1e6 / 5200) / 300, 1e-6));
  });
}
