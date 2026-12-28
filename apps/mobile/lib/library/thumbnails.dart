import '../src/rust/api.dart';
import 'thumbnail_cache.dart';
import 'thumbnail_queue.dart';

/// Long edge of a thumbnail in pixels: sharp in a row of a dense phone screen.
const thumbnailLongEdge = 512;

/// Whether the smart preview of [photo] is on the phone and can be shown.
bool hasSmartPreview(Photo photo) => switch (photo.smartPreview) {
  SmartPreviewStatus.current || SmartPreviewStatus.outOfDate => true,
  SmartPreviewStatus.inCloud ||
  SmartPreviewStatus.missing ||
  SmartPreviewStatus.tooOld ||
  SmartPreviewStatus.tooNew ||
  SmartPreviewStatus.unreadable => false,
};

/// Whether there is or can be a picture of [photo], also when its smart preview made room for others.
bool hasPicture(Photo photo) =>
    hasSmartPreview(photo) || photo.keptThumbnail != null;

/// Whether [photo] can be opened. One that is in the cloud is downloaded for it.
bool canOpen(Photo photo) =>
    hasSmartPreview(photo) || photo.smartPreview == SmartPreviewStatus.inCloud;

/// The thumbnails of the photos, for all places that show them, and which of them are current.
class Thumbnails {
  Thumbnails(this.folder);

  /// Where Rust keeps the files.
  final String folder;
  final _queue = ThumbnailQueue();
  final _cache = ThumbnailCache();

  /// Counts the times that all photos may have changed. It is part of the versions, so that a changed
  /// edit gets a new thumbnail.
  int _generation = 0;

  /// Counts the changes to single photos, for the same reason.
  final _changes = <PhotoId, int>{};

  /// Another one for each state of [photo] that needs a new thumbnail.
  Object version(Photo photo) => (
    _generation,
    _changes[photoId(photo)],
    // It may be downloaded meanwhile.
    photo.smartPreview,
  );

  void allChanged() => _generation++;

  void changed(Photo photo) =>
      _changes.update(photoId(photo), (count) => count + 1, ifAbsent: () => 1);

  /// The file of the last thumbnail of [photo], perhaps of an older version.
  String? path(Photo photo) => _cache.path(photoId(photo));

  /// Ask for the thumbnail of [photo], or return `null` if [path] is current.
  ThumbnailRequest? request(Photo photo) {
    final version = this.version(photo);
    bool isCurrent() => _cache.isCurrent(photoId(photo), version);
    if (isCurrent()) return null;
    return _queue.add(() async {
      // Another place may have asked for the same one before.
      if (isCurrent()) return _cache.path(photoId(photo))!;
      final path = await thumbnail(
        rawFile: photo.rawFile,
        copy: photo.copy,
        longEdge: thumbnailLongEdge,
        cacheFolder: folder,
      );
      _cache.add(photoId(photo), version, path);
      return path;
    });
  }
}

/// What tells [photo] from the others, also after it was read again.
PhotoId photoId(Photo photo) => (photo.rawFile, photo.copy);
