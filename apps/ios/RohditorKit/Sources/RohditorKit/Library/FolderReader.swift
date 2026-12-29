import Observation
import RohditorPhone

/// What the library shows of one folder, read again whenever a sync may have changed it.
@MainActor
@Observable
public final class FolderReader {
  /// How often to look for new photos while a sync runs, since a first one can take long.
  private static let rereadInterval = Duration.seconds(3)

  /// The path of the folder in the main folder, empty for the main folder itself.
  public let path: String

  /// What is in the folder, `nil` until it is known.
  public private(set) var contents: FolderContents?

  /// Why the folder cannot be read, as text to show.
  public private(set) var error: String?

  private let sync: PhotoSync
  private let thumbnails: Thumbnails

  /// What of the sync decides when to read.
  private struct Moment: Equatable {
    let mainFolder: String?
    let photosVersion: Int
    let isSyncing: Bool

    @MainActor
    init(of sync: PhotoSync) {
      mainFolder = sync.photoFolder
      photosVersion = sync.photosVersion
      isSyncing = sync.isSyncing
    }
  }
  @ObservationIgnored private var last: Moment?

  /// Counts the reads, to drop the answer of one that a later one has overtaken.
  @ObservationIgnored private var reads = 0

  public init(path: String, sync: PhotoSync, thumbnails: Thumbnails) {
    self.path = path
    self.sync = sync
    self.thumbnails = thumbnails
  }

  /// Keep up with the sync until the task is cancelled. Run it while the folder is on the screen: its
  /// photos are then also the first that a sync downloads.
  public func follow() async {
    sync.openFolder = path
    var isFirst = true
    var rereads: Task<Void, Never>?
    defer { rereads?.cancel() }
    for await moment in Observations({ [sync] in Moment(of: sync) }) {
      rereads?.cancel()
      await read(at: moment)
      if isFirst { downloadPhotos() }
      isFirst = false
      rereads = moment.isSyncing ? rereadOften() : nil
    }
  }

  /// Sync, and read the folder also if nothing came, since a computer may have written to it.
  public func refresh() async {
    await sync.sync()
    thumbnails.photosChanged()
    await read()
  }

  private func read(at moment: Moment) async {
    if let last, last.mainFolder != moment.mainFolder {
      // The user chose another one, and nothing here is about it.
      contents = nil
      error = nil
    }
    // The first time, the thumbnails that other folders have are as good as before.
    if let last, last.photosVersion != moment.photosVersion { thumbnails.photosChanged() }
    last = moment
    await read()
  }

  private func rereadOften() -> Task<Void, Never> {
    Task {
      while (try? await Task.sleep(for: Self.rereadInterval)) != nil { await read() }
    }
  }

  private func read() async {
    guard let mainFolder = sync.photoFolder else { return }
    reads += 1
    let read = reads
    let (path, previews, folder) = (path, sync.previewsInCloud, thumbnails.folder)
    let result: Result<FolderContents, any Error>
    do {
      result = .success(
        try await RustQueue.run {
          try listFolder(
            mainFolder: mainFolder,
            path: path,
            previewsInCloud: previews,
            thumbnailFolder: folder
          )
        }
      )
    } catch {
      result = .failure(error)
    }
    guard read == reads, mainFolder == sync.photoFolder else { return }
    switch result {
    case .success(let new):
      if new != contents { contents = new }
      error = nil
    case .failure(let failure):
      contents = nil
      error = errorText(failure)
    }
  }

  /// Download the photos of a folder that came onto the screen. The last sync may have had no room for
  /// them, or those of another folder may have taken their place.
  private func downloadPhotos() {
    if contents?.photos.contains(where: { $0.smartPreview == .inCloud }) == true { sync.start() }
  }
}
