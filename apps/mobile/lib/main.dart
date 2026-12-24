import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'cloud/onedrive_account.dart';
import 'library/library_page.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  final photos = await _photoFolder();
  final cache = await getApplicationCacheDirectory();
  final account = OneDriveAccount();
  unawaited(account.load());
  runApp(
    PhoneApp(
      photoFolder: photos.path,
      thumbnailFolder: '${cache.path}/thumbs',
      account: account,
    ),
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
    required this.account,
  });

  final String photoFolder;
  final String thumbnailFolder;
  final OneDriveAccount account;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Rohditor',
      theme: ThemeData.dark(),
      home: LibraryPage(
        photoFolder: photoFolder,
        thumbnailFolder: thumbnailFolder,
        account: account,
      ),
    );
  }
}
