import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/edit/adjustment_format.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

const _photo = Photo(
  rawFile: '/photos/a.ARW',
  name: 'a.ARW',
  rating: 0,
  smartPreview: SmartPreviewStatus.current,
  otherVersions: 0,
);

Photo _changedPhoto({
  int rating = 0,
  int otherVersions = 0,
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
}) => Photo(
  rawFile: _photo.rawFile,
  name: _photo.name,
  rating: rating,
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

  setUpAll(() => RustLib.initMock(api: rust));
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
        home: ViewerPage(photo: photo, sync: sync, onChanged: () => changes++),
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
      expect(shared, [
        ['/cache/shared/a.jpg'],
      ]);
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

  /// Open the viewer with its sliders.
  Future<FakePhoto> showSliders(WidgetTester tester) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    await tester.tap(find.byTooltip('Edit'));
    await tester.pumpAndSettle();
    return rust.opened.single;
  }

  VoidCallback? pressed(WidgetTester tester, String tooltip) => tester
      .widget<IconButton>(
        find.ancestor(
          of: find.byTooltip(tooltip),
          matching: find.byType(IconButton),
        ),
      )
      .onPressed;

  testWidgets('a slider renders small while it moves and is saved at its end', (
    tester,
  ) async {
    final photo = await showSliders(tester);
    // A denser screen, on which the photo is larger than the renders of a drag.
    tester.view.devicePixelRatio = 4;
    tester.view.physicalSize = const Size(1600, 3200);
    await waitForRender(tester, 1600);
    photo.rendered.clear();

    final slider = tester.getCenter(find.byType(Slider));
    final finger = await tester.startGesture(slider);
    await finger.moveBy(const Offset(40, 0));
    await finger.moveBy(const Offset(40, 0));
    await waitForRender(tester, dragLongEdge);
    expect(photo.exposure, greaterThan(0));
    expect(photo.rendered.toSet(), {dragLongEdge});
    expect(rust.written, isEmpty);

    await finger.up();
    await waitForRender(tester, 1600);
    final exposure = photo.exposure.toStringAsFixed(1);
    expect(rust.written, ['exposure $exposure, contrast 0.0']);
    expect(find.textContaining('+'), findsOneWidget);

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

  testWidgets('one slider or all are reset', (tester) async {
    final photo = await showSliders(tester);
    expect(pressed(tester, 'Reset Exposure'), isNull);
    Future<void> drag() async {
      await tester.drag(find.byType(Slider), const Offset(60, 0));
      await tester.pumpAndSettle();
    }

    await drag();
    await tester.tap(find.widgetWithText(ChoiceChip, 'Contrast'));
    await tester.pumpAndSettle();
    await drag();
    expect(photo.exposure, greaterThan(0));
    expect(photo.contrast, greaterThan(0));

    await tester.tap(find.byTooltip('Reset Contrast'));
    await tester.pumpAndSettle();
    expect(photo.contrast, 0);
    expect(photo.exposure, greaterThan(0));
    await tester.tap(find.text('Reset all'));
    await tester.pumpAndSettle();
    expect(photo.exposure, 0);
    expect(rust.written.last, 'exposure 0.0, contrast 0.0');
  });

  testWidgets('stars and labels are set, and taken away by a second tap', (
    tester,
  ) async {
    await show(tester);
    await waitForRender(tester, _fitted);
    final semantics = tester.ensureSemantics();
    for (final mark in ['4 stars', '2 stars', '2 stars']) {
      await tester.tap(find.bySemanticsLabel(mark));
      await tester.pumpAndSettle();
    }
    for (final mark in ['green label', 'red label', 'red label']) {
      await tester.tap(find.bySemanticsLabel(mark));
      await tester.pumpAndSettle();
    }
    semantics.dispose();
    expect(rust.written, [
      '4 stars',
      '2 stars',
      '0 stars',
      'green label',
      'red label',
      'null label',
    ]);
  });

  testWidgets('a photo that must not be changed has no controls and says why', (
    tester,
  ) async {
    rust.editLock = EditLock.newerVersion;
    await show(tester);
    await waitForRender(tester, _fitted);
    expect(find.textContaining('newer Rohditor'), findsOneWidget);
    expect(find.byTooltip('Edit'), findsNothing);
    expect(find.byIcon(Icons.star_border), findsNothing);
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
    rust.photoNow = _changedPhoto(rating: 3);
    sync.bringPhotos();
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.star), findsNWidgets(3));
    expect(rust.opened, hasLength(1), reason: 'only its rating changed');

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

  testWidgets('a sync does not take the value of a slider that is held still', (
    tester,
  ) async {
    final photo = await showSliders(tester);
    final slider = tester.getCenter(find.byType(Slider));
    final finger = await tester.startGesture(slider);
    await finger.moveBy(const Offset(40, 0));
    await finger.moveBy(const Offset(40, 0));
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
    await tester.tap(find.byTooltip('Edit'));
    await tester.pumpAndSettle();
    expect(find.textContaining('preview is out of date'), findsNothing);
  });

  testWidgets('a copy is told that it shares the preview', (tester) async {
    rust.photoNow = Photo(
      rawFile: _photo.rawFile,
      copy: 2,
      name: 'a.ARW, Copy 2',
      rating: 0,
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
    await tester.tap(find.byIcon(Icons.star_border).first);
    await tester.pumpAndSettle();
    expect(find.text('Could not save: The disk is full'), findsOneWidget);
  });

  testWidgets('the controls fit beside the photo and on a small phone', (
    tester,
  ) async {
    await showSliders(tester);
    for (final size in [const Size(1280, 720), const Size(640, 1136)]) {
      tester.view.physicalSize = size;
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      final photo = tester.getRect(find.byType(InteractiveViewer));
      final slider = tester.getRect(find.byType(Slider));
      expect(photo.overlaps(slider), isFalse);
      expect(photo.shortestSide, greaterThan(150));
    }
  });

  test('values read as on the desktop', () {
    String text(Adjustment adjustment, double value, {double neutral = 0}) =>
        AdjustmentState(
          adjustment: adjustment,
          value: value,
          minimum: 2000,
          maximum: 25000,
          neutral: neutral,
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
      changed: true,
    );
    expect(state.valueAt(0), closeTo(2000, 0.01));
    expect(state.valueAt(1), closeTo(25000, 0.01));
    expect(state.valueAt(state.position), closeTo(5200, 0.01));
    // 270 mireds, half way between 500 and 40.
    expect(state.valueAt(0.5), closeTo(1e6 / 270, 0.01));
  });
}
