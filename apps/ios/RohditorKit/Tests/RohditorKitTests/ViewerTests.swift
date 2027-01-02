import Foundation
import RohditorPhone
import Testing

@testable import RohditorKit

@MainActor
struct PhotoViewerTests {
  private let disk = FakeFiles()
  private let writer = SidecarWriter()
  private let sync: PhotoSync
  private let thumbnails = Thumbnails(folder: "/thumbs") { _, _ in "" }

  init() {
    sync = PhotoSync(
      account: OneDriveAccount(secrets: FakeSecrets(), http: FakeHTTP()),
      secrets: FakeSecrets(),
      root: "/cloud",
      localFolder: "/photos"
    )
  }

  /// The photos 0 to 4 on a screen where they are 1200 pixels wide.
  private func viewer(at index: Int = 2) -> PhotoViewer {
    let viewer = PhotoViewer(
      photos: (0..<5).map { .test("\($0)", disk[\.smartPreview]) },
      first: index,
      sync: sync,
      thumbnails: thumbnails,
      writer: writer,
      files: disk.files,
      stay: .zero
    )
    viewer.screen = PixelSize(width: 1200, height: 2600)
    return viewer
  }

  /// Runs `test` while `viewer` follows the sync, as on the screen.
  private func following(_ viewer: PhotoViewer, _ test: () async throws -> Void) async rethrows {
    let following = Task { await viewer.follow() }
    defer { following.cancel() }
    #expect(await eventually { viewer.open.renderer.isCurrent || viewer.open.error != nil })
    try await test()
  }

  private func value(_ photo: ViewedPhoto) -> Double? { photo.edit?.adjustments.first?.value }

  // MARK: - Which photos are in memory

  @Test func theOpenPhotoIsLoadedFirstAndThenTheOnesBesideIt() async {
    let viewer = viewer()
    await following(viewer) {
      #expect(await eventually { disk[\.opened].count == 3 })
      #expect(disk[\.opened] == ["2", "3", "1"])

      viewer.open(3)
      #expect(await eventually { disk[\.opened].count == 4 })
      #expect(disk[\.opened].last == "4")
      #expect((0..<5).map { viewer.viewed(at: $0) != nil } == [false, false, true, true, true])
    }
  }

  @Test func aPhotoIsNotLoadedTwiceAtOnce() async {
    let viewed = ViewedPhoto(
      .test("0"),
      screen: PixelSize(width: 1200, height: 2600),
      writer: writer,
      files: disk.files
    )
    let isOpen = Task { await viewed.load() }
    let isOpenToo = Task { await viewed.load() }
    await isOpen.value
    await isOpenToo.value
    #expect(disk[\.opened] == ["0"])
  }

  @Test func littleMemoryLeavesOnlyTheOpenPhoto() async {
    let viewer = viewer()
    await following(viewer) {
      viewer.freeMemory()
      #expect((0..<5).filter { viewer.viewed(at: $0) != nil } == [2])
      viewer.open(1)
      #expect((0..<5).filter { viewer.viewed(at: $0) != nil } == [0, 1, 2])
    }
  }

  @Test func aPhotoThatIsNotThereSaysWhatHelps() async {
    disk[\.smartPreview] = .missing
    let viewer = viewer()
    await following(viewer) {
      #expect(viewer.open.error?.contains("no smart preview") == true)
      #expect(disk[\.opened].isEmpty)
    }
  }

