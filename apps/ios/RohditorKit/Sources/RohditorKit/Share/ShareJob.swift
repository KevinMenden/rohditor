import Foundation
import Observation
import RohditorPhone

/// Prepares photos for another app: writes each with its saved edits as a JPEG.
///
/// One after the other, so that only one is in memory. Photos that are only in the cloud are downloaded
/// first. One that cannot be shared does not keep the others from it.
@MainActor
@Observable
public final class ShareJob: Identifiable {
  /// How many photos are done.
  public private(set) var done = 0

  /// What came of it, `nil` until all are done.
  public private(set) var result: PreparedPhotos?

  public let photos: [Photo]
  private let folder: URL
  private let sync: PhotoSync
  private let writer: SidecarWriter
  private let files: PhotoFiles

  /// - Parameter folder: Holds a folder of its own for each job. Those of earlier ones are deleted.
  public init(
    photos: [Photo],
    folder: URL = .temporaryDirectory.appending(path: "shared"),
    sync: PhotoSync,
    writer: SidecarWriter,
    files: PhotoFiles = .onDisk
  ) {
    self.photos = photos
    self.folder = folder
    self.sync = sync
    self.writer = writer
    self.files = files
  }

  /// Prepare the photos. When the task is cancelled, it ends after the current one without a result.
  ///
  /// Does nothing once there is a result, because its files may be on their way to another app.
  public func run() async {
    guard result == nil else { return }
    // They may have taken much space, and nobody needs them any more.
    try? FileManager.default.removeItem(at: folder)
    let target = folder.appending(path: UUID().uuidString)
    var prepared = PreparedPhotos()
    done = 0
    // The last change may still be on its way to the sidecar.
    await writer.finish()
    for photo in photos {
      do {
        let (file, missingLut) = try await write(photo, into: target)
        prepared.files.append(file)
        if let missingLut {
          prepared.withoutLut.append(
            .init(
              photo: photo.name,
              reason: "Shared without the LUT “\(missingLut)”, which is not on the phone yet."
            )
          )
        }
      } catch {
        prepared.leftOut.append(.init(photo: photo.name, reason: errorText(error)))
      }
      if Task.isCancelled { return }
      done += 1
    }
    result = prepared
  }

  /// Returns the file, and the name of the LUT that is not on the phone.
  private func write(_ photo: Photo, into folder: URL) async throws -> (URL, String?) {
    if !photo.canOpen, let explanation = PhotoNotice(photo)?.explanation {
      throw PhoneError.Failed(message: explanation)
    }
    // Another one may have had to make room for it, so this also gets back those that were here.
    try await sync.fetchPreview(of: photo)
    let (files, path) = (files, folder.path(percentEncoded: false))
    return try await RustQueue.run {
      let open = try files.open(photo)
      return (URL(filePath: try open.writeJpeg(folder: path)), open.missingLut())
    }
  }
}

/// What came of preparing photos for another app.
public struct PreparedPhotos: Equatable, Sendable {
  public struct Problem: Hashable, Sendable {
    public let photo: String
    public let reason: String
  }

  /// The JPEGs to share, in the order of the photos.
  public internal(set) var files: [URL] = []

  /// The photos that cannot be shared.
  var leftOut: [Problem] = []

  /// The photos that are shared, but look different.
  var withoutLut: [Problem] = []

  /// What the user should know before the photos are shared.
  public var problems: [Problem] { leftOut + withoutLut }

  /// What the ``problems`` are, in a few words.
  public var title: String {
    func photos(_ count: Int) -> String { count == 1 ? "1 photo" : "\(count) photos" }
    return leftOut.isEmpty
      ? "\(photos(withoutLut.count)) will look different"
      : "\(photos(leftOut.count)) can’t be shared"
  }

  /// The button that shares what there is.
  public var shareText: String {
    if leftOut.isEmpty { return "Share Anyway" }
    return files.count == 1 ? "Share the Other" : "Share the Other \(files.count)"
  }
}
