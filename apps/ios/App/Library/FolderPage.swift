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
  @Environment(SidecarWriter.self) private var writer
  @Environment(EditClipboard.self) private var clipboard
  @State private var reader: FolderReader
  @State private var isOneDriveOpen = false

  /// The selected photos, `nil` while the user does not select any.
  @State private var selection: PhotoSelection?
  @State private var share: ShareJob?

  /// The last paste, until the user closes what it says.
  @State private var paste: PasteJob?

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
            .disabled(selection != nil)
            .opacity(selection == nil ? 1 : 0.4)
          PhotoGrid(
            photos: contents.photos,
            tiles: tiles,
            shown: shown,
            page: page,
            selection: $selection
          ) {
            open(.photo(OpenedPhoto(photos: contents.photos, index: $0)))
          }
        }
      }
    }
    .overlay { placeholder }
    .safeAreaInset(edge: .bottom) {
      if let paste {
        PasteCard(job: paste) { self.paste = nil }.id(ObjectIdentifier(paste))
      }
    }
    .background(Look.page)
    .navigationTitle(title)
    .navigationSubtitle(selection == nil ? subtitle : "")
    .toolbarTitleDisplayMode(folder == nil ? .inlineLarge : .inline)
    .toolbar { toolbar }
    // A swipe from the edge would take the selection with it.
    .navigationBarBackButtonHidden(selection != nil)
    .shareSheet(for: $share) { selection = nil }
    .sheet(isPresented: $isOneDriveOpen) { OneDriveSheet() }
    .refreshable { await reader.refresh() }
    .task { await reader.follow() }
  }

  private var photos: [Photo] { reader.contents?.photos ?? [] }

  /// The selected photos that are still there.
  private var selected: [Photo] { selection?.selected(of: photos) ?? [] }

  private var title: String {
    guard selection != nil else { return folder?.name ?? "Library" }
    switch selected.count {
    case 0: return "Select Photos"
    case 1: return "1 Photo Selected"
    case let count: return "\(count) Photos Selected"
    }
  }

  @ToolbarContentBuilder private var toolbar: some ToolbarContent {
    if selection == nil {
      if !photos.isEmpty {
        ToolbarItem(placement: .topBarTrailing) {
          Button("Select") { selection = PhotoSelection() }
        }
      }
      if folder == nil {
        ToolbarItem(placement: .topBarTrailing) {
          Button("OneDrive", systemImage: cloudSymbol) { isOneDriveOpen = true }
        }
      }
    } else {
      ToolbarItem(placement: .topBarTrailing) {
        Button("Cancel", systemImage: "xmark") { selection = nil }
      }
      ToolbarItem(placement: .bottomBar) {
        Button("Share", systemImage: "square.and.arrow.up") {
          share = ShareJob(photos: selected, sync: sync, writer: writer)
        }
        .disabled(selected.isEmpty)
      }
      ToolbarSpacer(.flexible, placement: .bottomBar)
      ToolbarItem(placement: .bottomBar) {
        Button("Paste Edit", systemImage: "doc.on.clipboard", action: pasteEdit)
          .disabled(selected.isEmpty || clipboard.edit == nil || paste?.isBusy == true)
      }
    }
  }

  /// Paste the copied edit to the selected photos, and end the selecting to show how they look.
  private func pasteEdit() {
    guard let edit = clipboard.edit else { return }
    let job = PasteJob(edit, to: selected, sync: sync, writer: writer)
    paste = job
    selection = nil
    Task { await job.run() }
  }

  /// How many folders and photos there are, and how the sync is going.
  private var subtitle: String {
    let folders = reader.contents?.subfolders.count ?? 0
    let photos = photos.count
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
    if account.folder == nil {
      return """
        Choose your OneDrive folder with the cloud button, or copy smart previews (.rohsmart) and \
        sidecars (.rohdit) from a computer into the folder “photos” of this app.
        """
    }
    if sync.isSyncing { return "Getting your photos…" }
    return sync.error
      ?? """
      Turn on “Write smart previews” in Rohditor on the computer. Photos you open or edit there show \
      up here.
      """
  }
}
