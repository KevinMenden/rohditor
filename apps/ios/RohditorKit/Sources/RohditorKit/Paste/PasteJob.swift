import Observation
import RohditorPhone

/// Pastes a copied edit to several photos, and can undo that for all of them at once.
///
/// One after the other. Photos that are only in the cloud are downloaded first. One that cannot be changed
/// does not keep the others from it.
@MainActor
@Observable
public final class PasteJob {
  private enum Step { case pasting, pasted, undoing, undone }
  private var step = Step.pasting

  /// How many photos are done in this step.
  public private(set) var done = 0

  /// The photos that were left out, or look different than the copied one.
  public private(set) var problems: [PhotoProblem] = []

  /// How many photos have got the edit.
  public private(set) var pastedCount = 0

  public let photos: [Photo]
  private let edit: CopiedEdit
  private let sync: PhotoSync
  private let writer: SidecarWriter
  private let files: PhotoFiles

  /// What can be undone.
  private var pasted: [(photo: String, edit: any PastedEditProtocol)] = []
  @ObservationIgnored private var isStopped = false

  public init(
    _ edit: CopiedEdit,
    to photos: [Photo],
    sync: PhotoSync,
    writer: SidecarWriter,
    files: PhotoFiles = .onDisk
  ) {
    self.edit = edit
    self.photos = photos
    self.sync = sync
    self.writer = writer
    self.files = files
  }

  public var isPasting: Bool { step == .pasting }

  /// Whether photos are being changed.
  public var isBusy: Bool { step == .pasting || step == .undoing }
  public var canUndo: Bool { step == .pasted && !pasted.isEmpty }

  /// Whether there is nothing left to tell the user, because all photos are as they were.
  public var isUndone: Bool { step == .undone && problems.isEmpty }

  /// How it went, in a few words.
  public var title: String {
    switch step {
    case .pasting: "Pasting the edit"
    case .pasted: pastedCount == 0 ? "Edit not pasted" : "Edit pasted to \(photoCount(pastedCount))"
    case .undoing: "Undoing the paste"
    case .undone: "\(photoCount(problems.count)) not changed back"
    }
  }

  /// Paste the edit to the photos. Call it once.
  public func run() async {
    // The last change of the viewer may still be on its way to the sidecar.
    await writer.finish()
    for photo in photos where !isStopped {
      do {
        let new = try await paste(to: photo)
        pasted.append((photo.name, new))
        if let lut = new.leftOutLut() {
          problems.append(
            PhotoProblem(photo: photo.name, reason: ViewerNotice.lutLeftOut(lut).text)
          )
        }
      } catch {
        problems.append(PhotoProblem(photo: photo.name, reason: errorText(error)))
      }
      done += 1
    }
    pastedCount = pasted.count
    step = .pasted
    if !pasted.isEmpty { sync.photosEdited() }
  }

  /// End ``run()`` after the photo it is at. Those before keep the edit, until ``undo()``.
  public func stop() {
    isStopped = true
  }

  /// Give all photos the edit back that they had, but not those that were edited since.
  public func undo() async {
    guard canUndo else { return }
    step = .undoing
    problems = []
    await writer.finish()
    for (photo, edit) in pasted {
      do {
        if try await !RustQueue.run({ try edit.undo() }) {
          let reason = "This photo was edited after the paste, so it stays as it is."
          problems.append(PhotoProblem(photo: photo, reason: reason))
        }
      } catch {
        problems.append(PhotoProblem(photo: photo, reason: errorText(error)))
      }
    }
    pasted = []
    step = .undone
    sync.photosEdited()
  }

  private func paste(to photo: Photo) async throws -> any PastedEditProtocol {
    try await sync.requirePreview(of: photo)
    let (files, edit) = (files, edit)
    return try await RustQueue.run { try files.paste(edit, photo) }
  }
}
