import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';
import 'package:rohditor_mobile/edit/dial.dart';
import 'package:rohditor_mobile/library/photo_tile.dart';
import 'package:rohditor_mobile/main.dart' as app;
import 'package:rohditor_mobile/viewer/photo_view.dart';

/// Folders of the Mac, whose files an app in the simulator can reach.
const _samples = String.fromEnvironment('SAMPLES');
const _screenshots = String.fromEnvironment('SCREENSHOTS');

/// Starts the whole app in the iOS simulator, opens a photo, edits it, and writes a screenshot of
/// each step. `README.md` says how to run it.
void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('shows, opens and edits the sample photos', (tester) async {
    final photos = await _copySamples();
    await app.main();

    Future<void> screenshot(String name) async {
      final png = await binding.takeScreenshot(name);
      await File('$_screenshots/$name.png').writeAsBytes(png);
    }

    final thumbnails = find.descendant(
      of: find.byType(PhotoTile),
      matching: find.byType(Image),
    );
    await _waitFor(
      tester,
      'a thumbnail of each photo',
      () => thumbnails.evaluate().length == photos,
    );
    await screenshot('1-library');

    // Thumbnails are not stretched to fill their place, unlike renders. The first photo has only one
    // photo beside it, which comes after it.
    final opened = find
        .descendant(
          of: find.byType(PhotoView),
          matching: find.byWidgetPredicate(
            (widget) => widget is RawImage && widget.fit == BoxFit.fill,
          ),
        )
        .first;
    await tester.tap(find.byType(PhotoTile).first);
    await _waitFor(
      tester,
      'the opened photo',
      () => opened.evaluate().isNotEmpty,
    );
    await screenshot('2-viewer');

    await tester.tap(find.text('Edit'));
    await _waitFor(
      tester,
      'the dial',
      () => find.byType(Dial).evaluate().isNotEmpty,
    );
    final unedited = tester.widget<RawImage>(opened).image;
    await tester.drag(find.byType(Dial), const Offset(-60, 0));
    // A render that fails takes the photo away, which fails here too.
    await _waitFor(
      tester,
      'the edited photo',
      () => tester.widget<RawImage>(opened).image != unedited,
    );
    await screenshot('3-edit');
  });
}

/// Puts the sample photos where the app looks for them, without edits of an earlier run. Returns
/// how many there are.
Future<int> _copySamples() async {
  final documents = await getApplicationDocumentsDirectory();
  final folder = Directory('${documents.path}/photos');
  if (folder.existsSync()) folder.deleteSync(recursive: true);
  folder.createSync(recursive: true);
  final samples = Directory(_samples)
      .listSync()
      .whereType<File>()
      .where((file) => file.path.endsWith('.rohsmart'));
  for (final file in samples) {
    file.copySync('${folder.path}/${file.uri.pathSegments.last}');
  }
  expect(samples, isNotEmpty);
  return samples.length;
}

/// Lets the app run until [done], and a second more for animations and the last render.
Future<void> _waitFor(
  WidgetTester tester,
  String what,
  bool Function() done,
) async {
  const step = Duration(milliseconds: 100);
  final watch = Stopwatch()..start();
  while (!done()) {
    if (watch.elapsed > const Duration(seconds: 30)) fail('Waited for $what');
    await tester.pump(step);
  }
  for (var waited = Duration.zero; waited < const Duration(seconds: 1);) {
    await tester.pump(step);
    waited += step;
  }
}
