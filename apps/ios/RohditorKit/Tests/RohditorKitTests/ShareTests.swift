import Foundation
import RohditorPhone
import Testing

@testable import RohditorKit

@MainActor
struct ShareJobTests {
  private let scratch: ScratchFolder
  private let sync = PhotoSync(
    account: OneDriveAccount(secrets: FakeSecrets(), http: FakeHTTP()),
    secrets: FakeSecrets(),
    root: "/cloud",
    localFolder: "/photos"
  )

  init() throws {
    scratch = try ScratchFolder()
  }

  private var shared: URL { URL(filePath: scratch.path).appending(path: "shared") }

  private func job(_ photos: [Photo], files: PhotoFiles = .onDisk) -> ShareJob {
    ShareJob(photos: photos, folder: shared, sync: sync, writer: SidecarWriter(), files: files)
  }

  /// The files that a job has left behind.
  private func filesOnDisk() -> [String] {
    let files = FileManager.default.enumerator(atPath: shared.path(percentEncoded: false))
    return (files?.compactMap { $0 as? String } ?? []).filter { $0.hasSuffix(".jpg") }
  }

  @Test func photosBecomeJPEGsAndOneThatCannotIsNamed() async throws {
    for name in ["a.NEF", "b.NEF"] { try scratch.addPhoto(name + ".rohsmart") }
    let photos = ["a.NEF", "gone.NEF", "b.NEF"].map {
      readPhoto(rawFile: scratch.path + "/" + $0, copy: nil)
    }
    let first = job(photos)
    await first.run()
    let result = try #require(first.result)
    #expect(first.done == 3)
    #expect(result.files.map(\.lastPathComponent) == ["a.jpg", "b.jpg"])
    #expect(result.problems.map(\.photo) == ["gone.NEF"])
    #expect(result.problems.first?.reason.contains("no smart preview") == true)
    #expect(result.title == "1 photo can’t be shared")
    #expect(result.shareText == "Share the Other 2")
    #expect(filesOnDisk().count == 2)

    // The next one takes away the files of this one.
    let second = job([photos[0]])
    await second.run()
    #expect(second.result?.problems.isEmpty == true)
    #expect(filesOnDisk().count == 1)
  }

  @Test func aSecondRunLeavesTheFilesAlone() async throws {
    try scratch.addPhoto("a.NEF.rohsmart")
    let job = job([readPhoto(rawFile: scratch.path + "/a.NEF", copy: nil)])
    await job.run()
    let file = try #require(job.result?.files.first)
    await job.run()
    #expect(job.result?.files == [file])
    #expect(FileManager.default.fileExists(atPath: file.path(percentEncoded: false)))
  }

  @Test func aCancelledJobHasNoResult() async {
    let disk = FakeFiles()
    let job = job([.test("0"), .test("1")], files: disk.files)
    let run = Task { await job.run() }
    run.cancel()
    await run.value
    #expect(job.result == nil && job.done == 0)
    #expect(disk[\.opened].count <= 1)
  }

  @Test func aMissingLutIsAProblemButNoReasonNotToShare() {
    var prepared = PreparedPhotos()
    prepared.files = [URL(filePath: "/a.jpg")]
    prepared.withoutLut = [.init(photo: "a", reason: "no LUT")]
    #expect(prepared.title == "1 photo will look different")
    #expect(prepared.shareText == "Share Anyway")
  }
}

struct PhotoSelectionTests {
  private let photos = (0..<6).map { Photo.test("\($0)") }

  private func selected(_ selection: PhotoSelection) -> [String] {
    selection.selected(of: photos).map(\.rawFile)
  }

  @Test func aTapSelectsAndASecondOneNoLonger() {
    var selection = PhotoSelection()
    selection.toggle(photos[3])
    selection.toggle(photos[1])
    #expect(selected(selection) == ["1", "3"])
    selection.toggle(photos[3])
    #expect(selected(selection) == ["1"])
  }

  @Test func aFingerSelectsAllOnItsWayAndCanGoBack() {
    var selection = PhotoSelection()
    selection.toggle(photos[4])
    selection.drag(to: 1, of: photos)
    selection.drag(to: 5, of: photos)
    #expect(selected(selection) == ["1", "2", "3", "4", "5"])
    selection.drag(to: 0, of: photos)
    #expect(selected(selection) == ["0", "1", "4"])
    selection.endDrag()

    // From one that is selected, it takes them away.
    selection.drag(to: 4, of: photos)
    selection.drag(to: 1, of: photos)
    #expect(selected(selection) == ["0"])
  }

  @Test func thePhotoUnderAFingerIsFoundInItsRow() {
    let rows = [
      PhotoRow(photos: 0..<2, widths: [100, 200], height: 130),
      PhotoRow(photos: 2..<3, widths: [150], height: 130),
    ]
    func index(_ x: Double, _ y: Double) -> Int? { photoIndex(x: x, y: y, in: rows, gap: 3) }
    #expect(index(50, 50) == 0)
    #expect(index(150, 129) == 1)
    #expect(index(500, 0) == 1)
    #expect(index(10, 134) == 2)
    // Beside the last row and below it, the nearest one.
    #expect(index(400, 200) == 2)
    #expect(index(-5, 999) == 2)
    #expect(index(-5, -5) == 0)
    #expect(photoIndex(x: 0, y: 0, in: [], gap: 3) == nil)
  }
}
