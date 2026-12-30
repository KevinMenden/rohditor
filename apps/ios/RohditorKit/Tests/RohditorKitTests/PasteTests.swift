import Foundation
import RohditorPhone
import Testing

@testable import RohditorKit

@MainActor
struct PasteJobTests {
  private let disk = FakeFiles()
  private let edit = CopiedEdit(noHandle: .init())
  private let sync = PhotoSync(
    account: OneDriveAccount(secrets: FakeSecrets(), http: FakeHTTP()),
    secrets: FakeSecrets(),
    root: "/cloud",
    localFolder: "/photos"
  )

  private func job(_ photos: [Photo]) -> PasteJob {
    PasteJob(edit, to: photos, sync: sync, writer: SidecarWriter(), files: disk.files)
  }

  @Test func allPhotosGetTheEditAndLoseItAgainAtOnce() async {
    let version = sync.photosVersion
    let job = job((0..<10).map { .test("\($0)") })
    #expect(job.isPasting && job.isBusy && !job.canUndo)
    await job.run()
    #expect(disk[\.pasted] == (0..<10).map(String.init))
    #expect(job.done == 10 && job.problems.isEmpty && !job.isBusy)
    #expect(job.title == "Edit pasted to 10 photos")
    #expect(sync.photosVersion == version + 1)

    #expect(job.canUndo)
    await job.undo()
    #expect(job.isUndone && !job.canUndo)
    #expect(sync.photosVersion == version + 2)
  }

  @Test func aPhotoThatCannotBeChangedIsNamedAndTheOthersGetTheEdit() async {
    let job = job([.test("0"), .test("1", .missing), .test("2")])
    await job.run()
    #expect(disk[\.pasted] == ["0", "2"])
    #expect(job.title == "Edit pasted to 2 photos")
    #expect(job.problems.count == 1)
    #expect(job.problems.first?.reason.contains("no smart preview") == true)
  }

  @Test func withoutAnyPhotoThereIsNothingToUndo() async {
    disk[\.isBroken] = true
    let version = sync.photosVersion
    let job = job([.test("0")])
    await job.run()
    #expect(job.title == "Edit not pasted")
    #expect(job.problems.map(\.reason) == ["broken"])
    #expect(!job.canUndo)
    #expect(sync.photosVersion == version)
  }

  @Test func aLutThatIsLeftOutIsNamed() async {
    disk[\.leftOutLut] = "Night"
    let job = job([.test("0")])
    await job.run()
    #expect(job.title == "Edit pasted to 1 photo")
    #expect(job.problems.first?.reason.contains("Night") == true)
  }

  @Test func aPhotoThatWasEditedSinceIsNotChangedBack() async {
    let job = job([.test("0")])
    await job.run()
    disk[\.isEditedSince] = true
    await job.undo()
    #expect(!job.isUndone && !job.canUndo)
    #expect(job.title == "1 photo not changed back")
    #expect(job.problems.count == 1)
  }

  @Test func aStoppedPasteCanBeUndone() async {
    let job = job([.test("0"), .test("1")])
    job.stop()
    await job.run()
    #expect(disk[\.pasted].isEmpty && job.done == 0)
    #expect(!job.isPasting)
  }

  /// With real files, from the copy to the undo.
  @Test func anEditGoesFromOnePhotoToOthers() async throws {
    let scratch = try ScratchFolder()
    for name in ["a", "b", "c"] { try scratch.addPhoto("\(name).NEF.rohsmart") }
    let path = { (name: String) in "\(scratch.path)/\(name).NEF" }
    func exposure(_ name: String) throws -> Double? {
      try openPhoto(rawFile: path(name), copy: nil).editState()
        .adjustments.first { $0.adjustment == .exposure }?.value
    }

    let source = try openPhoto(rawFile: path("a"), copy: nil)
    #expect(!source.hasLook())
    source.dragAdjustment(adjustment: .exposure, value: 1.5)
    #expect(source.hasLook())
    let job = PasteJob(
      source.copyEdit(),
      to: ["b", "c"].map { readPhoto(rawFile: path($0), copy: nil) },
      sync: sync,
      writer: SidecarWriter()
    )
    await job.run()
    #expect(try exposure("b") == 1.5)
    #expect(try exposure("c") == 1.5)
    await job.undo()
    #expect(job.isUndone)
    #expect(try exposure("b") == 0)
  }
}

@MainActor
struct ViewerPasteTests {
  private let disk = FakeFiles()
  private let writer = SidecarWriter()

  private func photo() async -> ViewedPhoto {
    let photo = ViewedPhoto(
      .test("0"),
      screen: PixelSize(width: 1200, height: 2600),
      writer: writer,
      files: disk.files
    )
    await photo.load()
    return photo
  }

  private func value(_ photo: ViewedPhoto) -> Double? { photo.edit?.adjustments.first?.value }

  @Test func onlyAPhotoWithALookIsCopied() async {
    let clipboard = EditClipboard()
    let photo = await photo()
    #expect(!photo.canCopyEdit)
    clipboard.copy(from: photo)
    #expect(clipboard.edit == nil && clipboard.copies == 0)
    photo.drag(.exposure, to: 1)
    #expect(photo.canCopyEdit)
    clipboard.copy(from: photo)
    #expect(clipboard.edit != nil && clipboard.copies == 1)
  }

  @Test func aPasteIsSavedAndCanBeUndone() async {
    let photo = await photo()
    await photo.paste(CopiedEdit(noHandle: .init()))
    #expect(value(photo) == 3)
    await writer.finish()
    #expect(disk[\.exposure] == 3)
    photo.undo()
    #expect(value(photo) == 0)
    await writer.finish()
    #expect(disk[\.exposure] == 0)
  }

  @Test func theLutThatIsLeftOutIsToldUntilTheNextChange() async {
    disk[\.leftOutLut] = "Night"
    let photo = await photo()
    await photo.paste(CopiedEdit(noHandle: .init()))
    #expect(photo.notices == [.lutLeftOut("Night")])
    photo.undo()
    #expect(photo.notices.isEmpty)
  }

  @Test func aLockedPhotoIsNeitherCopiedNorChanged() async {
    disk[\.lock] = .unreadable
    disk[\.exposure] = 1
    let photo = await photo()
    #expect(!photo.canCopyEdit)
    await photo.paste(CopiedEdit(noHandle: .init()))
    await writer.finish()
    #expect(disk[\.exposure] == 1)
  }
}
