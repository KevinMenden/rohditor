import RohditorPhone

/// Opens photos to show them with their edits.
@MainActor
public struct PhotoLoader {
  private let sync: PhotoSync

  public init(sync: PhotoSync) {
    self.sync = sync
  }

  /// `photo` with a long edge of about `longEdge` pixels, or as large as it gets. If its smart preview is
  /// in the cloud, it is downloaded first.
  public func load(_ photo: Photo, longEdge: Int) async throws -> RenderedPhoto {
    try await sync.fetchPreview(of: photo)
    let size = UInt32(clamping: longEdge)
    return try await RustQueue.run {
      try openPhoto(rawFile: photo.rawFile, copy: photo.copy).render(longEdge: size)
    }
  }
}
