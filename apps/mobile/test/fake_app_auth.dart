import 'package:flutter_appauth/flutter_appauth.dart';

/// Stands in for Microsoft and the browser.
class FakeAppAuth implements FlutterAppAuth {
  /// Thrown by the next requests instead of an answer.
  Exception? error;

  /// Holds back answers until it completes.
  Future<void>? hold;

  /// Whether answers come with a refresh token.
  bool sendsRefreshToken = true;

  /// How long access tokens last, from [now].
  Duration lifetime = const Duration(hours: 1);
  DateTime now = DateTime(2026);

  final signIns = <AuthorizationTokenRequest>[];

  /// The refresh tokens that were used, in order.
  final refreshedWith = <String?>[];
  int _count = 0;

  Future<AuthorizationTokenResponse> _answer() async {
    await hold;
    final failure = error;
    if (failure != null) throw failure;
    _count++;
    return AuthorizationTokenResponse(
      'access $_count',
      sendsRefreshToken ? 'refresh $_count' : null,
      now.add(lifetime),
      null,
      'Bearer',
      null,
      null,
      null,
    );
  }

  @override
  Future<AuthorizationTokenResponse> authorizeAndExchangeCode(
    AuthorizationTokenRequest request,
  ) {
    signIns.add(request);
    return _answer();
  }

  @override
  Future<TokenResponse> token(TokenRequest request) {
    refreshedWith.add(request.refreshToken);
    return _answer();
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// What the plugin throws when Microsoft or the connection fails.
FlutterAppAuthPlatformException appAuthError(String error, String text) =>
    FlutterAppAuthPlatformException(
      code: 'token_failed',
      platformErrorDetails: FlutterAppAuthPlatformErrorDetails(
        error: error,
        errorDescription: text,
      ),
    );

/// What the plugin throws when the user closes the browser.
final appAuthCancelled = FlutterAppAuthUserCancelledException(
  code: 'authorize_and_exchange_code_failed',
  platformErrorDetails: FlutterAppAuthPlatformErrorDetails(),
);