  @Test func aPhotoFromTheCloudOpensOnceItIsHere() async {
    disk[\.smartPreview] = .inCloud
    let viewer = viewer()
    #expect(viewer.open.error == nil)
    disk[\.smartPreview] = .current
    await following(viewer) { #expect(viewer.open.renderer.picture != nil) }
  }

  @Test func aPhotoThatCouldNotBeDownloadedOpensOnceASyncBringsIt() async throws {
    disk[\.smartPreview] = .inCloud
    let account = OneDriveAccount(
      secrets: FakeSecrets([.refreshToken: "refresh", .folder: #"{"id":"42","name":"OneDrive"}"#]),
      http: FakeHTTP([FakeHTTP.tokens("one")])
    )
    let scratch = try ScratchFolder()
    let sync = PhotoSync(
      account: account,
      secrets: FakeSecrets(),
      root: scratch.path,
      localFolder: "/photos",
      prepare: { _, _ in
        FakeCloud(photos: scratch.path + "/synced", onFetch: { throw FakeFiles.Broken() })
      }
    )
    account.load()
    let viewed = ViewedPhoto(
      .test("0", .inCloud),
      screen: PixelSize(width: 1200, height: 2600),
      writer: writer,
      files: disk.files
    )
    await viewed.keepPreview(with: sync)
    #expect(viewed.error == "broken")
    disk[\.smartPreview] = .current
    await viewed.refresh()
    await viewed.load()
    #expect(viewed.error == nil)
    #expect(await eventually { viewed.renderer.picture != nil })
  }

  @Test func aPhotoThatCannotBeReadSaysWhy() async {
    disk[\.isBroken] = true
    let viewer = viewer()
    await following(viewer) { #expect(viewer.open.error == "broken") }
  }

  // MARK: - Rendering

  @Test func aZoomedPhotoIsRenderedInFullAndNoLongerAfterwards() async {
    let viewer = viewer()
    await following(viewer) {
      let renderer = viewer.open.renderer
      #expect(renderer.picture?.pixels.width == 1200)
      renderer.isZoomed = true
      #expect(await eventually { renderer.picture?.pixels.width == 2400 })
      renderer.isZoomed = false
      #expect(await eventually { renderer.picture?.pixels.width == 1200 })
    }
  }

  @Test func onlyTheNewestValueIsRenderedAndSmallerUntilTheDialRests() async {
    let viewer = viewer()
    await following(viewer) {
      #expect(await eventually { disk[\.renders].count == 3 })
      disk[\.renders] = []
      let photo = viewer.open
      photo.drag(.exposure, to: 0.1)
      #expect(await eventually { !disk[\.renders].isEmpty })
      disk.renderGate.withLock {
        for step in 2...9 { photo.drag(.exposure, to: Double(step) / 10) }
      }
      #expect(await eventually { photo.renderer.isCurrent })
      #expect(disk[\.renders].count <= 4)
      #expect(disk[\.renders].last == .init(exposure: 0.9, longEdge: 720))
      #expect(disk[\.exposure] == 0, "not saved yet")

      photo.finishDrag()
      #expect(await eventually { photo.renderer.picture?.pixels.width == 1200 })
      await writer.finish()
      #expect(disk[\.exposure] == 0.9)
    }
  }

  @Test func blackAndWhiteRendersAndSavesEvenWhenUncropped() async {
    let viewer = viewer()
    await following(viewer) {
      // Also the photos beside it, which would otherwise render in between.
      #expect(await eventually { disk[\.renders].count == 3 })
      let photo = viewer.open
      let renderer = photo.renderer
      renderer.showsUncropped = true
      #expect(await eventually { renderer.isCurrent && renderer.picture?.isUncropped == true })
      disk[\.renders] = []

      photo.setBlackAndWhite(true)
      #expect(photo.edit?.blackAndWhite == true)
      #expect(!renderer.isCurrent)
      #expect(await eventually { disk[\.renders].contains(where: \.blackAndWhite) })
      await writer.finish()
      #expect(disk[\.blackAndWhite])

      photo.setBlackAndWhite(false)
      #expect(photo.edit?.blackAndWhite == false)
      #expect(await eventually { disk[\.renders].last?.blackAndWhite == false })
      await writer.finish()
      #expect(disk[\.blackAndWhite] == false)
    }
  }

  @Test func holdingShowsThePhotoWithoutItsEdits() async {
    let viewer = viewer()
    await following(viewer) {
      let renderer = viewer.open.renderer
      renderer.showBefore()
      #expect(await eventually { renderer.before?.pixels.renderMicros == 2 })
      renderer.hideBefore()
      #expect(renderer.before == nil)
      // A finger that is gone before it is there.
      renderer.showBefore()
      renderer.hideBefore()
      try? await Task.sleep(for: .milliseconds(50))
      #expect(renderer.before == nil)
    }
  }

  @Test func autoIsShownAndSavedAndCanBeUndone() async {
    let viewer = viewer()
    await following(viewer) {
      let photo = viewer.open
      await photo.autoTone()
      #expect(value(photo) == 2)
      #expect(
        await eventually { disk[\.exposure] == 2 && disk[\.renders].contains { $0.exposure == 2 } }
      )

      // There is nothing to change any more.
      await photo.autoTone()
      photo.undo()
      #expect(value(photo) == 0)
      #expect(photo.edit?.canUndo == false)
    }
  }

  @Test func autoDoesNotEndADragThatBeganMeanwhile() async {
    let viewer = viewer()
    await following(viewer) {
      let photo = viewer.open
      let auto = Task { await photo.autoTone() }
      await Task.yield()
      photo.drag(.exposure, to: 1)
      await auto.value
      #expect(photo.isDragging)
      photo.finishDrag()
      #expect(!photo.isDragging)
    }
  }

  @Test func allOfThePhotoIsRenderedOnceToCropItAndTheCropAfterwards() async {
    let viewer = viewer()
    await following(viewer) {
      #expect(await eventually { disk[\.renders].count == 3 })
      let (photo, renderer) = (viewer.open, viewer.open.renderer)
      photo.drag(.exposure, to: 1)
      photo.finishDrag()
      // The first render after a drag may still be a small one.
      #expect(await eventually { renderer.isCurrent && renderer.picture?.pixels.width == 1200 })
      disk[\.renders] = []
      renderer.showsUncropped = true
      #expect(await eventually { renderer.picture?.isUncropped == true })
      let half = CropRect(left: 0, top: 0, right: 0.5, bottom: 1)
      photo.dragCrop(to: half, moveTogether: false)
      photo.finishDrag()
      #expect(renderer.isCurrent, "nothing changed on the screen")
      #expect(renderer.picture?.aspectRatio == 1.5)
      photo.reset([.exposure])
      #expect(!renderer.isCurrent)
      #expect(await eventually { renderer.isCurrent })
      #expect(disk[\.renders].count == 2 && disk[\.renders].allSatisfy(\.isUncropped))
      photo.dragStraighten(to: 3)
      #expect(await eventually { renderer.isCurrent && disk[\.renders].count == 3 })
      #expect(renderer.picture?.pixels.width == 720)
      photo.finishDrag()
      #expect(await eventually { renderer.picture?.pixels.width == 1200 })
      photo.mirror()
      #expect(renderer.picture?.orientation != photo.crop?.orientation)
      #expect(await eventually { renderer.isCurrent })
      #expect(renderer.picture?.orientation == photo.crop?.orientation)

      renderer.showsUncropped = false
      #expect(await eventually { renderer.picture?.isUncropped == false })
      #expect(renderer.picture?.aspectRatio == 0.75)
      #expect(photo.aspectRatio == 0.75)
    }
  }

  @Test func aCropChangesThePhotoWithoutItsEditsToo() async {
    let viewer = viewer()
    await following(viewer) {
      let renderer = viewer.open.renderer
      renderer.showBefore()
      #expect(await eventually { renderer.before?.aspectRatio == 1.5 })
      viewer.open.setCrop(CropRect(left: 0, top: 0, right: 0.5, bottom: 1))
      #expect(await eventually { renderer.before?.aspectRatio == 0.75 })
    }
  }

  // MARK: - Edits

  @Test func aChangeIsSavedAtOnceAndReachesTheLibraryWhenThePhotoIsLeft() async {
    let viewer = viewer()
    await following(viewer) {
      viewer.open.drag(.exposure, to: 1)
      viewer.open.finishDrag()
      #expect(viewer.open.edit?.canUndo == true)
      await writer.finish()
      #expect(disk[\.exposure] == 1)
      #expect(sync.photosVersion == 0)
      let version = thumbnails.version(of: viewer.photos[2])
      viewer.open(3)
      #expect(await eventually { sync.photosVersion == 1 })
      #expect(await eventually { thumbnails.version(of: viewer.photos[2]) != version })
    }
  }

  @Test func leavingThePhotoEndsADrag() async {
    let viewer = viewer()
    await following(viewer) {
      viewer.open.drag(.exposure, to: 2)
      viewer.open(3)
      await writer.finish()
      #expect(disk[\.exposure] == 2)
    }
  }

  @Test func aLockedEditCannotBeChanged() async {
    disk[\.lock] = .newerVersion
    let viewer = viewer()
    await following(viewer) {
      #expect(viewer.open.edit == nil)
      #expect(viewer.open.notices == [.locked(.newerVersion)])
      viewer.open.drag(.exposure, to: 2)
      viewer.open.finishDrag()
      await writer.finish()
      #expect(disk[\.exposure] == 0)
    }
  }

  @Test func anEditThatASyncBringsIsShownUnlessTheDialIsHeld() async {
    let viewer = viewer()
    await following(viewer) {
      let photo = viewer.open
      disk[\.exposure] = 3
      sync.photosEdited()
      #expect(await eventually { value(photo) == 3 })

      photo.drag(.exposure, to: 4)
      disk[\.exposure] = 2
      await photo.refresh()
      #expect(value(photo) == 4)
      photo.finishDrag()
      await photo.refresh()
      #expect(value(photo) == 4 && disk[\.exposure] == 4)
    }
  }

  // MARK: - Versions

  @Test func theOtherVersionTakesThePlaceOfThisOneUntilTheUserKeepsOne() async {
    disk[\.otherVersions] = 1
    let viewer = viewer()
    await following(viewer) {
      let photo = viewer.open
      #expect(await eventually { photo.notices == [.versions(2)] })
      #expect(photo.canChooseVersion)
      let switching = Task { await photo.useOtherVersion() }
      await Task.yield()
      #expect(!photo.canChooseVersion)
      await switching.value
      #expect(value(photo) == 1)
      #expect(await eventually { photo.canChooseVersion })

      await photo.keepThisVersion()
      #expect(photo.notices.isEmpty && disk[\.otherVersions] == 0)
    }
  }

  @Test func aPhotoThatComesBackIsReadAgain() async {
    disk[\.otherVersions] = 1
    let viewer = viewer()
    await following(viewer) {
      let picture = viewer.open.renderer.picture?.id
      await viewer.open.keepThisVersion()
      viewer.open(4)
      viewer.open(2)
      #expect(await eventually { viewer.open.renderer.isCurrent })
      #expect(viewer.open.notices.isEmpty)
      // A view that is still there must notice that it is another one.
      #expect(viewer.open.renderer.picture?.id != picture)
    }
  }

  // MARK: - With Rust

  @Test func anEditIsStillThereWhenThePhotoIsOpenedAgain() async throws {
    let scratch = try ScratchFolder()
    try scratch.addPhoto("a.NEF.rohsmart")
    let photo = readPhoto(rawFile: scratch.path + "/a.NEF", copy: nil)
    func open() async -> ViewedPhoto {
      let screen = PixelSize(width: 400, height: 400)
      let viewed = ViewedPhoto(photo, screen: screen, writer: writer, files: .onDisk)
      await viewed.load()
      #expect(await eventually { viewed.renderer.isCurrent })
      return viewed
    }
    let first = await open()
    let pixels = try #require(first.renderer.picture?.pixels)
    #expect(max(pixels.width, pixels.height) == 400)
    #expect(pixels.rgba.count == Int(pixels.width * pixels.height * 4))
    let adjustments = try #require(first.edit?.adjustments.map(\.adjustment))
    #expect(Set(adjustments.map(\.name)).count == adjustments.count)
    // The edit page makes room for as many sliders as Light has. The mixer shows those of one color.
    let counts = AdjustmentSection.allCases.map { section in
      adjustments.count { $0.section == section && $0.mixerColor == nil }
    }
    #expect(counts == [6, 4, 4])
    #expect(adjustments.compactMap(\.mixerColor).count == 3 * MixerColor.allCases.count)
    first.drag(.exposure, to: 0.5)
    first.drag(.exposure, to: 1.5)
    first.finishDrag()
    #expect(first.edit?.canUndo == true)

    let second = await open()
    #expect(value(second) == 1.5)
    #expect(second.renderer.picture?.pixels.rgba != pixels.rgba)
    first.undo()
    first.redo()
    first.undo()
    await second.refresh()
    #expect(value(second) == 0)
    #expect(writer.problem == nil)
  }
}

@MainActor
struct SidecarWriterTests {
  @Test func aFailedWriteIsReportedAndTheNextOneStillRuns() async {
    let writer = SidecarWriter()
    #expect(!writer.takeNews())
    writer.write { throw FakeFiles.Broken() }
    await writer.finish()
    #expect(writer.problem == "broken")
    writer.problem = nil
    writer.write {}
    await writer.finish()
    #expect(writer.problem == nil)
    #expect(writer.takeNews() && !writer.takeNews())
  }
}

struct ViewerNoticeTests {
  @Test func aPhotoHasAsManyNoticesAsThereAreThingsToKnow() {
    let photo = Photo.test("a", .outOfDate, otherVersions: 2)
    #expect(
      ViewerNotice.all(of: photo, lock: nil, missingLut: "Film", leftOutLut: nil) == [
        .versions(3), .missingLut("Film"), .outOfDate(isCopy: false),
      ]
    )
    // One that cannot be changed has no versions to choose from.
    #expect(
      ViewerNotice.all(of: photo, lock: .unreadable, missingLut: nil, leftOutLut: nil) == [
        .locked(.unreadable), .outOfDate(isCopy: false),
      ]
    )
    #expect(ViewerNotice.versions(3).text.contains("3 versions"))
    #expect(ViewerNotice.missingLut("Film").text.contains("“Film” is not on this phone"))
    #expect(ViewerNotice.outOfDate(isCopy: true).text.contains("settings. If that does not help"))
  }
}

struct PixelSizeTests {
  @Test func aPhotoIsFittedButNeverEnlarged() {
    let photo = PixelSize(width: 2400, height: 1600)
    #expect(photo.longEdge(fittedTo: PixelSize(width: 1200, height: 2600)) == 1200)
    #expect(photo.longEdge(fittedTo: PixelSize(width: 2600, height: 1200)) == 1800)
    #expect(photo.longEdge(fittedTo: PixelSize(width: 9000, height: 9000)) == 2400)
    #expect(photo.longEdge(fittedTo: PixelSize(width: 0, height: 0)) == 0)
  }
}
