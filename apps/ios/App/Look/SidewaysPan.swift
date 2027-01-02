import UIKit

/// Lets a pan begin only when the finger goes sideways. One that goes up or down scrolls, which the
/// gestures of SwiftUI cannot tell apart in a scroll view.
final class SidewaysPan: NSObject, UIGestureRecognizerDelegate {
  func makeRecognizer() -> UIPanGestureRecognizer {
    let pan = UIPanGestureRecognizer()
    pan.maximumNumberOfTouches = 1
    pan.delegate = self
    return pan
  }

  func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
    guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
    let way = pan.translation(in: pan.view)
    return abs(way.x) > abs(way.y)
  }
}
