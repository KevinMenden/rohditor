import RohditorPhone

/// What tells a photo or virtual copy from the others, also after it was read again.
public struct PhotoID: Hashable, Sendable {
  let rawFile: String
  let copy: UInt32?
}

extension Photo: Identifiable {
  public var id: PhotoID { PhotoID(rawFile: rawFile, copy: copy) }

  /// Whether its smart preview is on the phone and can be shown.
  public var hasSmartPreview: Bool {
    switch smartPreview {
    case .current, .outOfDate: true
    case .inCloud, .missing, .tooOld, .tooNew, .unreadable: false
    }
  }

  /// Whether it can be opened. One that is in the cloud is downloaded for it.
  public var canOpen: Bool { hasSmartPreview || smartPreview == .inCloud }
}

extension Subfolder: Identifiable {
  public var id: String { path }

  /// How many photos are in it, in words.
  public var photoCount: String { photos == 1 ? "1 photo" : "\(photos) photos" }
}
