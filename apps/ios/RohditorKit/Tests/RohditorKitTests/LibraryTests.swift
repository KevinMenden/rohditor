import Foundation
import RohditorPhone
import Synchronization
import Testing

@testable import RohditorKit

/// With the real Rust library and the sample photos of the Flutter app.
@MainActor
struct FolderReaderTests {
  private let scratch: ScratchFolder
  private let account = OneDriveAccount(secrets: FakeSecrets(), http: FakeHTTP())
  private let sync: PhotoSync
  private let thumbnails: Thumbnails

  init() throws {
    scratch = try ScratchFolder()
    let photos = scratch.path + "/photos"
    try FileManager.default.createDirectory(
      atPath: photos + "/Trip",
      withIntermediateDirectories: true
    )
    sync = PhotoSync(
      account: account,
      secrets: FakeSecrets(),
      root: scratch.path,
      localFolder: photos
    )
    thumbnails = Thumbnails(folder: scratch.path + "/thumbs")
    account.load()
  }

  /// Copy a sample photo to `path` in the main folder.
  private func add(_ path: String) throws {
    let samples = URL(filePath: #filePath)
      .appending(path: "../../../../../mobile/integration_test/photos").standardizedFileURL
    let sample = try #require(
      FileManager.default.contentsOfDirectory(at: samples, includingPropertiesForKeys: nil)
        .first { $0.lastPathComponent.hasSuffix(".rohsmart") }
    )
    let target = URL(filePath: scratch.path + "/photos/" + path)
    try FileManager.default.copyItem(at: sample, to: target)
  }

  private func reader(_ path: String = "") -> FolderReader {
    FolderReader(path: path, sync: sync, thumbnails: thumbnails)
  }

  @Test func aFolderShowsItsPhotosAndSubfolders() async throws {
    try add("a.NEF.rohsmart")
    try add("Trip/b.NEF.rohsmart")
    let reader = reader()
    let following = Task { await reader.follow() }
    defer { following.cancel() }
    #expect(await eventually { reader.contents != nil })
    #expect(sync.openFolder?.isEmpty == true)
    let contents = try #require(reader.contents)
    #expect(contents.photos.map(\.name) == ["a.NEF"])
    #expect(contents.subfolders.map(\.name) == ["Trip"])
    #expect(contents.subfolders.map(\.photoCount) == ["1 photo"])

    try add("c.NEF.rohsmart")
    await reader.refresh()
    #expect(reader.contents?.photos.map(\.name) == ["a.NEF", "c.NEF"])
  }

  @Test func aPhotoHasAThumbnailAndOpens() async throws {
    try add("a.NEF.rohsmart")
    let reader = reader()
    await reader.refresh()
    let photo = try #require(reader.contents?.photos.first)
    #expect(thumbnails.lastPath(of: photo) == nil)
    let path = try #require(try await thumbnails.path(of: photo))
    #expect(FileManager.default.fileExists(atPath: path))
    #expect(thumbnails.lastPath(of: photo) == path)

    let rendered = try await PhotoLoader(sync: sync).load(photo, longEdge: 400)
    #expect(max(rendered.width, rendered.height) == 400)
    #expect(rendered.rgba.count == Int(rendered.width * rendered.height * 4))
  }

  @Test func aFolderThatCannotBeReadSaysWhyInsteadOfItsPhotos() async throws {
    try add("a.NEF.rohsmart")
    let reader = reader()
    await reader.refresh()
    #expect(reader.contents != nil)
    try FileManager.default.removeItem(atPath: scratch.path + "/photos")
    await reader.refresh()
    #expect(reader.contents == nil)
    #expect(reader.error?.hasPrefix("Could not read") == true)
  }
}

@MainActor
struct ThumbnailsTests {
  @Test func aThumbnailIsRenderedAgainOnceThePhotosChanged() async throws {
    let renders = Mutex(0)
    let thumbnails = Thumbnails(folder: "/thumbs") { photo, folder in
      renders.withLock { $0 += 1 }
      return folder + photo.rawFile
    }
    let photo = Photo.test()
    #expect(try await thumbnails.path(of: photo) == "/thumbs/photos/a.ARW")
    _ = try await thumbnails.path(of: photo)
    #expect(renders.withLock { $0 } == 1)

    let version = thumbnails.version(of: photo)
    thumbnails.photosChanged()
    #expect(thumbnails.version(of: photo) != version)
    #expect(thumbnails.lastPath(of: photo) != nil, "until the new one is there")
    _ = try await thumbnails.path(of: photo)
    #expect(renders.withLock { $0 } == 2)
  }

  @Test func aPhotoInTheCloudKeepsItsLastThumbnail() async throws {
    let thumbnails = Thumbnails(folder: "/thumbs") { _, _ in throw CancellationError() }
    let photo = Photo.test("/photos/a.ARW", .inCloud, keptThumbnail: "/thumbs/old.jpg")
    #expect(thumbnails.lastPath(of: photo) == "/thumbs/old.jpg")
    #expect(try await thumbnails.path(of: photo) == nil)
  }
}

@MainActor
struct NewestFirstQueueTests {
  @Test func theNewestGoesFirstAndACancelledOneNever() async throws {
    let queue = NewestFirstQueue()
    var order: [Int] = []
    let (gate, open) = AsyncStream<Void>.makeStream()
    let first = Task { try await queue.run { for await _ in gate { break } } }
    await Task.yield()
    let others = (1...3).map { number in
      Task { try await queue.run { order.append(number) } }
    }
    for _ in 0..<10 { await Task.yield() }
    others[1].cancel()
    for _ in 0..<10 { await Task.yield() }
    open.yield()
    try await first.value
    for other in others { _ = await other.result }
    #expect(order == [3, 1])
    // It is free again.
    try await queue.run { order.append(4) }
    #expect(order == [3, 1, 4])
  }
}

struct PhotoNoticeTests {
  @Test(
    arguments: [
      (Photo.test(), nil),
      (.test("a", .current, otherVersions: 2), .versions(3)),
      (.test("a", .outOfDate), .outOfDate),
      (.test("a", .outOfDate, otherVersions: 1), .versions(2)),
      (.test("a", .inCloud, otherVersions: 1), .inCloud),
      (.test("a", .unreadable), .damaged),
    ] as [(Photo, PhotoNotice?)]
  )
  func aPhotoSaysWhatIsWrongWithIt(photo: Photo, notice: PhotoNotice?) {
    #expect(PhotoNotice(photo) == notice)
    // A tap either opens the photo or explains why not.
    #expect(photo.canOpen == (notice?.explanation == nil))
  }
}

struct SyncTextTests {
  @Test func aSyncOfTodayShowsTheTimeAndAnOlderOneTheDate() throws {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = .gmt
    let noon = Date(timeIntervalSince1970: 1_800_014_400)
    let today = syncedText(at: noon.addingTimeInterval(-3600), now: noon, calendar: calendar)
    let before = syncedText(at: noon.addingTimeInterval(-90000), now: noon, calendar: calendar)
    #expect(today.contains(":") && !before.contains(":"))
    #expect(before.contains("2027"))
  }
}
