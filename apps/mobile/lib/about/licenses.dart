import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

/// Libraries under the Apache License 2.0 that neither Flutter nor the list of Rust crates knows
/// about: those that the plugins bring from Maven and CocoaPods, and Rust's own.
const _apacheLibraries = [
  'AndroidX',
  'AppAuth',
  'Kotlin',
  'Rust standard library',
  'Tink',
];

/// Add what Flutter does not find by itself to the license page: the app's own license and those
/// of its Rust code and native libraries. `scripts/phone-app-licenses.sh` writes the texts.
void registerLicenses() => LicenseRegistry.addLicense(_licenses);

Stream<LicenseEntry> _licenses() async* {
  Future<String> load(String name) =>
      rootBundle.loadString('assets/licenses/$name', cache: false);

  yield LicenseEntryWithLineBreaks(['Rohditor'], await load('mpl-2.0.txt'));
  yield LicenseEntryWithLineBreaks(
    _apacheLibraries,
    await load('apache-2.0.txt'),
  );
  yield LicenseEntryWithLineBreaks(['Zstandard'], await load('zstandard.txt'));
  yield LicenseEntryWithLineBreaks([
    'Protocol Buffers',
  ], await load('protobuf.txt'));
  final crates = jsonDecode(await load('rust_crates.json')) as List<Object?>;
  for (final entry in crates.cast<Map<String, Object?>>()) {
    yield LicenseEntryWithLineBreaks(
      (entry['packages']! as List<Object?>).cast<String>(),
      entry['text']! as String,
    );
  }
}

/// Open the page with the licenses of the app and of the libraries in it.
void openLicenses(BuildContext context) => showLicensePage(
  context: context,
  applicationName: 'Rohditor',
  applicationLegalese:
      'This app is free software under the Mozilla Public License 2.0.\n'
      'Source code: https://github.com/KevinMenden/rohditor',
);
