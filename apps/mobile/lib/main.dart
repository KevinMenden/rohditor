import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';

import 'about/licenses.dart';
import 'cloud/background_sync.dart';
import 'cloud/onedrive_account.dart';
import 'cloud/photo_sync.dart';
import 'library/library_page.dart';
import 'look/app_theme.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  registerLicenses();
  await RustLib.init();
  final photos = await _photoFolder();
  final cache = await getApplicationCacheDirectory();
  final account = OneDriveAccount();
  final sync = PhotoSync(
    account: account,
    root: await syncRoot(),
    localFolder: photos.path,
  );
  unawaited(sync.load());
  // Before the account, whose folder starts a sync, so that one in the background makes way.
  if (Platform.isAndroid) {
    BackgroundSync(account: account, sync: sync).start();
  }
  unawaited(account.load());
  runApp(
    PhoneApp(
      thumbnailFolder: '${cache.path}/thumbs',
      account: account,
      sync: sync,
    ),
  );
}

/// Where smart previews and sidecars are read from while no OneDrive folder is chosen: a folder
/// that a computer can write to over USB (`README.md` says how).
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
    required this.thumbnailFolder,
    required this.account,
    required this.sync,
  });

  final String thumbnailFolder;
  final OneDriveAccount account;
  final PhotoSync sync;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'Rohditor',
      debugShowCheckedModeBanner: false,
      theme: appTheme(),
      home: LibraryPage(
        thumbnailFolder: thumbnailFolder,
        account: account,
        sync: sync,
      ),
    );
  }
}
