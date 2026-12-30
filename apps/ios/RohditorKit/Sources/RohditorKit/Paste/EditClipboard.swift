import Observation
import RohditorPhone

/// The edit that the user copied last, and its last paste to several photos. Both are for all folders, for
/// as long as the app runs.
@MainActor
@Observable
public final class EditClipboard {
  /// `nil` until something is copied.
  public private(set) var edit: CopiedEdit?

  /// Rises with each copy, to let the user feel it.
  public private(set) var copies = 0

  /// The last paste, until the user closes what it says or has undone it.
  public private(set) var job: PasteJob?

  /// Whether photos can get the edit now. Only one paste runs at a time.
  public var canPaste: Bool { edit != nil && job?.isBusy != true }

  public init() {}

  /// Copy how `photo` looks now, if it can be copied.
  public func copy(from photo: ViewedPhoto) {
    guard let copied = photo.copyEdit() else { return }
    edit = copied
    copies += 1
  }

  /// Paste the edit to `photos`, and wait until that is done.
  public func paste(
    to photos: [Photo],
    sync: PhotoSync,
    writer: SidecarWriter,
    files: PhotoFiles = .onDisk
  ) async {
    guard canPaste, let edit else { return }
    let job = PasteJob(edit, to: photos, sync: sync, writer: writer, files: files)
    self.job = job
    await job.run()
  }

  public func undoPaste() async {
    guard let job else { return }
    await job.undo()
    if job.isUndone { closePaste() }
  }

  /// Forget the last paste, which then cannot be undone any more.
  public func closePaste() {
    if job?.isBusy != true { job = nil }
  }
}
