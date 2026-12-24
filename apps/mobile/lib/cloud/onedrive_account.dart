import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_appauth/flutter_appauth.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import '../src/rust/api.dart';
import 'onedrive_config.dart';

/// Why a sign-in or a new access token failed, as text to show.
class OneDriveException implements Exception {
  const OneDriveException(this.message);

  final String message;

  @override
  String toString() => message;
}

/// The user's OneDrive: the sign-in, and the folder that holds the photos. Both outlast the app,
/// in storage that Android and iOS encrypt.
///
/// Listeners hear when [signedIn] or [folder] changes.
class OneDriveAccount extends ChangeNotifier {
  OneDriveAccount({
    this._appAuth = const FlutterAppAuth(),
    this._storage = const FlutterSecureStorage(),
    this._now = DateTime.now,
  });

  static const _refreshTokenKey = 'onedrive_refresh_token';
  static const _folderKey = 'onedrive_folder';

  /// An access token is replaced this long before it expires, so that it lasts for the request.
  static const _margin = Duration(minutes: 5);

  /// What Microsoft answers when only a new sign-in helps, for example after the user changed the
  /// password or withdrew the permission.
  static const _signInErrors = {
    FlutterAppAuthOAuthError.invalidGrant,
    'interaction_required',
    'consent_required',
  };

  final FlutterAppAuth _appAuth;
  final FlutterSecureStorage _storage;
  final DateTime Function() _now;

  String? _refreshToken;
  String? _accessToken;
  DateTime? _expires;

  /// The request for a new access token that is under way. All who need one wait for the same.
  Future<String?>? _refreshing;

  /// Counts sign-ins and sign-outs, so that a refresh from before one is not kept after it.
  int _session = 0;

  bool _loaded = false;
  CloudFolder? _folder;

  /// Whether [load] is done. The rest is unknown before.
  bool get loaded => _loaded;

  bool get signedIn => _refreshToken != null;

  /// The folder that holds the photos. Its name is the path to show.
  CloudFolder? get folder => _folder;

  /// Read what an earlier run of the app stored.
  Future<void> load() async {
    try {
      _refreshToken = await _storage.read(key: _refreshTokenKey);
      final folder = await _storage.read(key: _folderKey);
      if (folder != null) {
        final {'id': String id, 'name': String name} =
            jsonDecode(folder) as Map<String, dynamic>;
        _folder = CloudFolder(id: id, name: name);
      }
    } finally {
      _loaded = true;
      notifyListeners();
    }
  }

  /// Let the user sign in, in the browser. Returns false if they turned back.
  Future<bool> signIn() async {
    final TokenResponse tokens;
    try {
      tokens = await _appAuth.authorizeAndExchangeCode(
        AuthorizationTokenRequest(
          oneDriveClientId,
          oneDriveRedirectUrl,
          serviceConfiguration: oneDriveEndpoints,
          scopes: oneDriveScopes,
          // The browser may still know an account, which need not be the one to use.
          promptValues: const [Prompt.selectAccount],
        ),
      );
    } on FlutterAppAuthUserCancelledException {
      return false;
    } on PlatformException catch (error) {
      throw OneDriveException('Could not sign in: ${_describe(error)}');
    }
    if (tokens.refreshToken == null) {
      throw const OneDriveException(
        'Could not sign in: Microsoft sent no token',
      );
    }
    _session++;
    _refreshing = null;
    await _keep(tokens);
    notifyListeners();
    return true;
  }

  /// Forget the account and the folder. What the browser knows about the account stays there.
  Future<void> signOut() => _endSession();

  /// Does nothing when nobody is signed in any more: the folder belongs to the account that was.
  Future<void> chooseFolder(CloudFolder folder) async {
    if (!signedIn) return;
    _folder = folder;
    notifyListeners();
    await _storage.write(
      key: _folderKey,
      value: jsonEncode({'id': folder.id, 'name': folder.name}),
    );
  }

  /// A token for requests to OneDrive that is valid now, or null when the user has to sign in.
  /// Throws a [OneDriveException] when there is none for now, such as without a connection.
  ///
  /// This is what Rust asks before every request.
  Future<String?> accessToken() async {
    final expires = _expires;
    if (expires != null && _now().isBefore(expires.subtract(_margin))) {
      return _accessToken;
    }
    final refreshToken = _refreshToken;
    if (refreshToken == null) return null;
    final running = _refreshing;
    if (running != null) return running;
    final refresh = _refresh(refreshToken);
    _refreshing = refresh;
    try {
      return await refresh;
    } finally {
      if (_refreshing == refresh) _refreshing = null;
    }
  }

  /// Ask for a new access token next time, because OneDrive refused this one.
  void rejectAccessToken() {
    _accessToken = null;
    _expires = null;
  }

  Future<String?> _refresh(String refreshToken) async {
    final session = _session;
    final TokenResponse tokens;
    try {
      tokens = await _appAuth.token(
        TokenRequest(
          oneDriveClientId,
          oneDriveRedirectUrl,
          serviceConfiguration: oneDriveEndpoints,
          scopes: oneDriveScopes,
          refreshToken: refreshToken,
        ),
      );
    } on PlatformException catch (error) {
      if (session != _session) return null;
      if (error is FlutterAppAuthPlatformException &&
          _signInErrors.contains(error.platformErrorDetails.error)) {
        await _endSession();
        return null;
      }
      throw OneDriveException(_describe(error));
    }
    if (session != _session) return null;
    await _keep(tokens);
    return tokens.accessToken;
  }

  /// Microsoft sends a new refresh token with most answers, which replaces the old one.
  Future<void> _keep(TokenResponse tokens) async {
    _accessToken = tokens.accessToken;
    _expires = tokens.accessTokenExpirationDateTime;
    final refreshToken = tokens.refreshToken;
    if (refreshToken == null) return;
    _refreshToken = refreshToken;
    await _storage.write(key: _refreshTokenKey, value: refreshToken);
  }

  /// The folder goes too, because the next sign-in may be to another account.
  Future<void> _endSession() async {
    _session++;
    _refreshing = null;
    _refreshToken = null;
    _folder = null;
    rejectAccessToken();
    notifyListeners();
    await _storage.delete(key: _refreshTokenKey);
    await _storage.delete(key: _folderKey);
  }
}

String _describe(PlatformException error) {
  final description = error is FlutterAppAuthPlatformException
      ? error.platformErrorDetails.errorDescription
      : null;
  return description ?? error.message ?? error.code;
}
