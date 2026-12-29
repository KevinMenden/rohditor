import RohditorKit
import RohditorPhone
import SwiftUI

/// Steps back and forth through the changes, and ends the editing. It is the same for all tools.
struct EditTopBar: View {
  let photo: ViewedPhoto
  let edit: EditState
  let close: () -> Void

  var body: some View {
    HStack(spacing: 10) {
      Button("Undo", systemImage: "arrow.uturn.backward", action: photo.undo)
        .disabled(!edit.canUndo)
      Button("Redo", systemImage: "arrow.uturn.forward", action: photo.redo)
        .disabled(!edit.canRedo)
      Spacer()
      Button("Done", systemImage: "checkmark", action: close)
        .buttonStyle(.glassProminent)
        .tint(Look.accent)
        .foregroundStyle(.black)
    }
    .labelStyle(.iconOnly)
    .buttonStyle(.glass)
    .buttonBorderShape(.circle)
    .controlSize(.large)
    .padding(.horizontal, Look.margin)
  }
}
