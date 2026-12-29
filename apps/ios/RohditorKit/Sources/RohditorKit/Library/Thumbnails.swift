import Observation
import RohditorPhone

/// The thumbnail files of the photos, for all places that show them, and which of them are current.
///
/// They are rendered one at a time, because each render holds a whole smart preview in memory. The
/// newest request comes first: after a quick scroll those are the photos on the screen.
@MainActor
@Observable
public final class Thumbnails {
  /// Renders the photo into the folder and returns the path of the file. It blocks.
  public typealias Render = @Sendable (Photo, _ folder: String) throws -> String

  /// Another one for each state of a photo that needs a new thumbnail.
  public struct Version: Hashable, Sendable {
    let photo: PhotoID
    let generation: Int
    /// It may be downloaded meanwhile.
    let smartPreview: SmartPreviewStatus
  }

  /// Where Rust keeps the files.
  let folder: String
  private let render: Render
  private let queue = NewestFirstQueue()

  /// Counts the times that photos may have changed.
  private var generation = 0

  /// The last thumbnail of each photo, perhaps of an older version.
  @ObservationIgnored private var files: [PhotoID: (version: Version, path: String)] = [:]

  public init(folder: String, render: @escaping Render = renderThumbnail) {
    self.folder = folder
    self.render = render
  }

  public func version(of photo: Photo) -> Version {
    Version(photo: photo.id, generation: generation, smartPreview: photo.smartPreview)
  }

  /// The photos may have changed, so ask for their thumbnails again. Those that did not are there at once.
  func photosChanged() {
    generation += 1
  }

  /// The file of the last thumbnail, perhaps of an older version, to show until there is a new one.
  public func lastPath(of photo: Photo) -> String? {
    files[photo.id]?.path ?? photo.keptThumbnail
  }

  /// The file of the thumbnail, rendered unless it is there. `nil` if there is no smart preview to
  /// render.
  public func path(of photo: Photo) async throws -> String? {
    guard photo.hasSmartPreview else { return nil }
    let version = version(of: photo)
    if let path = currentPath(version) { return path }
    return try await queue.run {
      // Another place may have asked for the same one before.
      if let path = currentPath(version) { return path }
      let (render, folder) = (render, folder)
      let path = try await RustQueue.run { try render(photo, folder) }
      files[photo.id] = (version, path)
      return path
    }
  }

  private func currentPath(_ version: Version) -> String? {
    guard let file = files[version.photo], file.version == version else { return nil }
    return file.path
  }
}

/// 512 pixels are sharp in a row of a dense phone screen.
@Sendable
public func renderThumbnail(of photo: Photo, into folder: String) throws -> String {
  try thumbnail(rawFile: photo.rawFile, copy: photo.copy, longEdge: 512, cacheFolder: folder)
}
