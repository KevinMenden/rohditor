import RohditorKit
import RohditorPhone
import SwiftUI

/// A ruler that moves under a fixed mark in the middle, to change one adjustment.
///
/// Dragging anywhere on it changes the value from where it is. Every line that passes the mark is felt,
/// and the ruler catches at the value that a reset gives. A double tap goes back there.
struct Dial: View {
  let state: AdjustmentState

  /// Called with every value that the dial passes. `onDragEnd` follows.
  let onDrag: (Double) -> Void
  let onDragEnd: () -> Void
  let onReset: () -> Void

  /// Also ends when iOS takes the finger away, as when a call comes in.
  @GestureState private var isTouched = false
  @State private var turn: Turn?
  @State private var felt = Felt(count: 0, last: .line)

  /// A finger on the dial.
  private struct Turn {
    var drag: DialDrag
    var x = 0.0
  }

  /// What was felt last. The count tells two of a kind apart.
  private struct Felt: Equatable {
    var count: Int
    var last: DialDrag.Feel
  }

  var body: some View {
    DialRuler(ticks: state.ticks, range: state.tickRange)
      .frame(height: 64)
      .contentShape(.rect)
      .gesture(
        DragGesture(minimumDistance: 2)
          .updating($isTouched) { _, isTouched, _ in isTouched = true }
          .onChanged { move(to: $0.translation.width) }
      )
      .onTapGesture(count: 2, perform: reset)
      .onChange(of: isTouched) {
        guard !isTouched else { return }
        turn = nil
        onDragEnd()
      }
      .sensoryFeedback(trigger: felt) { _, new in
        new.last == .reset ? .impact(weight: .medium) : .selection
      }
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
      .accessibilityIdentifier("dial")
  }

  private func move(to x: Double) {
    var turn = turn ?? Turn(drag: DialDrag(from: state))
    let before = turn.drag.ticks
    // The ruler goes with the finger, so to the left there is more.
    let feel = turn.drag.move(by: (turn.x - x) / DialRuler.spacing)
    turn.x = x
    self.turn = turn
    if let feel { self.feel(feel) }
    if turn.drag.ticks != before { onDrag(state.value(at: turn.drag.ticks)) }
  }

  private func reset() {
    guard state.changed else { return }
    feel(.reset)
    onReset()
  }

  private func feel(_ feel: DialDrag.Feel) {
    felt = Felt(count: felt.count + 1, last: feel)
  }

  /// Move by one line, for VoiceOver.
  private func step(_ lines: Double) {
    onDrag(state.value(at: state.ticks + lines))
    onDragEnd()
  }
}
