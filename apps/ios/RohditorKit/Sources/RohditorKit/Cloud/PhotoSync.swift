import Foundation
import Observation
import RohditorPhone

/// Keeps the photos on the phone the same as the chosen OneDrive folder while the app is open.
///
/// It syncs by itself when the folder is chosen, and again some time after a sync failed. The rest of
/// the app asks for a sync, such as when the app comes back.
@MainActor
@Observable
public final class PhotoSync {
  /// Prepares one sync. The tests have one without a cloud.
  public typealias Prepare = (CloudSyncSettings, any AccessTokens) -> any CloudSyncProtocol

  /// This phone in the names of the conflict copies it makes.
  nonisolated static let deviceName = "iPhone"

  /// About a thousand smart previews.
  private static let defaultCacheMegabytes = 2000

  /// Rises when a sync or the user changed the photos in ``photoFolder``.
  public private(set) var photosVersion = 0

  /// What was left to sync and when the last sync came to its end; `nil` when not known.
  public private(set) var status: SyncStatus?

  /// Why the last sync failed, as text to show.
  public private(set) var error: String?

  /// The sidecars that the last sync could not bring to the other side.
  public private(set) var skipped: [SkippedSidecar] = []

  /// How much space downloaded smart previews may take.
  public private(set) var cacheMegabytes = defaultCacheMegabytes

  public var isSyncing: Bool { running != nil }

  /// The folder on the phone with the photos to show, `nil` while it is not known yet.
  public var photoFolder: String? {
    guard account.isLoaded else { return nil }
    return account.folder == nil ? localFolder : syncedFolder
  }

  /// The paths of all smart previews in the cloud, as far as they are known.
  var previewsInCloud: [String] {
    current?.previewsInCloud() ?? status?.previewsInCloud ?? []
  }

  /// The folder on the screen, by its path in ``photoFolder``. Its smart previews are downloaded first,
  /// and take the place of others when the space is used up.
  @ObservationIgnored var openFolder: String? {
    didSet { current?.setOpenFolder(path: openFolder) }
  }

  private let account: OneDriveAccount
  private let secrets: any SecretStore
  private let root: String
  private let localFolder: String
  private let retryDelay: Duration
  private let prepare: Prepare

  /// The folder that holds the photos of the cloud folder.
  private var syncedFolder: String?

  /// Ends when no sync runs any more.
  private var running: Task<Void, Never>?

  /// The sync that runs, to cancel it.
  @ObservationIgnored private var current: (any CloudSyncProtocol)?

  /// Whether to sync once more, because something changed after the running one started.
  @ObservationIgnored private var again = false
  @ObservationIgnored private var retry: Task<Void, any Error>?

  /// The last download for a photo that is being opened. Syncs wait for it.
  @ObservationIgnored private var download: Download?
  @ObservationIgnored private var isCacheSizeKnown = false

  private struct Download {
    let id: Int
    let task: Task<Void, any Error>
  }

  /// - Parameters:
  ///   - root: Holds a folder of its own for each cloud folder.
  ///   - localFolder: Holds the photos while no cloud folder is chosen.
  ///   - retryDelay: How long to wait after a failed sync, perhaps until there is a connection again.
  public init(
    account: OneDriveAccount,
    secrets: any SecretStore,
    root: String,
    localFolder: String,
    retryDelay: Duration = .seconds(60),
    prepare: @escaping Prepare = { CloudSync(settings: $0, accessTokens: $1) }
  ) {
    self.account = account
    self.secrets = secrets
    self.root = root
    self.localFolder = localFolder
    self.retryDelay = retryDelay
    self.prepare = prepare
    account.folderChanged = { [weak self] in self?.startWithNewFolder() }
    if account.folder != nil { startWithNewFolder() }
  }

  /// Sync, and once more if a sync is running already. How it went is in ``error`` and ``status``.
  /// Without a cloud folder it does nothing.
  public func start() {
    guard running == nil else {
      again = true
      return
    }
    guard account.folder != nil else { return }
    retry?.cancel()
    running = Task { await syncUntilDone() }
  }

  /// Sync as ``start()`` does, and wait for the end.
  public func sync() async {
    start()
    await running?.value
  }

  /// Stop a sync that runs before its next file. What is left waits for the next ``start()``.
  func stop() {
    again = false
    retry?.cancel()
    current?.cancel()
  }

  /// The user changed photos, and that is saved.
  func photosEdited() {
    photosVersion += 1
    start()
  }

  public func setCacheMegabytes(_ megabytes: Int) throws {
    cacheMegabytes = megabytes
    // The sync downloads more, or deletes what no longer fits.
    start()
    try secrets.write("\(megabytes)", for: .smartPreviewMegabytes)
  }

