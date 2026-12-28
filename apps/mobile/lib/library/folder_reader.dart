import 'dart:async';

import 'package:flutter/foundation.dart';

import '../cloud/photo_sync.dart';
import '../src/rust/api.dart';
import 'thumbnails.dart';

/// How often to look for new photos while a sync runs, since a first one can take long.
const _rereadInterval = Duration(seconds: 3);

/// What the library shows of one folder, read again whenever a sync may have changed it. While the
/// folder is on the screen, its photos are also the first that a sync downloads.
///
/// Listeners hear when any of the getters changes.
class FolderReader extends ChangeNotifier {
  FolderReader({
    required this.path,
    required this.sync,
    required this.thumbnails,
  }) {
    sync.addListener(_syncChanged);
    _show();
  }

  /// The path of the folder in the main folder, empty for the main folder itself.
  final String path;
  final PhotoSync sync;
  final Thumbnails thumbnails;

  /// The folder on the phone with all photos when this one was read last. The user can choose another
  /// one, and then nothing here is about the folder of before.
  String? get mainFolder => _seen?.$1;

  /// What is in the folder, `null` until it is known.
  FolderContents? get contents => _contents;
  FolderContents? _contents;

  /// Why the folder cannot be read, as text to show.
  String? get error => _error;
  String? _error;

  /// The main folder and version of the photos that were read last.
  (String?, int)? _seen;

  /// Counts the reads, to drop the answer of one that a later one has overtaken.
  int _reads = 0;

  /// Whether the latest read is still running.
  bool _reading = false;
  Timer? _rereads;
  bool _covered = false;
  bool _disposed = false;

  /// Whether the folder came onto the screen and was not read since.
  bool _opened = true;

  /// Whether another folder is on the screen instead. This one is then only read when it is back.
  set covered(bool covered) {
    if (_disposed || covered == _covered) return;
    _covered = covered;
    if (covered) {
      _rereads?.cancel();
      _rereads = null;
    } else {
      _opened = true;
      _show();
      // What was changed in the other folder shows in the cover and the count of that folder.
      unawaited(read(all: false));
    }
  }

  @override
  void dispose() {
    _disposed = true;
    _rereads?.cancel();
    sync.removeListener(_syncChanged);
    super.dispose();
  }

  void _show() {
    sync.openFolder = path;
    _syncChanged();
  }

  void _syncChanged() {
    if (_covered) return;
    if (!sync.syncing) {
      // The sync does not say what it removed, and the text of an empty library is about its end.
      if (_rereads != null) unawaited(read(all: false));
      _rereads?.cancel();
      _rereads = null;
    } else {
      _rereads ??= Timer.periodic(_rereadInterval, (_) {
        // A read that takes longer than the interval would be overtaken each time.
        if (!_reading) unawaited(read(all: false));
      });
    }
    final now = (sync.photoFolder, sync.photosVersion);
    final before = _seen;
    if (before == now) return;
    _seen = now;
    if (before != null && before.$1 != now.$1) {
      _contents = null;
      _error = null;
      notifyListeners();
    }
    // The first time, the thumbnails that other folders have are as good as before.
    unawaited(read(all: before != null));
  }

  /// Read the folder, and the thumbnails of [all] photos again.
  Future<void> read({bool all = true}) async {
    final mainFolder = sync.photoFolder;
    if (mainFolder == null || _disposed) return;
    final read = ++_reads;
    _reading = true;
    FolderContents? contents;
    String? error;
    try {
      contents = await listFolder(
        mainFolder: mainFolder,
        path: path,
        previewsInCloud: sync.previewsInCloud,
        thumbnailFolder: thumbnails.folder,
      );
    } catch (caught) {
      error = '$caught';
    }
    if (read == _reads) _reading = false;
    if (_disposed || mainFolder != sync.photoFolder) return;
    // Also when overtaken, because the later read may be for one photo only.
    if (all) thumbnails.allChanged();
    if (read == _reads) {
      _contents = contents;
      _error = error;
      if (_opened && !_covered && contents != null) {
        _opened = false;
        _downloadPhotos();
      }
    }
    notifyListeners();
  }

  /// Download the photos of a folder that came onto the screen. The last sync may have had no room for
  /// them, or those of a subfolder may have taken their place.
  void _downloadPhotos() {
    final photos = _contents?.photos ?? const [];
    if (photos.any(
      (photo) => photo.smartPreview == SmartPreviewStatus.inCloud,
    )) {
      unawaited(sync.sync());
    }
  }
}
