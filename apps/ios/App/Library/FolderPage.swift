import RohditorKit
import RohditorPhone
import SwiftUI

/// A folder of the library: its subfolders, and below them its photos.
struct FolderPage: View {
  /// `nil` for the main folder.
  let folder: Subfolder?
  let tiles: Namespace.ID

  /// The photo that the viewer shows or showed last.
  let shown: PhotoID?
  let open: (LibraryView.Destination) -> Void

  @Environment(OneDriveAccount.self) private var account
  @Environment(PhotoSync.self) private var sync
  @State private var reader: FolderReader
  @State private var isOneDriveOpen = false

  init(
    folder: Subfolder?,
    reader: @autoclosure () -> FolderReader,
    tiles: Namespace.ID,
    shown: PhotoID?,
    open: @escaping (LibraryView.Destination) -> Void
  ) {
    self.folder = folder
    self.tiles = tiles
    self.shown = shown
    self.open = open
    _reader = State(initialValue: reader())
  }

  var body: some View {
    ScrollViewReader { page in
      ScrollView {
        if let contents = reader.contents {
          FolderGrid(folders: contents.subfolders) { open(.folder($0)) }
          PhotoGrid(photos: contents.photos, tiles: tiles, shown: shown, page: page) {
            open(.photo(OpenedPhoto(photos: contents.photos, index: $0)))
          }
        }
      }
    }
    .overlay { placeholder }
    .background(Look.page)
    .navigationTitle(folder?.name ?? "Library")
    .navigationSubtitle(subtitle)
    .toolbarTitleDisplayMode(folder == nil ? .inlineLarge : .inline)
    .toolbar {
      if folder == nil {
        ToolbarItem(placement: .topBarTrailing) {
          Button("OneDrive", systemImage: cloudSymbol) { isOneDriveOpen = true }
        }
      }
    }
    .sheet(isPresented: $isOneDriveOpen) { OneDriveSheet() }
    .refreshable { await reader.refresh() }
    .task { await reader.follow() }
  }

  /// How many folders and photos there are, and how the sync is going.
  private var subtitle: String {
    let folders = reader.contents?.subfolders.count ?? 0
    let photos = reader.contents?.photos.count ?? 0
    var parts: [String] = []
    if folders > 0 { parts.append(folders == 1 ? "1 folder" : "\(folders) folders") }
    if photos > 0 { parts.append(photos == 1 ? "1 photo" : "\(photos) photos") }
    if account.folder != nil { parts.append(sync.summary) }
    return parts.joined(separator: " · ")
  }

  private var cloudSymbol: String {
    if account.folder == nil { return "cloud" }
    if sync.isSyncing { return "arrow.trianglehead.2.clockwise.rotate.90.icloud" }
    return sync.error == nil ? "checkmark.icloud" : "exclamationmark.icloud"
  }

  /// What is shown while there are no photos.
  @ViewBuilder private var placeholder: some View {
    if let error = reader.error {
      ContentUnavailableView(
        "Cannot Read Folder",
        systemImage: "exclamationmark.triangle",
        description: Text(error)
      )
    } else if let contents = reader.contents {
      if contents.subfolders.isEmpty, contents.photos.isEmpty {
        ContentUnavailableView(
          "No Photos",
          systemImage: "photo.on.rectangle",
          description: Text(emptyText)
        )
      }
    } else {
      ProgressView()
    }
  }

  private var emptyText: String {
    if folder != nil { return "There are no photos in this folder any more." }
    if account.folder == nil { return "Choose your OneDrive folder with the cloud button." }
    if sync.isSyncing { return "Getting your photos…" }
    return sync.error
      ?? """
      Turn on “Write smart previews” in Rohditor on the computer. Photos you open or edit there show \
      up here.
      """
  }
}
