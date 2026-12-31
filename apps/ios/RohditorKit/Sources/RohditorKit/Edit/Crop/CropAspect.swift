import Foundation
import RohditorPhone

#if canImport(CoreGraphics)
  import CoreGraphics
#endif

/// The shape that the crop frame keeps while it is resized.
public enum CropAspect: CaseIterable, Sendable {
  case freeform
  case original
  case square
  case threeToTwo
  case fourToThree
  case sixteenToNine

  public var name: String {
    switch self {
    case .freeform: "Freeform"
    case .original: "Original"
    case .square: "Square"
    case .threeToTwo: "3:2"
    case .fourToThree: "4:3"
    case .sixteenToNine: "16:9"
    }
  }

  /// Whether there is a landscape and a portrait version.
  public var canTurn: Bool { self != .freeform && self != .square }

  /// Width by height, `nil` for any. `canvas` is the size of the uncropped photo.
  func ratio(isPortrait: Bool, canvas: CGSize) -> Double? {
    let landscape: Double? =
      switch self {
      case .freeform: nil
      case .original: max(canvas.width, canvas.height) / min(canvas.width, canvas.height)
      case .square: 1
      case .threeToTwo: 3 / 2
      case .fourToThree: 4 / 3
      case .sixteenToNine: 16 / 9
      }
    return landscape.map { isPortrait ? 1 / $0 : $0 }
  }

  /// Whether `crop` has this shape, in landscape or portrait, but for rounding.
  func matches(_ crop: CropState) -> Bool {
    let frame = crop.rect.frame(in: crop.canvas)
    guard let ratio = ratio(isPortrait: frame.isPortrait, canvas: crop.canvas) else { return true }
    return abs(frame.width / (frame.height * ratio) - 1) < 0.001
  }

  /// The shape of a crop from before. All of the photo has none, so that every edge can be dragged.
  init(of crop: CropState) {
    let shapes = Self.allCases.filter { $0 != .freeform }
    self = crop.isChanged ? shapes.first { $0.matches(crop) } ?? .freeform : .freeform
  }
}

extension CGRect {
  var isPortrait: Bool { height > width }
}
