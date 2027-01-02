import RohditorKit
import RohditorPhone
import SwiftUI

/// The sliders of one adjustment section, below a row with what acts on more than one of them. While a slider
/// is dragged, that row shows its value, which may be under the finger.
struct AdjustPanel: View {
  private static let spacing = 4.0
  private static let headerHeight = 44.0

  let photo: ViewedPhoto
  let adjustments: [AdjustmentState]
  let blackAndWhite: Bool
  let section: AdjustmentSection

  @Environment(\.verticalSizeClass) private var height
  @State private var dragged: Adjustment?

  /// Whether the Color section shows the color mixer in place of its other sliders.
  @State private var opensMixer = false
  @State private var mixerColor = MixerColor.red

  var body: some View {
    ZStack(alignment: .bottom) {
      // Every section is as high as the one with the most sliders, so that the photo keeps its size. Beside
      // the photo there is no need for that.
      if height != .compact { roomForAll.hidden() }
      VStack(spacing: Self.spacing) {
        header
        // They only scroll where they do not fit, such as on a phone on its side.
        ViewThatFits(in: .vertical) {
          sliders
          ScrollView { sliders }.scrollIndicators(.hidden)
        }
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
      case .color where showsMixer: mixerBackButton
      case .color:
        Toggle(
          "Black and White",
          isOn: Binding(
            get: { blackAndWhite },
            set: { photo.setBlackAndWhite($0) }
          )
        )
        .font(.subheadline)
        // The tint of the app is as white as the knob.
        .tint(Look.accent)
        .fixedSize()
      case .effects: EmptyView()
      }
      Spacer()
      resetMenu
    }
    .frame(minHeight: Self.headerHeight)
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
    VStack(spacing: Self.spacing) {
      if showsMixer {
        MixerColorPicker(
          changed: Set(mixer.filter(\.changed).compactMap(\.adjustment.mixerColor)),
          color: $mixerColor
        )
      }
      ForEach(shown, id: \.adjustment, content: slider)
      if !showsMixer, !mixer.isEmpty {
        ColorMixerRow(isChanged: mixer.contains(where: \.changed)) { opensMixer = true }
      }
    }
  }

  private var roomForAll: some View {
    VStack(spacing: Self.spacing) {
      Color.clear.frame(height: Self.headerHeight)
      ForEach(adjustments.filter { $0.adjustment.section == .light }, id: \.adjustment) { _ in
        Color.clear.frame(height: AdjustmentSlider.height)
      }
    }
  }

  private var ofSection: [AdjustmentState] {
    adjustments.filter { $0.adjustment.section == section }
  }

  /// Empty in the other sections, and in black and white mode.
  private var mixer: [AdjustmentState] { ofSection.filter { $0.adjustment.mixerColor != nil } }

  private var showsMixer: Bool { opensMixer && !mixer.isEmpty }

  private var shown: [AdjustmentState] {
    ofSection.filter { $0.adjustment.mixerColor == (showsMixer ? mixerColor : nil) }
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
    Button {
      Task { await photo.autoTone() }
    } label: {
      Label("Auto", systemImage: "wand.and.sparkles")
        .font(.subheadline)
        // In the label, so that all of it can be tapped.
        .frame(minWidth: 44, minHeight: Self.headerHeight)
        .contentShape(.rect)
    }
    .accessibilityHint("Sets Exposure, Highlights, Shadows and Blacks")
  }

  private var mixerBackButton: some View {
    Button {
      opensMixer = false
    } label: {
      Label("Color Mixer", systemImage: "chevron.left")
        .font(.subheadline)
        .frame(minWidth: 44, minHeight: Self.headerHeight)
        .contentShape(.rect)
    }
    .accessibilityLabel("Close Color Mixer")
  }

  private var resetMenu: some View {
    Menu {
      if showsMixer {
        resetButton(mixerColor.name, shown)
        resetButton("Color Mixer", mixer)
      } else {
        resetButton(section.name, ofSection)
      }
      Button("Reset All", role: .destructive, action: photo.resetAll)
    } label: {
      Label("Reset", systemImage: "arrow.counterclockwise")
        .labelStyle(.iconOnly)
        .frame(minWidth: 44, minHeight: Self.headerHeight)
        .contentShape(.rect)
    }
    .disabled(!adjustments.contains(where: \.changed))
  }

  private func resetButton(_ name: String, _ states: [AdjustmentState]) -> some View {
    Button("Reset \(name)") { photo.reset(states.map(\.adjustment)) }
      .disabled(!states.contains(where: \.changed))
  }
}
