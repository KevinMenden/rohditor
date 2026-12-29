import RohditorKit
import RohditorPhone
import SwiftUI

/// A round button for each adjustment with its value below. The ring around it shows how far the value is
/// from the one that a reset gives.
struct AdjustmentButtons: View {
  let adjustments: [AdjustmentState]
  @Binding var chosen: Adjustment

  @Environment(\.accessibilityReduceMotion) private var reducesMotion

  var body: some View {
    ScrollViewReader { row in
      ScrollView(.horizontal) {
        HStack(spacing: 6) {
          ForEach(adjustments) { state in
            AdjustmentButton(state: state, isChosen: state.adjustment == chosen) {
              chosen = state.adjustment
            }
          }
        }
        .padding(.horizontal, Look.margin)
      }
      .scrollIndicators(.hidden)
      .scrollBounceBehavior(.basedOnSize)
      // In the middle for as long as they fit.
      .defaultScrollAnchor(.center, for: .alignment)
      .sensoryFeedback(.selection, trigger: chosen)
      .onChange(of: chosen) {
        withAnimation(Animation.look(reducesMotion: reducesMotion)) { row.scrollTo(chosen) }
      }
    }
  }
}

private struct AdjustmentButton: View {
  let state: AdjustmentState
  let isChosen: Bool
  let choose: () -> Void

  private static let size = 46.0
  private static let ring = StrokeStyle(lineWidth: 2, lineCap: .round)

  var body: some View {
    Button(action: choose) {
      VStack(spacing: 6) {
        Image(systemName: state.adjustment.symbol)
          .font(.system(size: 20))
          .foregroundStyle(isChosen ? Look.photo : Look.text)
          .frame(width: Self.size - 8, height: Self.size - 8)
          .background(isChosen ? Look.text : .clear, in: .circle)
          .frame(width: Self.size, height: Self.size)
          .overlay { ring }
        Text(state.shortText)
          .font(.caption.weight(.medium))
          .monospacedDigit()
          .foregroundStyle(isChosen ? Look.text : Look.secondaryText)
          .fixedSize()
          // Beyond that it would run into the next one. The value is below in full size, too.
          .dynamicTypeSize(...DynamicTypeSize.xLarge)
          .frame(width: Self.size)
      }
      .contentShape(.rect)
    }
    .buttonStyle(.plain)
    .accessibilityElement()
    .accessibilityLabel(state.adjustment.name)
    .accessibilityValue(state.text)
    .accessibilityAddTraits(isChosen ? [.isButton, .isSelected] : .isButton)
    .accessibilityAction(.default, choose)
  }

  /// From the top, clockwise for more and the other way for less.
  private var ring: some View {
    ZStack {
      Circle().inset(by: 1).stroke(Look.raised, style: Self.ring)
      if state.changed {
        Circle()
          .inset(by: 1)
          .trim(from: 0, to: abs(state.distance))
          .stroke(Look.accent, style: Self.ring)
          .rotationEffect(.degrees(-90))
          .scaleEffect(x: state.distance < 0 ? -1 : 1)
      }
    }
  }
}
