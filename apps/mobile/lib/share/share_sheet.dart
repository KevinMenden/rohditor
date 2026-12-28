import 'dart:io';

import 'package:path_provider/path_provider.dart';
import 'package:share_plus/share_plus.dart';

import '../src/rust/open_photo.dart';

/// Delete the JPEGs of earlier shares, and return a folder of its own for the next one. It is created
/// with its first file.
Future<String> newShareFolder() async {
  final all = Directory('${(await getTemporaryDirectory()).path}/shared');
  if (all.existsSync()) all.deleteSync(recursive: true);
  return '${all.path}/${DateTime.now().microsecondsSinceEpoch}';
}

/// Let the user send these files to another app. Completes when the system's share sheet closes, with
/// whether an app was chosen.
Future<bool> openShareSheet(List<String> jpegs) async {
  final result = await SharePlus.instance.share(
    ShareParams(
      files: [for (final jpeg in jpegs) XFile(jpeg, mimeType: 'image/jpeg')],
    ),
  );
  return result.status != ShareResultStatus.dismissed;
}

/// Let the user send [photo] with its edits to another app, as a JPEG at the full size of its smart
/// preview.
Future<void> shareOpenPhoto(OpenPhoto photo) async {
  final jpeg = await photo.writeJpeg(folder: await newShareFolder());
  await openShareSheet([jpeg]);
}
