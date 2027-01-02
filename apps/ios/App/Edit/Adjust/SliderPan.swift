import SwiftUI
import UIKit

/// A finger that drags a slider sideways.
struct SliderPan: UIGestureRecognizerRepresentable {
  /// Called with how far the finger is from where the drag began. `onEnd` follows, also when iOS takes the
  /// finger away, as when a call comes in.
  let onMove: (Double) -> Void
  let onEnd: () -> Void

  func makeCoordinator(converter: CoordinateSpaceConverter) -> SidewaysPan {
    SidewaysPan()
  }

  func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
    context.coordinator.makeRecognizer()
  }

  func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
    switch pan.state {
    // The finger has moved a little by now, which must not make the value jump.
    case .began: pan.setTranslation(.zero, in: pan.view)
    case .changed: onMove(pan.translation(in: pan.view).x)
    case .ended, .cancelled, .failed: onEnd()
    default: break
    }
  }
}
