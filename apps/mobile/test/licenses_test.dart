import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:rohditor_mobile/about/licenses.dart';

void main() {
  testWidgets('the license page covers the app and its Rust and native code', (
    tester,
  ) async {
    registerLicenses();
    final texts = <String, String>{};
    await tester.runAsync(() async {
      await for (final entry in LicenseRegistry.licenses) {
        final text = entry.paragraphs.map((p) => p.text).join('\n');
        for (final package in entry.packages) {
          texts[package] = text;
        }
      }
    });

    expect(texts['Rohditor'], contains('Mozilla Public License'));
    expect(texts['AppAuth'], contains('Apache License'));
    // Not also a Dart package, whose license Flutter would find by itself.
    expect(texts['wasmtime'], contains('Apache License'));
    expect(texts['libm'], isNot(contains('<copyright holders>')));
  });

  testWidgets('the license page says where the source code is', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => TextButton(
            onPressed: () => openLicenses(context),
            child: const Text('Open'),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Open'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    expect(find.textContaining('github.com/KevinMenden/rohditor'), findsOne);
  });
}
