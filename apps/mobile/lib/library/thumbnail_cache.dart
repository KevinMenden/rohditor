/// A photo or virtual copy: its RAW file and the number of the copy.
typedef PhotoId = (String, int?);

/// The thumbnail files of the photos that were shown, so that a tile that is built again, or whose
/// photo changed, has a picture from the start.
class ThumbnailCache {
  final _files = <PhotoId, (Object, String)>{};

  /// The last thumbnail of [photo], perhaps of an older version.
  String? path(PhotoId photo) => _files[photo]?.$2;

  /// Whether [path] is of this [version] of the photo.
  bool isCurrent(PhotoId photo, Object version) => _files[photo]?.$1 == version;

  void add(PhotoId photo, Object version, String path) =>
      _files[photo] = (version, path);
}
