import RohditorPhone

/// What the user should know about the open photo. Most photos have nothing.
public enum ViewerNotice: Hashable, Sendable {
  case locked(EditLock)

  /// There are so many, from edits on two devices that could not be merged.
  case versions(Int)
  case missingLut(String)

  /// The LUT of the edit that was just pasted.
  case lutLeftOut(String)
  case outOfDate(isCopy: Bool)

  static func all(
    of photo: Photo,
    lock: EditLock?,
    missingLut: String?,
    leftOutLut: String?
  ) -> [ViewerNotice] {
    var notices: [ViewerNotice] = []
    if let lock {
      notices.append(.locked(lock))
    } else if photo.otherVersions > 0 {
      notices.append(.versions(Int(photo.otherVersions) + 1))
    }
    if let missingLut { notices.append(.missingLut(missingLut)) }
    if let leftOutLut { notices.append(.lutLeftOut(leftOutLut)) }
    if photo.smartPreview == .outOfDate { notices.append(.outOfDate(isCopy: photo.copy != nil)) }
    return notices
  }

  public var text: String {
    switch self {
    case .locked(.newerVersion):
      "This photo was edited in a newer Rohditor. Update the app to change it."
    case .locked(.unreadable):
      "The edits of this photo cannot be read, so it cannot be changed here."
    case .versions(2):
      "Edited on two devices. Compare the versions and keep one; the other is deleted."
    case .versions(let count):
      "There are \(count) versions of this edit. Compare them and keep one; the others are deleted."
    case .missingLut(let name):
      """
      The LUT “\(name)” is not on this phone, so the photo looks different on the computer. Open the \
      photo there to send the LUT.
      """
    case .lutLeftOut(let name):
      """
      Pasted without the LUT “\(name)”, which is not in the folder of this photo. Choose it for the photo \
      on the computer.
      """
    case .outOfDate(let isCopy):
      """
      This preview is out of date, so the photo may look different on the computer. To update it, open \
      its folder in Rohditor there, with “Write smart previews” on in the settings.
      """
        // The desktop develops the preview for the edit of the original.
        + (isCopy
          ? """
           If that does not help, this copy may have other lens, detail or highlight reconstruction \
          settings than its original, whose preview it shares.
          """ : "")
    }
  }
}
