import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:path_provider/path_provider.dart';

import '../src/rust/api.dart';
import '../src/rust/cloud_sync.dart';
import 'background_log.dart';
import 'onedrive_account.dart';
import 'phone_storage.dart';

/// This phone in the names of the conflict copies it makes.
final deviceName = Platform.isIOS ? 'iPhone' : 'Android phone';

/// Where the synced photos of all cloud folders are.
Future<String> syncRoot() async =>
    '${(await getApplicationSupportDirectory()).path}/cloud';

/// Keeps the photos on the phone the same as the chosen OneDrive folder while the app is open. While
/// it is not, [SyncWorker] does so with one of these.
///
/// It syncs by itself when the folder is chosen, and again some time after a sync failed. The rest
/// of the app asks for a sync with [sync], such as after an edit. Listeners hear when any of the
/// getters changes.
class PhotoSync extends ChangeNotifier {
  PhotoSync({
    required this._account,
    required this._root,
    required this._localFolder,
    this._storage = phoneStorage,
  }) {
    _account.addListener(_accountChanged);
  }

  static const _cacheKey = 'smart_preview_megabytes';

  /// How long to wait after a failed sync, perhaps until there is a connection again.
  static const retryDelay = Duration(minutes: 1);

  /// About a thousand smart previews.
  static const _defaultCacheMegabytes = 2000;

  final OneDriveAccount _account;

  /// Holds a folder of its own for each cloud folder.
  final String _root;

  /// Holds the photos while no cloud folder is chosen.
  final String _localFolder;
  final FlutterSecureStorage _storage;

  /// The id of the cloud folder that the state below is about.
  String? _cloudFolder;
  String? _syncedFolder;
  SyncStatus? _status;
  String? _error;
  List<SkippedSidecar> _skipped = const [];
  int _photosVersion = 0;
  int _cacheMegabytes = _defaultCacheMegabytes;

  /// Ends with the last download for a photo that is being opened, null when there is none. Syncs
  /// wait for it.
  Future<void>? _fetching;

  /// The sync that runs, to cancel it.
  CloudSync? _current;

  /// Ends when no sync runs any more.
  Future<void>? _running;

  /// Whether to sync once more, because something changed after the running one started.
  bool _again = false;
  Timer? _retry;
  bool _disposed = false;

  /// The folder on the phone with the photos to show, null while it is not known yet.
  String? get photoFolder {
    if (!_account.loaded) return null;
    return _account.folder == null ? _localFolder : _syncedFolder;
  }

  /// Rises when a sync changed the photos in [photoFolder].
  int get photosVersion => _photosVersion;

  bool get syncing => _running != null;

  /// What was left to sync and when the last sync came to its end; null when not known.
  SyncStatus? get status => _status;

  /// The paths of all smart previews in the cloud, as far as they are known.
  List<String> get previewsInCloud =>
      _current?.previewsInCloud ?? _status?.previewsInCloud ?? const [];

  /// The folder on the screen, by its path in [photoFolder]. Its smart previews are downloaded first,
  /// and take the place of others when the space is used up. `null` in the background.
  set openFolder(String path) {
    _openFolder = path;
    _current?.openFolder = path;
  }

  String? _openFolder;

  /// Why the last sync failed, as text to show.
  String? get error => _error;

  /// The sidecars that the last sync could not bring to the other side.
  List<SkippedSidecar> get skipped => _skipped;

  /// When the phone ran the regular background sync during the last day, oldest first.
  List<DateTime> get backgroundSyncs =>
      BackgroundLog(_root).lastDay(DateTime.now());

  /// How much space downloaded smart previews may take.
  int get cacheMegabytes => _cacheMegabytes;

  /// Read the setting. Syncs wait for it, so that they never delete smart previews by mistake.
  Future<void> load() => _loaded;

  late final Future<void> _loaded = () async {
    String? stored;
    try {
      stored = await _storage.read(key: _cacheKey);
    } catch (error) {
      debugPrint('sync: reading the setting: $error');
    }
    _cacheMegabytes = int.tryParse(stored ?? '') ?? _cacheMegabytes;
  }();

  Future<void> setCacheMegabytes(int megabytes) async {
    _cacheMegabytes = megabytes;
    notifyListeners();
    // The sync downloads more, or deletes what no longer fits.
    unawaited(sync());
    await _storage.write(key: _cacheKey, value: '$megabytes');
  }

  /// Sync, and once more if a sync is running already. Ends when all is done; how it went is in
  /// [error] and [status]. Without a cloud folder it does nothing.
  Future<void> sync() {
    final running = _running;
    if (running != null) {
      _again = true;
      return running;
    }
    if (_cloudFolder == null || _disposed) return Future.value();
    _retry?.cancel();
    final run = _run();
    _running = run;
    notifyListeners();
    return run;
  }

