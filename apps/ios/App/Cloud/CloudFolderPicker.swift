import RohditorKit
import RohditorPhone
import SwiftUI

/// The subfolders of a folder in OneDrive, to open them or to choose the folder itself.
struct CloudFolderPicker: View {
  /// A folder that was opened, `nil` for the top one.
  struct Level: Hashable {
    let folder: CloudFolder?
    /// Its path, to show.
    let path: String

    static let top = Level(folder: nil, path: "OneDrive")

    func opening(_ folder: CloudFolder) -> Level {
      Level(folder: folder, path: "\(path)/\(folder.name)")
    }
  }

  let level: Level
  let account: OneDriveAccount
  let open: (Level) -> Void
  /// Back to the page before the first folder.
  let close: () -> Void
  @State private var listing: CloudFolderListing
  @State private var error: String?

  init(
    level: Level,
    account: OneDriveAccount,
    open: @escaping (Level) -> Void,
    close: @escaping () -> Void
  ) {
    self.level = level
    self.account = account
    self.open = open
    self.close = close
    _listing = State(initialValue: CloudFolderListing(folder: level.folder, account: account))
  }

  var body: some View {
    content
      .navigationTitle(level.folder?.name ?? "OneDrive")
      .navigationBarTitleDisplayMode(.inline)
      .safeAreaInset(edge: .bottom) { chooseButton }
      .task { await listing.load() }
      .alert("Could Not Choose Folder", isPresented: .constant(error != nil)) {
        Button("OK") { error = nil }
      } message: {
        Text(error ?? "")
      }
  }

  @ViewBuilder private var content: some View {
    switch listing.state {
    case .loading:
      ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
    case .loaded(let contents) where contents.subfolders.isEmpty:
      ContentUnavailableView("No Folders in Here", systemImage: "folder")
    case .loaded(let contents):
      List(contents.subfolders, id: \.id) { folder in
        Button {
          open(level.opening(folder))
        } label: {
          Label(folder.name, systemImage: "folder")
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
        }
      }
    case .failed(let reason):
      ContentUnavailableView {
        Label("Cannot Read OneDrive", systemImage: "exclamationmark.icloud")
      } description: {
        Text(reason)
      } actions: {
        if account.isSignedIn {
          Button("Try Again") { Task { await listing.load() } }
        } else {
          Button("Back", action: close)
        }
      }
    }
  }

  @ViewBuilder private var chooseButton: some View {
    if case .loaded(let contents) = listing.state {
      Button {
        choose(contents)
      } label: {
        Text("Use This Folder").frame(maxWidth: .infinity)
      }
      .mainAction()
      .padding(Look.margin)
    }
  }

  private func choose(_ contents: CloudFolderContents) {
    do {
      try account.choose(ChosenCloudFolder(id: contents.id, name: level.path))
      close()
    } catch {
      self.error = errorText(error)
    }
  }
}
