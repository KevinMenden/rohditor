import SwiftUI

/// The numbers of the ``SpeedMeter``.
struct SpeedLabel: View {
  @Environment(SpeedMeter.self) private var speed

  var body: some View {
    Text(
      """
      Render \(speed.render, format: .number.precision(.fractionLength(1))) ms
      On screen \(speed.untilShown, format: .number.precision(.fractionLength(1))) ms
      Dropped \(speed.droppedFrames)
      """
    )
    .font(.caption.monospacedDigit())
    .padding(8)
    .background(.black.opacity(0.6), in: .rect(cornerRadius: 8))
    .padding(.horizontal, Look.margin)
    .allowsHitTesting(false)
    .accessibilityIdentifier("speed")
  }
}
