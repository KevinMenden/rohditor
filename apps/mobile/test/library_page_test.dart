import 'dart:async';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/main.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';
import 'package:rohditor_mobile/viewer/viewer_page.dart';

import 'fake_rust.dart';

Photo _photo(
  String name, {
  int rating = 0,
  PhotoLabel? label,
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
}) => Photo(
  rawFile: '/photos/$name',
  name: name,
  rating: rating,
  label: label,
  smartPreview: smartPreview,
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
    rust.photosHold = null;
    rust.writes = true;
    rust.writeHold = null;
    rust.written.clear();
    rust.thumbnails.clear();
  });

  Future<void> show(WidgetTester tester) async {
    await tester.pumpWidget(
      PhoneApp(
        photoFolder: '/photos',
        thumbnailFolder: '/thumbs',
        account: OneDriveAccount(),
      ),
    );
    await tester.pumpAndSettle();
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

  testWidgets('photos show their marks and the state of their preview', (
    tester,
  ) async {
    rust.photos = [
      _photo('a.ARW', rating: 3, label: PhotoLabel.green),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.outOfDate),
      _photo('c.ARW', smartPreview: SmartPreviewStatus.missing),
      _photo('d.ARW', smartPreview: SmartPreviewStatus.unreadable),
    ];
    await show(tester);
    expect(find.byIcon(Icons.star), findsNWidgets(3));
    expect(tester.widget<Icon>(find.byIcon(Icons.circle)).color, Colors.green);
    expect(find.text('Out of date'), findsOneWidget);
    expect(find.text('No preview'), findsOneWidget);
    expect(find.text('Damaged preview'), findsOneWidget);
    // Only those with a usable smart preview get a thumbnail.
    expect(rust.thumbnails.toSet(), {'/photos/a.ARW', '/photos/b.ARW'});
    expect(find.byType(Image), findsNWidgets(2));
  });

  testWidgets('pulling the grid down reads the folder again', (tester) async {
    rust.photos = [_photo('a.ARW')];
    await show(tester);
    rust.photos = [_photo('a.ARW', rating: 5)];
    await tester.fling(find.byType(GridView), const Offset(0, 300), 1000);
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.star), findsNWidgets(5));
    // The edit may have changed too.
    expect(rust.thumbnails, ['/photos/a.ARW', '/photos/a.ARW']);
  });

  testWidgets('only a photo with a smart preview opens', (tester) async {
    rust.photos = [
      _photo('a.ARW'),
      _photo('b.ARW', smartPreview: SmartPreviewStatus.missing),
    ];
    await show(tester);
    await tester.tap(find.text('No preview'));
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
    rust.photos = [_photo('a.ARW', rating: 5)];
    await refresh.onRefresh();
    slow.complete();
    await first;
    await tester.pumpAndSettle();
    expect(find.byIcon(Icons.star), findsNWidgets(5));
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
      await tester.tap(find.byIcon(Icons.star_border).first);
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
    await tester.tap(find.byIcon(Icons.star_border).at(3));
    rust.photos = [_photo('a.ARW', rating: 4), _photo('b.ARW')];
    rust.thumbnails.clear();
    await tester.pageBack();
    await tester.pumpAndSettle();
    expect(rust.written, ['4 stars']);
    expect(find.byIcon(Icons.star), findsNWidgets(4));
    expect(rust.thumbnails, ['/photos/a.ARW']);
  });
}
