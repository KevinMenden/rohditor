import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:rohditor_mobile/cloud/onedrive_account.dart';
import 'package:rohditor_mobile/src/rust/api.dart';

import 'fake_app_auth.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late FakeAppAuth appAuth;

  setUp(() {
    FlutterSecureStorage.setMockInitialValues({});
    appAuth = FakeAppAuth();
  });

  /// The account as the app has it after a start.
  Future<OneDriveAccount> start() async {
    final account = OneDriveAccount(appAuth: appAuth, now: () => appAuth.now);
    await account.load();
    return account;
  }

  Future<OneDriveAccount> signedIn() async {
    final account = await start();
    expect(await account.signIn(), isTrue);
    return account;
  }

  test('nobody is signed in at first', () async {
    final account = await start();
    expect(account.loaded, isTrue);
    expect(account.signedIn, isFalse);
    expect(await account.accessToken(), isNull);
    expect(appAuth.refreshedWith, isEmpty);
  });

  test('the sign-in asks for lasting access to files', () async {
    await signedIn();
    final request = appAuth.signIns.single;
    expect(request.scopes, ['Files.ReadWrite', 'offline_access']);
  });

  for (final (platform, redirectUrl) in [
    (TargetPlatform.android, 'io.github.kevinmenden.rohditor://auth'),
    // As Microsoft sends it back.
    (TargetPlatform.iOS, 'io.github.kevinmenden.rohditor://auth/'),
  ]) {
    test('the sign-in on ${platform.name} returns to $redirectUrl', () async {
      debugDefaultTargetPlatformOverride = platform;
      addTearDown(() => debugDefaultTargetPlatformOverride = null);
      await signedIn();
      expect(appAuth.signIns.single.redirectUrl, redirectUrl);
    });
  }

  test('a token is kept until shortly before it expires', () async {
    final account = await signedIn();
    appAuth.now = appAuth.now.add(const Duration(minutes: 54));
    expect(await account.accessToken(), 'access 1');
    expect(appAuth.refreshedWith, isEmpty);

    appAuth.now = appAuth.now.add(const Duration(minutes: 2));
    expect(await account.accessToken(), 'access 2');
    expect(await account.accessToken(), 'access 2');
    expect(appAuth.refreshedWith, ['refresh 1']);
  });

  test('the sign-in and the folder outlast a restart', () async {
    final before = await signedIn();
    await before.chooseFolder(
      const CloudFolder(id: 'A!1', name: 'OneDrive/Photos'),
    );

    final after = await start();
    expect(after.signedIn, isTrue);
    expect(after.folder, const CloudFolder(id: 'A!1', name: 'OneDrive/Photos'));
    expect(await after.accessToken(), 'access 2');

    // The refresh token was replaced by a new one, which is the one stored now.
    await (await start()).accessToken();
    expect(appAuth.refreshedWith, ['refresh 1', 'refresh 2']);
  });

  test('without a new refresh token the old one stays', () async {
    await signedIn();
    appAuth.sendsRefreshToken = false;
    await (await start()).accessToken();
    await (await start()).accessToken();
    expect(appAuth.refreshedWith, ['refresh 1', 'refresh 1']);
  });

  test('requests at the same time share one refresh', () async {
    final account = await signedIn();
    account.rejectAccessToken();
    final tokens = await Future.wait([
      account.accessToken(),
      account.accessToken(),
    ]);
    expect(tokens, ['access 2', 'access 2']);
    expect(appAuth.refreshedWith, hasLength(1));
  });

  test('signing out forgets everything', () async {
    final account = await signedIn();
    await account.chooseFolder(const CloudFolder(id: 'A!1', name: 'Photos'));
    await account.signOut();
    for (final account in [account, await start()]) {
      expect(account.signedIn, isFalse);
      expect(account.folder, isNull);
      expect(await account.accessToken(), isNull);
    }
  });

  test('a folder cannot be chosen after the sign-out', () async {
    final account = await signedIn();
    await account.signOut();
    await account.chooseFolder(const CloudFolder(id: 'A!1', name: 'Photos'));
    expect(account.folder, isNull);
    expect((await start()).folder, isNull);
  });

  test('a refresh that ends after the sign-out is dropped', () async {
    final account = await signedIn();
    account.rejectAccessToken();
    final hold = Completer<void>();
    appAuth.hold = hold.future;
    final token = account.accessToken();
    await account.signOut();
    hold.complete();
    expect(await token, isNull);
    expect(account.signedIn, isFalse);
    expect((await start()).signedIn, isFalse);
  });

  test(
    'a refused refresh asks for a new sign-in, maybe to another account',
    () async {
      final account = await signedIn();
      await account.chooseFolder(const CloudFolder(id: 'A!1', name: 'Photos'));
      account.rejectAccessToken();
      appAuth.error = appAuthError('invalid_grant', 'The token was revoked');
      expect(await account.accessToken(), isNull);
      final restarted = await start();
      expect(restarted.signedIn, isFalse);
      expect(restarted.folder, isNull);
      appAuth.error = null;
      await account.signIn();
      expect(account.folder, isNull);
    },
  );

  test('without a connection the user stays signed in', () async {
    final account = await signedIn();
    account.rejectAccessToken();
    appAuth.error = appAuthError('network', 'Network error');
    await expectLater(
      account.accessToken(),
      throwsA(
        isA<OneDriveException>().having((e) => '$e', 'text', 'Network error'),
      ),
    );
    expect(account.signedIn, isTrue);
    appAuth.error = null;
    expect(await account.accessToken(), 'access 2');
  });

  test('turning back in the browser is no error', () async {
    final account = await start();
    appAuth.error = appAuthCancelled;
    expect(await account.signIn(), isFalse);
    expect(account.signedIn, isFalse);
  });
}
