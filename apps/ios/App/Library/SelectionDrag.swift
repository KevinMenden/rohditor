import SwiftUI
import UIKit

/// A finger that drags sideways over the photos to select them. One that goes up or down scrolls, which
/// the gestures of SwiftUI cannot tell apart in a scroll view.
struct SelectionDrag: UIGestureRecognizerRepresentable {
  let isEnabled: Bool

  /// Called with each place that the finger passes.
  let onMove: (CGPoint) -> Void
  let onEnd: () -> Void

  final class Coordinator: NSObject, UIGestureRecognizerDelegate {
    func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
      guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
      let way = pan.translation(in: pan.view)
      return abs(way.x) > abs(way.y)
    }
  }

  func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
    Coordinator()
  }

  func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
    let pan = UIPanGestureRecognizer()
    pan.maximumNumberOfTouches = 1
    pan.delegate = context.coordinator
    return pan
  }

  func updateUIGestureRecognizer(_ pan: UIPanGestureRecognizer, context: Context) {
    pan.isEnabled = isEnabled
  }

  func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
    switch pan.state {
    case .began, .changed: onMove(context.converter.localLocation)
    case .ended, .cancelled, .failed: onEnd()
    default: break
    }
  }
}
