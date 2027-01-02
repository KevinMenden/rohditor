import RohditorKit
import RohditorPhone
import SwiftUI

/// The row among the color sliders that opens the color mixer.
struct ColorMixerRow: View {
  let isChanged: Bool
  let open: () -> Void

  var body: some View {
    Button(action: open) {
      HStack(spacing: 6) {
        Text("Color Mixer")
          .foregroundStyle(isChanged ? Look.text : Look.secondaryText)
        Spacer(minLength: 8)
        ForEach(MixerColor.allCases, id: \.self) { color in
          Circle().fill(color.look).frame(width: 10, height: 10)
        }
        Image(systemName: "chevron.right")
          .foregroundStyle(Look.secondaryText)
          .padding(.leading, 4)
      }
      .font(AdjustmentSlider.font)
      .lineLimit(1)
      .padding(.horizontal, 12)
      .frame(maxWidth: .infinity, minHeight: 44)
      .background(Look.raised, in: .rect(cornerRadius: 8))
      .contentShape(.rect)
    }
    .buttonStyle(.plain)
    .accessibilityLabel("Color Mixer")
    .accessibilityValue(isChanged ? "Changed" : "")
  }
}

/// Chooses the color that the sliders of the color mixer change. A dot is below each that was changed.
struct MixerColorPicker: View {
  let changed: Set<MixerColor>
  @Binding var color: MixerColor

  var body: some View {
    HStack(spacing: 0) {
      ForEach(MixerColor.allCases, id: \.self, content: swatch)
    }
  }

  private func swatch(_ color: MixerColor) -> some View {
    let isChosen = color == self.color
    let isChanged = changed.contains(color)
    return Button {
      self.color = color
    } label: {
      Circle()
        .fill(color.look)
        .frame(width: 22, height: 22)
        .padding(4)
        .overlay { Circle().strokeBorder(isChosen ? Look.text : .clear, lineWidth: 2) }
        .frame(maxWidth: .infinity, minHeight: 44)
        .overlay(alignment: .bottom) {
          Circle().fill(isChanged ? Look.accent : .clear).frame(width: 4, height: 4)
        }
        .contentShape(.rect)
    }
    .buttonStyle(.plain)
    .accessibilityLabel(color.name)
    .accessibilityValue(isChanged ? "Changed" : "")
    .accessibilityAddTraits(isChosen ? .isSelected : [])
  }
}
