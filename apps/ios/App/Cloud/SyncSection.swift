import RohditorKit
import RohditorPhone
import SwiftUI

/// How the sync is going, and its settings.
struct SyncSection: View {
  /// The choices for the space that smart previews may take, in megabytes.
  private static let sizes = [500, 1000, 2000, 5000, 10000, 20000]

  @Environment(PhotoSync.self) private var sync
  @Environment(BackgroundSync.self) private var backgroundSync
  @State private var settingError: String?

  var body: some View {
    Section("Sync") {
      LabeledContent {
        Button("Sync Now") { sync.start() }
          .disabled(sync.isSyncing)
          .onAppear { backgroundSync.readRuns() }
      } label: {
        Text(sync.summary)
        if let error = sync.error {
          Text(error).foregroundStyle(.red)
          Text(sync.lastSyncText)
        } else {
          Text(backgroundSync.summary)
        }
      }
      ForEach(sync.skipped, id: \.name) { skipped in
        Label {
          Text(skipped.name)
          Text(skipped.explanation).font(.footnote).foregroundStyle(Look.secondaryText)
        } icon: {
          Image(systemName: "exclamationmark.triangle")
        }
      }
    }
    Section {
      Picker("Space for Photos", selection: size) {
        ForEach(Self.sizes, id: \.self) { megabytes in
          Text(megabytes < 1000 ? "\(megabytes) MB" : "\(megabytes / 1000) GB").tag(megabytes)
        }
      }
    } footer: {
      if let settingError {
        Text(settingError).foregroundStyle(.red)
      } else {
        Text("Photos beyond it stay in OneDrive until you open them.")
      }
    }
  }

  private var size: Binding<Int> {
    Binding {
      sync.cacheMegabytes
    } set: { megabytes in
      do {
        try sync.setCacheMegabytes(megabytes)
        settingError = nil
      } catch {
        settingError = errorText(error)
      }
    }
  }
}
