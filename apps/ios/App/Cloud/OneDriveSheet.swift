import RohditorKit
import SwiftUI

/// Signing in to OneDrive and out again, choosing the folder that holds the photos, and how their sync
/// is going.
struct OneDriveSheet: View {
  enum Destination: Hashable {
    case folders(CloudFolderPicker.Level)
    case licenses
  }

  @Environment(OneDriveAccount.self) private var account
  @Environment(\.dismiss) private var dismiss
  @State private var path: [Destination] = []

  var body: some View {
    NavigationStack(path: $path) {
      Form {
        if account.isSignedIn {
          folderSection
          if account.folder != nil { SyncSection() }
          Section {
            Button("Sign Out", role: .destructive) { account.signOut() }
          }
        } else {
          SignInSection { path = [.folders(.top)] }
        }
        Section {
          NavigationLink("Licenses", value: Destination.licenses)
        }
      }
      .navigationTitle("OneDrive")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("Close", systemImage: "xmark") { dismiss() }
        }
      }
      .navigationDestination(for: Destination.self) { destination in
        switch destination {
        case .folders(let level):
          CloudFolderPicker(
            level: level,
            account: account,
            open: { path.append(.folders($0)) },
            close: { path = [] }
          )
        case .licenses:
          LicensesPage()
        }
      }
    }
  }

  private var folderSection: some View {
    Section {
      NavigationLink(value: Destination.folders(.top)) {
        LabeledContent("Photo Folder", value: account.folder?.name ?? "None chosen")
      }
    } footer: {
      if account.folder == nil { Text("Choose the folder that holds your photos.") }
    }
  }
}
