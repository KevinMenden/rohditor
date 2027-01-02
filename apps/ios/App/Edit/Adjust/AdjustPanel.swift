import RohditorKit
import RohditorPhone
import SwiftUI

/// The sliders of one adjustment section, below a row with what acts on more than one of them. While a slider is
/// dragged, that row shows its value, which may be under the finger.
struct AdjustPanel: View {
  let photo: ViewedPhoto
  let adjustments: [AdjustmentState]
  let blackAndWhite: Bool
  let section: AdjustmentSection

  @Environment(\.verticalSizeClass) private var height
  @State private var dragged: Adjustment?

  var body: some View {
    VStack(spacing: 4) {
      header
      // They only scroll where they do not fit, such as on a phone on its side.
      ViewThatFits(in: .vertical) {
        sliders
        ScrollView { sliders }.scrollIndicators(.hidden)
      }
    }
    .padding(.horizontal, Look.margin)
    // Beyond that they would leave no room for the photo.
    .dynamicTypeSize(...DynamicTypeSize.accessibility1)
  }

  private var header: some View {
    HStack {
      switch section {
      case .light: autoButton
      case .color:
        Toggle(
          "Black and White",
          isOn: Binding(
            get: { blackAndWhite },
            set: { photo.setBlackAndWhite($0) }
          )
        )
        .font(.subheadline)
        .fixedSize()
      case .effects: EmptyView()
      }
      Spacer()
      resetMenu
    }
    .frame(minHeight: 44)
    .opacity(photo.isDragging ? 0 : 1)
    .disabled(photo.isDragging)
    .overlay {
      if photo.isDragging, let state = adjustments.first(where: { $0.adjustment == dragged }) {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
          Text(state.adjustment.name)
            .font(.subheadline)
            .foregroundStyle(Look.secondaryText)
          Text(state.text)
            .font(.title2.weight(.semibold))
            .monospacedDigit()
        }
        .lineLimit(1)
        // The slider says it.
        .accessibilityHidden(true)
      }
    }
  }

  private var sliders: some View {
    ZStack(alignment: .bottom) {
      // Every section is as high as the one with the most sliders, so that the photo keeps its size. Beside
      // the photo there is no need for that.
      if height != .compact {
        rows(Adjustment.allCases.filter { $0.section == .light }, id: \.self) { _ in
          Text(verbatim: " ")
            .font(AdjustmentSlider.font)
            .frame(minHeight: AdjustmentSlider.height)
        }
        .hidden()
      }
      rows(shown, id: \.adjustment, content: slider)
    }
  }

  private var shown: [AdjustmentState] { adjustments.filter { $0.adjustment.section == section } }

  private func rows<Row>(
    _ rows: [Row],
    id: KeyPath<Row, Adjustment>,
    @ViewBuilder content: @escaping (Row) -> some View
  ) -> some View {
    VStack(spacing: 4) {
      ForEach(rows, id: id, content: content)
    }
  }

  private func slider(_ state: AdjustmentState) -> some View {
    AdjustmentSlider(
      state: state,
      onDrag: {
        dragged = state.adjustment
        photo.drag(state.adjustment, to: $0)
      },
      onDragEnd: photo.finishDrag,
      onReset: { photo.reset([state.adjustment]) }
    )
  }

  private var autoButton: some View {
    Button("Auto", systemImage: "wand.and.sparkles") {
      Task { await photo.autoTone() }
    }
    .font(.subheadline)
    .frame(minWidth: 44, minHeight: 44)
    .accessibilityHint("Sets Exposure, Highlights, Shadows and Blacks")
  }

  private var resetMenu: some View {
    Menu("Reset", systemImage: "arrow.counterclockwise") {
      Button("Reset \(section.name)") { photo.reset(shown.map(\.adjustment)) }
        .disabled(!shown.contains(where: \.changed))
      Button("Reset All", role: .destructive, action: photo.resetAll)
    }
    .labelStyle(.iconOnly)
    .frame(minWidth: 44, minHeight: 44)
    .disabled(!adjustments.contains(where: \.changed))
  }
}
