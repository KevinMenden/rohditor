import SwiftUI
import UIKit

/// A finger that drags sideways over the photos to select them. One that goes up or down scrolls.
struct SelectionDrag: UIGestureRecognizerRepresentable {
  let isEnabled: Bool

  /// Called with each place that the finger passes, first with where it went down.
  let onMove: (CGPoint) -> Void
  let onEnd: () -> Void

  func makeCoordinator(converter: CoordinateSpaceConverter) -> SidewaysPan {
    SidewaysPan()
  }

  func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
    context.coordinator.makeRecognizer()
  }

  func updateUIGestureRecognizer(_ pan: UIPanGestureRecognizer, context: Context) {
    pan.isEnabled = isEnabled
  }

  func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
    let place = context.converter.localLocation
    switch pan.state {
    case .began:
      // The finger has moved a little by now, maybe to the next photo.
      let way = pan.translation(in: pan.view)
      onMove(CGPoint(x: place.x - way.x, y: place.y - way.y))
      onMove(place)
    case .changed: onMove(place)
    case .ended, .cancelled, .failed: onEnd()
    default: break
    }
  }
}
