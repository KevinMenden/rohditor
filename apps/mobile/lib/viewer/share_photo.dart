import 'package:path_provider/path_provider.dart';
import 'package:share_plus/share_plus.dart';

import '../src/rust/open_photo.dart';

/// Let the user send [photo] with its edits to another app, as a JPEG at the full size of its smart
/// preview. Completes when the system's share sheet closes.
Future<void> sharePhoto(OpenPhoto photo) async {
  final cache = await getTemporaryDirectory();
  final jpeg = await photo.writeJpeg(folder: '${cache.path}/shared');
  await SharePlus.instance.share(
    ShareParams(files: [XFile(jpeg, mimeType: 'image/jpeg')]),
  );
}
