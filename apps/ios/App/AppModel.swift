import Foundation
import RohditorKit

/// What all screens share, and where the app keeps its files.
///
/// The places are those of the Flutter app, so that its photos and edits are still there.
struct AppModel {
  let account: OneDriveAccount
  let sync: PhotoSync
  let backgroundSync: BackgroundSync
  let thumbnails: Thumbnails
  let writer = SidecarWriter()
  let clipboard = EditClipboard()
  let speed = SpeedMeter()

  init() {
    let secrets = KeychainStore()
    account = OneDriveAccount(secrets: secrets, http: URLSessionClient())
    let root = URL.applicationSupportDirectory.appending(path: "cloud").path(percentEncoded: false)
    sync = PhotoSync(
      account: account,
      secrets: secrets,
      root: root,
      localFolder: Self.localFolder.path(percentEncoded: false)
    )
    backgroundSync = BackgroundSync(account: account, sync: sync, root: root)
    thumbnails = Thumbnails(
      folder: URL.cachesDirectory.appending(path: "thumbs").path(percentEncoded: false)
    )
    account.load()
  }

  /// Where photos are read from while no OneDrive folder is chosen: a folder that a computer can write
  /// to over USB (README.md).
  private static var localFolder: URL {
    #if DEBUG
      // The UI tests bring their own.
      if let path = ProcessInfo.processInfo.environment["ROHDITOR_PHOTOS"] {
        return URL(filePath: path)
      }
    #endif
    let folder = URL.documentsDirectory.appending(path: "photos")
    // If this fails, the library says that it cannot read the folder.
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    return folder
  }
}
