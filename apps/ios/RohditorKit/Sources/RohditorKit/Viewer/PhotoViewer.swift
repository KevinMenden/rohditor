import Observation
import RohditorPhone

/// The photos of a folder, one of them open.
///
/// Only the open photo and the two beside it are in memory, each as a ``ViewedPhoto``.
@MainActor
@Observable
public final class PhotoViewer {
  /// The photos as the library had them.
  public let photos: [Photo]

  /// The index of the open photo.
  public private(set) var index: Int

  /// The open photo.
  public private(set) var open: ViewedPhoto

  /// The open photo and those beside it, by their index.
  private var viewed: [Int: ViewedPhoto] = [:]

  /// The size of the screen in pixels.
  @ObservationIgnored public var screen = PixelSize(width: 0, height: 0) {
    didSet { for photo in viewed.values { photo.renderer.screen = screen } }
  }

  private let sync: PhotoSync
  private let thumbnails: Thumbnails
  private let writer: SidecarWriter
  private let files: PhotoFiles
  private let stay: Duration

  @ObservationIgnored private var loading: Task<Void, Never>?
  @ObservationIgnored private var staying: Task<Void, Never>?

  /// - Parameter stay: How long a photo is open before its smart preview is downloaded, so that swiping
  ///   past it does not.
  public init(
    photos: [Photo],
    first: Int,
    sync: PhotoSync,
    thumbnails: Thumbnails,
    writer: SidecarWriter,
    files: PhotoFiles = .onDisk,
    stay: Duration = .milliseconds(400)
  ) {
    self.photos = photos
    index = first
    self.sync = sync
    self.thumbnails = thumbnails
    self.writer = writer
    self.files = files
    self.stay = stay
    open = ViewedPhoto(photos[first], screen: screen, writer: writer, files: files)
    viewed[first] = open
    viewNeighbors()
  }

  /// The photo at `index`, if it is in memory.
  public func viewed(at index: Int) -> ViewedPhoto? { viewed[index] }

  /// Another photo is in the middle of the screen now.
  public func open(_ index: Int) {
    guard index != self.index, photos.indices.contains(index) else { return }
    open.finishDrag()
    self.index = index
    open = viewed[index] ?? view(index)
    viewed = viewed.filter { abs($0.key - index) <= 1 }
    viewed[index] = open
    viewNeighbors()
    load()
    keepPreview(after: stay)
    reportChanges()
  }

  /// Load the photos, and keep up with the sync until the task is cancelled. Nothing is loaded before.
  public func follow() async {
    load()
    // The user chose this one, so there is no need to wait.
    keepPreview(after: .zero)
    var version = sync.photosVersion
    for await new in Observations({ [sync] in sync.photosVersion }) {
      if new != version { thumbnails.photosChanged() }
      version = new
      for photo in viewed.values { await photo.refresh() }
      // Some may have been downloaded.
      load()
    }
  }

  /// Give the open photo the look of `edit`.
  public func paste(_ edit: CopiedEdit) async {
    await open.paste(edit)
    reportChanges()
  }

  /// Undo the last change of the open photo.
  public func undo() {
    open.undo()
    reportChanges()
  }

  /// Let the library and the sync know of the changes since the last time, once they are saved.
  public func reportChanges() {
    guard writer.takeNews() else { return }
    Task { [writer, sync] in
      await writer.finish()
      sync.photosEdited()
    }
  }

  /// Give up what is not on the screen, until the user goes to another photo.
  public func freeMemory() {
    loading?.cancel()
    viewed = [index: open]
  }

  private func view(_ index: Int) -> ViewedPhoto {
    ViewedPhoto(photos[index], screen: screen, writer: writer, files: files)
  }

  private func viewNeighbors() {
    for index in [index - 1, index + 1] where photos.indices.contains(index) {
      viewed[index] = viewed[index] ?? view(index)
    }
  }

  /// Load the photos in memory one after the other, the open one first. A quick swipe past many photos
  /// then loads only few of them, and never several at once.
  private func load() {
    loading?.cancel()
    let photos = [index, index + 1, index - 1].compactMap { viewed[$0] }
    loading = Task { [loading] in
      await loading?.value
      for photo in photos where !Task.isCancelled { await photo.load() }
    }
  }

  private func keepPreview(after delay: Duration) {
    staying?.cancel()
    staying = Task { [open, sync] in
      try? await Task.sleep(for: delay)
      guard !Task.isCancelled else { return }
      await open.keepPreview(with: sync)
      await open.load()
    }
  }
}
