import UIKit

/// The decoded thumbnails, so that a tile that comes back has its picture at once. iOS removes them when
/// memory gets low.
enum ThumbnailImages {
  /// By path. A changed photo gets a new file, so a picture here is never outdated.
  private static let images = NSCache<NSString, UIImage>()

  static func kept(at path: String?) -> UIImage? {
    path.flatMap { images.object(forKey: $0 as NSString) }
  }

  /// `nil` if the file is gone, since iOS may clear the caches.
  static func image(at path: String) async -> UIImage? {
    if let image = kept(at: path) { return image }
    guard let image = await UIImage(contentsOfFile: path)?.byPreparingForDisplay() else {
      return nil
    }
    images.setObject(image, forKey: path as NSString)
    return image
  }
}
