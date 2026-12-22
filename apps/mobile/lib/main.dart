import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'library/library_page.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  final photos = await _photoFolder();
  final cache = await getApplicationCacheDirectory();
  runApp(
    PhoneApp(photoFolder: photos.path, thumbnailFolder: '${cache.path}/thumbs'),
  );
}

/// Where smart previews and sidecars are read from until the app can sync: a folder that a
/// computer can write to over USB (`README.md` says how).
Future<Directory> _photoFolder() async {
  final shared = Platform.isAndroid
      ? await getExternalStorageDirectory()
      : null;
  final base = shared ?? await getApplicationDocumentsDirectory();
  return Directory('${base.path}/photos').create(recursive: true);
}

class PhoneApp extends StatelessWidget {
  const PhoneApp({
    super.key,
    required this.photoFolder,
    required this.thumbnailFolder,
  });

  final String photoFolder;
  final String thumbnailFolder;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Rohditor',
      theme: ThemeData.dark(),
      home: LibraryPage(
        photoFolder: photoFolder,
        thumbnailFolder: thumbnailFolder,
      ),
    );
  }
}
