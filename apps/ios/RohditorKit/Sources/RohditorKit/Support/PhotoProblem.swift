/// Why something did not work for one of many photos.
public struct PhotoProblem: Hashable, Sendable {
  /// The name of the photo.
  public let photo: String
  public let reason: String
}

/// A number of photos in words.
func photoCount(_ count: Int) -> String { count == 1 ? "1 photo" : "\(count) photos" }
