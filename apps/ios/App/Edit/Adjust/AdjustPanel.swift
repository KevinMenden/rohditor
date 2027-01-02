import RohditorKit
import RohditorPhone
import SwiftUI

/// The tool that changes one adjustment at a time: buttons to choose it, its value, and the dial that
/// changes it. While the dial turns, only the value and the dial are there.
struct AdjustPanel: View {
  let photo: ViewedPhoto
  let adjustments: [AdjustmentState]
  let blackAndWhite: Bool

  @State private var chosen = Adjustment.exposure

  var body: some View {
    VStack(spacing: 10) {
      Toggle(
        "Black and White",
        isOn: Binding(
          get: { blackAndWhite },
          set: { photo.setBlackAndWhite($0) }
        )
      )
      .padding(.horizontal, Look.margin)
      .opacity(photo.isDragging ? 0 : 1)
      .disabled(photo.isDragging)
      AdjustmentButtons(adjustments: adjustments, chosen: $chosen)
        .opacity(photo.isDragging ? 0 : 1)
      if let state = adjustments.first(where: { $0.adjustment == chosen }) {
        header(state)
        Dial(
          state: state,
          onDrag: { photo.drag(chosen, to: $0) },
          onDragEnd: photo.finishDrag,
          onReset: { photo.reset(chosen) }
        )
        // Of its own for each adjustment, so that a drag never goes on with another one.
        .id(chosen)
      }
    }
    .onChange(of: adjustments.map(\.adjustment)) { _, visible in
      if !visible.contains(chosen), let first = visible.first {
        chosen = first
      }
    }
  }

  /// The value in the middle, and beside it the automatic light and the way back.
  private func header(_ state: AdjustmentState) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: 8) {
      Text(state.adjustment.name)
        .font(.subheadline)
        .foregroundStyle(Look.secondaryText)
      Text(state.text)
        .font(.title2.weight(.semibold))
        .monospacedDigit()
        .scaleEffect(photo.isDragging ? 1.4 : 1, anchor: .leading)
    }
    .lineLimit(1)
    .minimumScaleFactor(0.6)
    // The dial says it.
    .accessibilityHidden(true)
    .frame(maxWidth: .infinity)
    .overlay(alignment: .leading) { autoButton.opacity(photo.isDragging ? 0 : 1) }
    .overlay(alignment: .trailing) { resetMenu(state).opacity(photo.isDragging ? 0 : 1) }
    .padding(.horizontal, Look.margin)
  }

  private var autoButton: some View {
    Button {
      Task { await photo.autoTone() }
    } label: {
      Label("Auto", systemImage: "wand.and.sparkles")
        .labelStyle(.iconOnly)
        // In the label, so that all of it can be tapped.
        .frame(minWidth: 44, minHeight: 44)
        .contentShape(.rect)
    }
    .accessibilityHint("Sets Exposure, Highlights, Shadows and Blacks")
  }

  private func resetMenu(_ state: AdjustmentState) -> some View {
    Menu("Reset", systemImage: "arrow.counterclockwise") {
      Button("Reset \(state.adjustment.name)") { photo.reset(chosen) }
        .disabled(!state.changed)
      Button("Reset All", role: .destructive, action: photo.resetAll)
    }
    .labelStyle(.iconOnly)
    .frame(minWidth: 44, minHeight: 44)
    .disabled(!adjustments.contains(where: \.changed))
  }
}
