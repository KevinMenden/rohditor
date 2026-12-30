import RohditorKit
import SwiftUI

/// Copies the look of the open photo, or gives it the one that was copied from another.
struct EditMenu: View {
  let viewer: PhotoViewer

  @Environment(EditClipboard.self) private var clipboard

  var body: some View {
    Menu("More", systemImage: "ellipsis") {
      Button("Copy Edit", systemImage: "doc.on.doc") { clipboard.copy(from: viewer.open) }
        .disabled(!viewer.open.canCopyEdit)
      Button("Paste Edit", systemImage: "doc.on.clipboard") {
        guard let edit = clipboard.edit else { return }
        Task { await viewer.paste(edit) }
      }
      .disabled(clipboard.edit == nil || viewer.open.edit == nil)
      Divider()
      Button("Undo", systemImage: "arrow.uturn.backward", action: viewer.undo)
        .disabled(viewer.open.edit?.canUndo != true)
    }
    .sensoryFeedback(.success, trigger: clipboard.copies)
  }
}
