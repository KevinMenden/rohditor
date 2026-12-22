import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/demo_page.dart';
import 'package:rohditor_mobile/main.dart';
import 'package:rohditor_mobile/src/rust/api.dart';
import 'package:rohditor_mobile/src/rust/frb_generated.dart';

/// Stands in for the Rust library, which `flutter test` does not build.
class _FakeRust implements RustLibApi {
  @override
  String crateApiVersion() => '1.2.3';

  @override
  Future<DemoImage> crateApiRenderDemo({
    required int width,
    required int height,
  }) async => DemoImage(rgba: Uint8List(width * height * 4), renderMicros: 1);
}

void main() {
  setUpAll(() => RustLib.initMock(api: _FakeRust()));

  testWidgets('shows the version and the demo image', (tester) async {
    // Decoding pixels happens outside the test's fake clock.
    await tester.runAsync(() async {
      await tester.pumpWidget(const PhoneApp());
      while (tester.widget<RawImage>(find.byType(RawImage)).image == null) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
        await tester.pump();
      }
    });

    expect(find.text('Rohditor 1.2.3'), findsOneWidget);
    final image = tester.widget<RawImage>(find.byType(RawImage)).image!;
    expect((image.width, image.height), (demoWidth, demoHeight));
  });
}
