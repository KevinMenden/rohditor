import RohditorKit
import RohditorPhone
import SwiftUI

/// The library: the main folder, and above it the subfolder or the photo that was opened.
struct LibraryView: View {
  /// What can be opened from a folder.
  enum Destination: Hashable {
    case folder(Subfolder)
    case photo(OpenedPhoto)
  }

  @Environment(OneDriveAccount.self) private var account
  @Environment(PhotoSync.self) private var sync
  @Environment(BackgroundSync.self) private var backgroundSync
  @Environment(Thumbnails.self) private var thumbnails
  @Environment(SidecarWriter.self) private var writer
  @Environment(\.scenePhase) private var scenePhase
  @State private var path: [Destination] = []

  /// The photo that the viewer shows or showed last, to have its tile on the screen.
  @State private var shown: PhotoID?
  @State private var isEditing = false

  /// Connects the open photo with its tile.
  @Namespace private var tiles

  var body: some View {
    NavigationStack(path: $path) {
      page(of: nil)
        .navigationDestination(for: Destination.self) { destination in
          switch destination {
          case .folder(let folder):
            page(of: folder)
          case .photo(let opened):
            ViewerPage(
              viewer: PhotoViewer(
                photos: opened.photos,
                first: opened.index,
                sync: sync,
                thumbnails: thumbnails,
                writer: writer
              ),
              tiles: tiles,
              shown: $shown,
              isEditing: $isEditing
            )
          }
        }
    }
    .saveProblemAlert(isOnTop: !isEditing)
    // The user chose another folder, and what is open is not in it.
    .onChange(of: sync.photoFolder) {
      path = []
      isEditing = false
    }
    .onChange(of: scenePhase) {
      switch scenePhase {
      case .active:
        backgroundSync.appIsBack()
        // It may have failed while the phone was locked.
        account.load()
        sync.start()
      case .background:
        BackgroundWork.scheduleRegularSync(backgroundSync)
        BackgroundWork.syncAfterLeaving(backgroundSync)
      case .inactive: break
      @unknown default: break
      }
    }
  }

  private func page(of folder: Subfolder?) -> some View {
    FolderPage(
      folder: folder,
      reader: FolderReader(path: folder?.path ?? "", sync: sync, thumbnails: thumbnails),
      tiles: tiles,
      shown: shown,
      open: { path.append($0) }
    )
  }
}