  /// Ends when no sync runs. Unlike [sync] it starts none.
  Future<void> settled() => _running ?? Future.value();

  /// Make sure that the smart preview of a photo that is opened is here, and stays here longer than
  /// those of others. A sync that runs makes way for a download, and goes on after it. Throws a
  /// text to show if the photo cannot be downloaded.
  Future<void> openPreview(Photo photo) async {
    final cloudFolder = _cloudFolder;
    if (cloudFolder == null) return;
    final isHere = photo.smartPreview != SmartPreviewStatus.inCloud;
    final before = _fetching;
    final done = Completer<void>();
    if (!isHere) {
      _fetching = done.future;
      _current?.cancel();
    }
    CloudSync? cloud;
    try {
      if (!isHere && before != null) await before;
      cloud = await _prepare(cloudFolder);
      cloud.openFolder = _openFolder;
      try {
        await cloud.fetchSmartPreview(rawFile: photo.rawFile);
      } on CloudError catch (error) {
        if (!error.signInRequired) rethrow;
        _account.rejectAccessToken();
        await cloud.fetchSmartPreview(rawFile: photo.rawFile);
      }
      final status = isHere ? null : await cloud.status();
      if (status != null && cloudFolder == _cloudFolder) _status = status;
    } on CloudError catch (error) {
      throw error.message;
    } finally {
      cloud?.dispose();
      if (_fetching == done.future) _fetching = null;
      done.complete();
      if (!isHere) unawaited(sync());
    }
  }

  @override
  void dispose() {
    _disposed = true;
    _account.removeListener(_accountChanged);
    _retry?.cancel();
    _current?.cancel();
    super.dispose();
  }

  void _accountChanged() {
    final cloudFolder = _account.folder?.id;
    if (cloudFolder != _cloudFolder) {
      _cloudFolder = cloudFolder;
      _syncedFolder = null;
      _status = null;
      _error = null;
      _skipped = const [];
      _retry?.cancel();
      _current?.cancel();
      unawaited(sync());
    }
    // [photoFolder] depends on the account too.
    notifyListeners();
  }

  Future<void> _run() async {
    var failed = false;
    await _loaded;
    do {
      _again = false;
      final cloudFolder = _cloudFolder;
      if (cloudFolder == null || _disposed) break;
      failed = await _syncOnce(cloudFolder);
    } while (_again);
    _running = null;
    if (_disposed) return;
    if (failed) _retry = Timer(retryDelay, () => unawaited(sync()));
    notifyListeners();
  }

  Future<CloudSync> _prepare(String cloudFolder) => prepareCloudSync(
    settings: CloudSyncSettings(
      cloudFolder: cloudFolder,
      root: _root,
      device: deviceName,
      previewCacheMegabytes: _cacheMegabytes,
    ),
    accessToken: _account.accessToken,
  );

  /// Returns whether to try again later.
  Future<bool> _syncOnce(String cloudFolder) async {
    /// Whether the user chose another folder meanwhile, so that nothing here matters any more.
    bool left() => _disposed || cloudFolder != _cloudFolder;

    CloudSync? cloud;
    try {
      cloud = await _prepare(cloudFolder);
      // Also those that begin meanwhile. From here on they cancel [_current].
      while (_fetching != null) {
        await _fetching;
      }
      if (left()) return false;
      _current = cloud;
      cloud.openFolder = _openFolder;
      if (_syncedFolder == null) {
        // The library reads it before the first sync has created it.
        Directory(cloud.folder).createSync(recursive: true);
        _syncedFolder = cloud.folder;
        final status = await cloud.status();
        if (left()) return false;
        _status = status;
        notifyListeners();
      }
      var outcome = await cloud.run();
      if (_changedPhotos(outcome) && !left()) _photosVersion++;
      if (outcome.end == SyncEnd.signInRequired) {
        // Only the access token may be too old. If not, the account signs out by itself.
        _account.rejectAccessToken();
        if (left()) return false;
        outcome = await cloud.run();
        if (_changedPhotos(outcome) && !left()) _photosVersion++;
      }
      if (left()) return false;
      _error = outcome.error;
      _skipped = outcome.skipped;
      final status = await cloud.status();
      if (left()) return false;
      _status = status;
      return outcome.end == SyncEnd.failed;
    } catch (error) {
      if (left()) return false;
      _error = '$error';
      return true;
    } finally {
      _current = null;
      cloud?.dispose();
    }
  }
}

bool _changedPhotos(SyncOutcome outcome) =>
    outcome.pulled.isNotEmpty ||
    outcome.conflictCopies.isNotEmpty ||
    outcome.smartPreviews.isNotEmpty ||
    outcome.luts.isNotEmpty;
