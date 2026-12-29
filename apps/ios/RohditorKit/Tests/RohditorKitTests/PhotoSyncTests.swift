import Foundation
import RohditorPhone
import Synchronization
import Testing

@testable import RohditorKit

@MainActor
struct PhotoSyncTests {
  private let secrets = FakeSecrets([
    .refreshToken: "refresh", .folder: #"{"id":"42","name":"OneDrive"}"#,
    .smartPreviewMegabytes: "5000",
  ])
  private let account: OneDriveAccount
  private let scratch: ScratchFolder

  init() throws {
    scratch = try ScratchFolder()
    account = OneDriveAccount(
      secrets: secrets,
      http: FakeHTTP([FakeHTTP.tokens("one"), FakeHTTP.tokens("two")])
    )
  }

  private var synced: String { scratch.path + "/synced" }

  private func sync(
    retryDelay: Duration = .seconds(60),
    _ prepare: @escaping PhotoSync.Prepare
  ) -> PhotoSync {
    PhotoSync(
      account: account,
      secrets: secrets,
      root: scratch.path,
      localFolder: "/local",
      retryDelay: retryDelay,
      prepare: prepare
    )
  }

  @Test func itSyncsAsSoonAsTheFolderIsKnown() async {
    var settings: [CloudSyncSettings] = []
    let sync = sync { [synced] new, _ in
      settings.append(new)
      return FakeCloud(photos: synced, onRun: { _ in .outcome(.finished, smartPreviews: ["a"]) })
    }
    #expect(sync.photoFolder == nil)
    account.load()
    #expect(sync.isSyncing)
    #expect(await eventually { !sync.isSyncing })
    #expect(sync.photoFolder == synced)
    #expect(FileManager.default.fileExists(atPath: synced))
    #expect(sync.photosVersion == 1 && sync.error == nil)
    #expect(sync.previewsInCloud == ["a.ARW.rohsmart"])
    #expect(
      settings == [
        CloudSyncSettings(
          cloudFolder: "42",
          root: scratch.path,
          device: "iPhone",
          previewCacheMegabytes: 5000
        )
      ]
    )
  }

  @Test func aPhotoThatIsHereOpensEvenIfItsUseCannotBeNoted() async {
    let sync = sync { [synced] _, _ in
      FakeCloud(photos: synced, onFetch: { throw CloudError.Failed(message: "disk full") })
    }
    account.load()
    await #expect(throws: Never.self) { try await sync.fetchPreview(of: .test()) }
  }

  @Test func withoutAFolderItShowsTheLocalOneAndDoesNotSync() async {
    let sync = sync { [synced] _, _ in FakeCloud(photos: synced) }
    account.load()
    account.signOut()
    await sync.sync()
    #expect(sync.photoFolder == "/local" && sync.status == nil && !sync.isSyncing)
  }

  @Test func askingDuringASyncSyncsOnceMore() async {
    var clouds: [FakeCloud] = []
    let mayEnd = Mutex(false)
    let sync = sync { [synced] _, _ in
      let cloud = FakeCloud(
        photos: synced,
        onRun: { _ in
          while !mayEnd.withLock({ $0 }) { usleep(1000) }
          return .finished
        }
      )
      clouds.append(cloud)
      return cloud
    }
    account.load()
    #expect(await eventually { clouds.first?.now.runs == 1 })
    sync.start()
    sync.start()
    mayEnd.withLock { $0 = true }
    await sync.sync()
    #expect(clouds.map(\.now.runs) == [1, 1])
  }

  @Test func aFailedSyncSaysWhyAndTriesAgain() async {
    let runs = Mutex(0)
    let sync = sync(retryDelay: .milliseconds(20)) { [synced] _, _ in
      FakeCloud(
        photos: synced,
        onRun: { _ in
          let run = runs.withLock { count in
            count += 1
            return count
          }
          return run == 1 ? .outcome(.failed, error: "offline") : .finished
        }
      )
    }
    account.load()
    #expect(await eventually { sync.error == "offline" })
    #expect(await eventually { sync.error == nil && !sync.isSyncing })
    #expect(runs.withLock { $0 } == 2)
  }

  @Test func aRefusedAccessTokenIsReplacedOnce() async {
    var cloud: FakeCloud?
    let sync = sync { [synced] _, _ in
      let new = FakeCloud(
        photos: synced,
        onRun: { cloud in
          cloud.now.runs == 1 ? .outcome(.signInRequired, error: "sign in") : .finished
        }
      )
      cloud = new
      return new
    }
    account.load()
    await sync.sync()
    #expect(cloud != nil && sync.error == nil)
  }

  @Test func choosingAnotherFolderCancelsTheSyncOfTheOldOne() async throws {
    var clouds: [String: FakeCloud] = [:]
    let sync = sync { [scratch] settings, _ in
      let cloud = FakeCloud(
        photos: scratch.path + "/" + settings.cloudFolder,
        onRun: { cloud in
          while settings.cloudFolder == "42", !cloud.now.isCancelled { usleep(1000) }
          return .outcome(cloud.now.isCancelled ? .cancelled : .finished, smartPreviews: ["a"])
        }
      )
      clouds[settings.cloudFolder] = cloud
      return cloud
    }
    account.load()
    #expect(await eventually { clouds["42"]?.now.runs == 1 })
    try account.choose(ChosenCloudFolder(id: "7", name: "Other"))
    #expect(sync.photoFolder == nil)
    await sync.sync()
    #expect(clouds["42"]?.now.isCancelled == true)
    #expect(sync.photoFolder == scratch.path + "/7")
    #expect(sync.photosVersion == 1 || sync.photosVersion == 2)
  }

  @Test func aSyncThatWaitedForADownloadLeavesTheOldFolderAlone() async throws {
    let isDownloading = Mutex(false)
    let mayEnd = Mutex(false)
    let synced = Mutex<[String]>([])
    let sync = sync { [scratch] settings, _ in
      FakeCloud(
        photos: scratch.path + "/" + settings.cloudFolder,
        onRun: { _ in
          synced.withLock { $0.append(settings.cloudFolder) }
          return .finished
        },
        onFetch: {
          isDownloading.withLock { $0 = true }
          while !mayEnd.withLock({ $0 }) { usleep(1000) }
        }
      )
    }
    account.load()
    await sync.sync()
    synced.withLock { $0 = [] }

    let download = Task { try await sync.fetchPreview(of: .test("/photos/b.ARW", .inCloud)) }
    #expect(await eventually { isDownloading.withLock { $0 } })
    sync.start()
    // Until the sync waits.
    for _ in 0..<10 { await Task.yield() }
    try account.choose(ChosenCloudFolder(id: "7", name: "Other"))
    mayEnd.withLock { $0 = true }
    try await download.value
    await sync.sync()
    #expect(synced.withLock { $0.allSatisfy { $0 == "7" } && !$0.isEmpty })
  }

  @Test func aDownloadGoesBeforeTheRunningSync() async throws {
    var clouds: [FakeCloud] = []
    let sync = sync { [synced] _, _ in
      let isFirst = clouds.isEmpty
      let cloud = FakeCloud(
        photos: synced,
        onRun: { cloud in
          while isFirst, !cloud.now.isCancelled { usleep(1000) }
          return .outcome(cloud.now.isCancelled ? .cancelled : .finished)
        }
      )
      clouds.append(cloud)
      return cloud
    }
    account.load()
    #expect(await eventually { clouds.first?.now.runs == 1 })
    try await sync.fetchPreview(of: .test("/photos/b.ARW", .inCloud))
    #expect(clouds[0].now.isCancelled)
    #expect(clouds[1].now.fetched == ["/photos/b.ARW"])
    // And the sync goes on.
    #expect(await eventually { !sync.isSyncing })
    #expect(clouds.count == 3 && clouds[2].now.runs == 1)
  }

  @Test func aDownloadThatFailsSaysWhyAndLetsTheNextOneThrough() async throws {
    let isOffline = Mutex(true)
    let sync = sync { [synced] _, _ in
      FakeCloud(
        photos: synced,
        onFetch: {
          if isOffline.withLock({ $0 }) { throw CloudError.Failed(message: "offline") }
        }
      )
    }
    account.load()
    await #expect(throws: CloudError.Failed(message: "offline")) {
      try await sync.fetchPreview(of: .test("/photos/b.ARW", .inCloud))
    }
    isOffline.withLock { $0 = false }
    try await sync.fetchPreview(of: .test("/photos/b.ARW", .inCloud))
    #expect(await eventually { !sync.isSyncing })
  }

  @Test func theOpenFolderReachesTheRunningSyncAndTheNext() async {
    var clouds: [FakeCloud] = []
    let sync = sync { [synced] _, _ in
      clouds.append(FakeCloud(photos: synced))
      return clouds[clouds.count - 1]
    }
    sync.openFolder = "2026"
    account.load()
    await sync.sync()
    #expect(clouds.allSatisfy { $0.now.openFolder == "2026" })
  }

  @Test func theSpaceForPhotosIsKeptAndSyncs() async throws {
    var megabytes: [UInt32] = []
    let sync = sync { [synced] settings, _ in
      megabytes.append(settings.previewCacheMegabytes)
      return FakeCloud(photos: synced)
    }
    account.load()
    await sync.sync()
    try sync.setCacheMegabytes(1000)
    await sync.sync()
    #expect(secrets[.smartPreviewMegabytes] == "1000")
    #expect(megabytes.first == 5000 && megabytes.last == 1000)
  }

  /// With the real Rust library, which asks for a token before it sends anything.
  @Test func rustGetsNoTokenAfterALostSignIn() async {
    let lost = OneDriveAccount(
      secrets: secrets,
      http: FakeHTTP([FakeHTTP.failure("invalid_grant")])
    )
    let sync = PhotoSync(
      account: lost,
      secrets: secrets,
      root: scratch.path,
      localFolder: "/local"
    )
    lost.load()
    await sync.sync()
    #expect(!lost.isSignedIn && sync.photoFolder == "/local")
  }

  /// With the real Rust library: what Swift throws reaches the text that the user sees.
  @Test func rustPassesOnWhyThereIsNoToken() async {
    let offline = OneDriveAccount(secrets: secrets, http: FakeHTTP())
    let sync = PhotoSync(
      account: offline,
      secrets: secrets,
      root: scratch.path,
      localFolder: "/local"
    )
    offline.load()
    await sync.sync()
    #expect(sync.error?.contains("offline") == true)
    #expect(offline.isSignedIn && sync.photoFolder?.hasPrefix(scratch.path) == true)
  }
}
