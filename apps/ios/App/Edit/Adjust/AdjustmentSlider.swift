import RohditorKit
import RohditorPhone
import SwiftUI

/// A row that is the slider of one adjustment, as in the desktop app: its name, its value, and behind them a
/// fill from the value that a reset gives to where it is now.
///
/// Dragging anywhere on it changes the value from where it is. The slider catches at the value that a reset
/// gives, and a double tap goes back there.
struct AdjustmentSlider: View {
  static let height = 36.0
  static let font = Font.subheadline

  /// How far the finger goes before the value leaves the one that a reset gives.
  private static let hold = 6.0
  private static let shape = RoundedRectangle(cornerRadius: 8)

  let state: AdjustmentState

  /// Called with every value that the slider passes. `onDragEnd` follows.
  let onDrag: (Double) -> Void
  let onDragEnd: () -> Void
  let onReset: () -> Void

  @State private var width = 0.0
  @State private var drag: Drag?

  /// How often the slider came to the value that a reset gives.
  @State private var catches = 0

  /// A finger on the slider.
  private struct Drag {
    var value: DialDrag
    var x = 0.0
  }

  var body: some View {
    HStack {
      Text(state.adjustment.name)
        .foregroundStyle(state.changed ? Look.text : Look.secondaryText)
      Spacer(minLength: 8)
      Text(state.text)
        .monospacedDigit()
        .foregroundStyle(state.changed ? Look.text : Look.secondaryText)
    }
    .font(Self.font)
    .lineLimit(1)
    .minimumScaleFactor(0.7)
    .padding(.horizontal, 12)
    .frame(maxWidth: .infinity, minHeight: Self.height)
    .background { track }
    .clipShape(Self.shape)
    .contentShape(.rect)
    .onGeometryChange(for: Double.self) {
      $0.size.width
    } action: {
      width = $0
    }
    .gesture(SliderPan(onMove: move, onEnd: end))
    .onTapGesture(count: 2, perform: reset)
    // Such as when the phone is turned meanwhile.
    .onDisappear(perform: end)
    .sensoryFeedback(.impact(weight: .medium), trigger: catches)
    .accessibilityElement()
    .accessibilityLabel(state.adjustment.name)
    .accessibilityValue(state.text)
    .accessibilityAdjustableAction { direction in
      switch direction {
      case .increment: step(1)
      case .decrement: step(-1)
      @unknown default: break
      }
    }
    .accessibilityAction(named: "Reset", reset)
    .accessibilityIdentifier("slider-\(state.adjustment.name)")
  }

  private var track: some View {
    GeometryReader { room in
      let width = room.size.width
      let (value, origin) = (state.place * width, state.place(of: state.initial) * width)
      ZStack(alignment: .topLeading) {
        drag == nil ? Look.raised : Look.touched
        Look.accent.opacity(0.25)
          .frame(width: abs(value - origin))
          .offset(x: min(value, origin))
        if let ramp = state.adjustment.ramp {
          LinearGradient(
            stops: ramp.stops(neutral: state.place(of: state.neutral)),
            startPoint: .leading,
            endPoint: .trailing
          )
          .frame(height: 2)
          .frame(maxHeight: .infinity, alignment: .bottom)
        }
        // Also shows the place of a value that was not changed.
        (state.changed || drag != nil ? Look.accent : Look.secondaryText.opacity(0.5))
          .frame(width: 2)
          .offset(x: min(value, width - 2))
      }
    }
  }

  private func move(to x: Double) {
    guard width > 0 else { return }
    let ticksPerPoint = (state.tickRange.upperBound - state.tickRange.lowerBound) / width
    var drag = drag ?? Drag(value: DialDrag(from: state, hold: Self.hold * ticksPerPoint))
    let before = drag.value.ticks
    if drag.value.move(by: (x - drag.x) * ticksPerPoint) == .reset { catches += 1 }
    drag.x = x
    self.drag = drag
    if drag.value.ticks != before { onDrag(state.value(at: drag.value.ticks)) }
  }

  private func end() {
    guard drag != nil else { return }
    drag = nil
    onDragEnd()
  }

  private func reset() {
    guard state.changed else { return }
    catches += 1
    onReset()
  }

  /// Move by as much as a line of a dial, for VoiceOver.
  private func step(_ lines: Double) {
    onDrag(state.value(at: state.ticks + lines))
    onDragEnd()
  }
}
