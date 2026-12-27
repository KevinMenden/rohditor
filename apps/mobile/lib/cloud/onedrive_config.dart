import 'package:flutter/foundation.dart';
import 'package:flutter_appauth/flutter_appauth.dart';

/// Rohditor's app registration at Microsoft. It has no secret: the sign-in is protected by PKCE,
/// which `flutter_appauth` adds.
const oneDriveClientId = '15af36ed-08f5-4a59-9f56-8c1689bbac84';

/// Where the browser goes after the sign-in. The registration has it too, and Android needs its
/// scheme in `android/app/build.gradle.kts`.
///
/// Microsoft answers to an address without a path with a slash at its end. The sign-in library for
/// iOS only takes the exact address back, so it has to ask with the slash. The registration needs
/// both.
String get oneDriveRedirectUrl => defaultTargetPlatform == TargetPlatform.iOS
    ? 'io.github.kevinmenden.rohditor://auth/'
    : 'io.github.kevinmenden.rohditor://auth';

/// `offline_access` gives the refresh token that keeps the user signed in.
const oneDriveScopes = ['Files.ReadWrite', 'offline_access'];

/// `consumers` stands for personal Microsoft accounts, the only ones the registration allows.
const oneDriveEndpoints = AuthorizationServiceConfiguration(
  authorizationEndpoint:
      'https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize',
  tokenEndpoint:
      'https://login.microsoftonline.com/consumers/oauth2/v2.0/token',
);
