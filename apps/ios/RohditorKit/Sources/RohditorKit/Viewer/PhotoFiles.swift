import RohditorPhone

/// What the viewer does with the files of a photo. The tests have some that need no files. All of it
/// blocks.
public struct PhotoFiles: Sendable {
  /// The photo as it is on disk now.
  var read: @Sendable (Photo) -> Photo

  /// Loads the smart preview and the edit into memory.
  var open: @Sendable (Photo) throws -> any OpenPhotoProtocol

  /// Lets the edit and the other version of it trade places.
  var useOther: @Sendable (Photo) throws -> Void

  /// Gives a photo that is not open the look of the edit, and saves that.
  var paste: @Sendable (CopiedEdit, Photo) throws -> any PastedEditProtocol

  public static let onDisk = PhotoFiles(
    read: { readPhoto(rawFile: $0.rawFile, copy: $0.copy) },
    open: { try openPhoto(rawFile: $0.rawFile, copy: $0.copy) },
    useOther: {
      try useOtherVersion(rawFile: $0.rawFile, copy: $0.copy, device: PhotoSync.deviceName)
    },
    paste: { try pasteEdit(rawFile: $1.rawFile, copy: $1.copy, edit: $0) }
  )
}