  /// Make sure that the smart preview of a photo that is opened is here, and stays here longer than those
  /// of others. A sync that runs makes way for a download, and goes on after it.
  public func fetchPreview(of photo: Photo) async throws {
    guard let folder = account.folder else { return }
    guard photo.smartPreview == .inCloud else {
      // It is here already. Not being able to note that it is used is no reason not to show it.
      do {
        try await fetch(photo, with: makeSync(folder))
      } catch {
        Log.failure("noting the use of a photo", error)
      }
      return
    }
    let (id, before) = ((download?.id ?? 0) + 1, download?.task)
    let task = Task {
      defer {
        if download?.id == id { download = nil }
        start()
      }
      _ = await before?.result
      let cloud = makeSync(folder)
      try await fetch(photo, with: cloud)
      let status = try await RustQueue.run { try cloud.status() }
      if folder == account.folder { self.status = status }
    }
    download = Download(id: id, task: task)
    current?.cancel()
    try await task.value
  }

  private func fetch(_ photo: Photo, with cloud: any CloudSyncProtocol) async throws {
    try await account.withAccess {
      try await RustQueue.run { try cloud.fetchSmartPreview(rawFile: photo.rawFile) }
    }
  }

  /// Make sure that the smart preview of a photo is here, or say why it cannot be. Also for one that was
  /// here, because another photo may have taken its place since.
  func requirePreview(of photo: Photo) async throws {
    if !photo.canOpen, let explanation = PhotoNotice(photo)?.explanation {
      throw PhoneError.Failed(message: explanation)
    }
    try await fetchPreview(of: photo)
  }

  /// Everything here is about the folder of before.
  private func startWithNewFolder() {
    syncedFolder = nil
    status = nil
    error = nil
    skipped = []
    retry?.cancel()
    current?.cancel()
    readCacheSize()
    start()
  }

  /// Before the first sync, which would else delete smart previews by mistake.
  private func readCacheSize() {
    guard !isCacheSizeKnown else { return }
    do {
      let stored = try secrets.read(.smartPreviewMegabytes)
      cacheMegabytes = stored.flatMap { Int($0) } ?? Self.defaultCacheMegabytes
      isCacheSizeKnown = true
    } catch {
      Log.failure("reading the space for photos", error)
    }
  }

  private func makeSync(_ folder: ChosenCloudFolder) -> any CloudSyncProtocol {
    let settings = CloudSyncSettings(
      cloudFolder: folder.id,
      root: root,
      device: Self.deviceName,
      previewCacheMegabytes: UInt32(clamping: cacheMegabytes)
    )
    let cloud = prepare(settings, account)
    cloud.setOpenFolder(path: openFolder)
    return cloud
  }

  private func syncUntilDone() async {
    var failed = false
    repeat {
      again = false
      guard let folder = account.folder else {
        failed = false
        break
      }
      failed = await syncOnce(with: folder)
    } while again
    running = nil
    if failed { retryLater() }
  }

  private func retryLater() {
    retry = Task {
      try await Task.sleep(for: retryDelay)
      start()
    }
  }

  /// Returns whether to try again later.
  private func syncOnce(with folder: ChosenCloudFolder) async -> Bool {
    // Also for those that begin meanwhile. From then on they cancel the current sync.
    while let download { _ = await download.task.result }
    // The user may have chosen another folder meanwhile, when there was no sync to cancel.
    guard folder == account.folder else { return false }
    let cloud = makeSync(folder)
    current = cloud
    defer { current = nil }
    do {
      if syncedFolder == nil { try await show(cloud, of: folder) }
      var outcome = await run(cloud, for: folder)
      if outcome.end == .signInRequired {
        // Only the access token may be too old. If not, the account signs out by itself.
        account.rejectAccessToken()
        guard folder == account.folder else { return false }
        outcome = await run(cloud, for: folder)
      }
      let status = try await RustQueue.run { try cloud.status() }
      // The user may have chosen another folder meanwhile, and then nothing here matters any more.
      guard folder == account.folder else { return false }
      self.status = status
      error = outcome.error
      skipped = outcome.skipped
      return outcome.end == .failed
    } catch {
      guard folder == account.folder else { return false }
      self.error = errorText(error)
      return true
    }
  }

  /// Show what earlier syncs brought.
  private func show(_ cloud: any CloudSyncProtocol, of folder: ChosenCloudFolder) async throws {
    let path = cloud.folder()
    // The library reads it before the first sync has created it.
    try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
    guard folder == account.folder else { return }
    syncedFolder = path
    let status = try await RustQueue.run { try cloud.status() }
    if folder == account.folder { self.status = status }
  }

  private func run(
    _ cloud: any CloudSyncProtocol,
    for folder: ChosenCloudFolder
  ) async -> SyncOutcome {
    let outcome = await RustQueue.run { cloud.run() }
    if outcome.changedPhotos, folder == account.folder { photosVersion += 1 }
    return outcome
  }
}

extension SyncOutcome {
  fileprivate var changedPhotos: Bool {
    !(pulled.isEmpty && conflictCopies.isEmpty && smartPreviews.isEmpty && luts.isEmpty)
  }
}
