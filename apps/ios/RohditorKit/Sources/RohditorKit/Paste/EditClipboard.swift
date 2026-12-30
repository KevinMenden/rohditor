import Observation
import RohditorPhone

/// The edit that the user copied last, for all folders and for as long as the app runs.
@MainActor
@Observable
public final class EditClipboard {
  /// `nil` until something is copied.
  public private(set) var edit: CopiedEdit?

  /// Rises with each copy, to let the user feel it.
  public private(set) var copies = 0

  public init() {}

  /// Copy how `photo` looks now, if it can be copied.
  public func copy(from photo: ViewedPhoto) {
    guard let copied = photo.copyEdit() else { return }
    edit = copied
    copies += 1
  }
}
