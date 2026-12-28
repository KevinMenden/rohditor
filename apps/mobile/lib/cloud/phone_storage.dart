import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// Where the sign-in and the settings of the sync outlast the app. Android and iOS encrypt it.
///
/// On the iPhone it can also be read while the phone is locked, as the background sync needs, but
/// not between a restart and the first time that the phone is unlocked.
const phoneStorage = FlutterSecureStorage(
  iOptions: IOSOptions(accessibility: KeychainAccessibility.first_unlock),
);
