import RohditorPhone

/// What there is to know about the smart preview and the edit of a photo in the library.
public enum PhotoNotice: Equatable, Sendable {
  /// There are so many, from edits on two devices that could not be merged.
  case versions(Int)
  case outOfDate
  case inCloud
  case missing
  case tooOld
  case tooNew
  case damaged

  /// `nil` when all is well.
  public init?(_ photo: Photo) {
    if photo.hasSmartPreview, photo.otherVersions > 0 {
      self = .versions(Int(photo.otherVersions) + 1)
      return
    }
    switch photo.smartPreview {
    case .current: return nil
    case .outOfDate: self = .outOfDate
    case .inCloud: self = .inCloud
    case .missing: self = .missing
    case .tooOld: self = .tooOld
    case .tooNew: self = .tooNew
    case .unreadable: self = .damaged
    }
  }

  public var text: String {
    switch self {
    case .versions(let count): "\(count) versions"
    case .outOfDate: "Out of date"
    case .inCloud: "In OneDrive"
    case .missing: "No preview"
    case .tooOld: "Preview too old"
    case .tooNew: "Preview too new"
    case .damaged: "Damaged preview"
    }
  }

  /// Why the photo does not open, and what helps. `nil` if it opens.
  public var explanation: String? {
    let onComputer =
      "open the photo in Rohditor on your computer, with “Write smart previews” on in its settings."
    return switch self {
    case .versions, .outOfDate, .inCloud: nil
    case .missing: "This photo has no smart preview yet. To write it, \(onComputer)"
    case .tooOld:
      "This smart preview was written by an older Rohditor. To write it again, \(onComputer)"
    case .tooNew: "This smart preview was written by a newer Rohditor. Update this app to see it."
    case .damaged: "This smart preview is damaged. To write it again, \(onComputer)"
    }
  }
}
