import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/cloud/photo_sync.dart';
import 'package:rohditor_mobile/main.dart';
import 'package:rohditor_mobile/src/rust/api.dart';

Photo libraryPhoto(
  String name, {
  double? aspectRatio,
  SmartPreviewStatus smartPreview = SmartPreviewStatus.current,
  int otherVersions = 0,
}) => Photo(
  rawFile: '/photos/$name',
  name: name,
  aspectRatio: aspectRatio,
  smartPreview: smartPreview,
  otherVersions: otherVersions,
);

/// Start the app, with a chosen cloud folder if [synced].
Future<void> showApp(WidgetTester tester, {bool synced = false}) async {
  FlutterSecureStorage.setMockInitialValues({
    if (synced) ...{
      'onedrive_refresh_token': 'refresh',
      'onedrive_folder': '{"id": "year", "name": "OneDrive/2026"}',
    },
  });
  final account = OneDriveAccount();
  final sync = PhotoSync(
    account: account,
    root: '/cloud',
    localFolder: '/photos',
  );
  addTearDown(sync.dispose);
  await tester.pumpWidget(
    PhoneApp(thumbnailFolder: '/thumbs', account: account, sync: sync),
  );
  await account.load();
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 100));
}
