import Foundation
import RohditorPhone

#if canImport(CoreGraphics)
  import CoreGraphics
#endif

extension CropState {
  /// The size of the uncropped photo on the computer.
  public var canvas: CGSize { CGSize(width: Double(canvasWidth), height: Double(canvasHeight)) }

  /// Whether all of the photo, without its crop, looks the same with both.
  func looksTheSameUncropped(as other: CropState) -> Bool {
    orientation == other.orientation && straightenDegrees == other.straightenDegrees
  }

  /// The size that the photo has on the computer with this crop, in whole pixels.
  public var sizeText: String {
    func length(_ from: Double, _ to: Double, of pixels: Double) -> Int {
      Int((to * pixels).rounded() - (from * pixels).rounded())
    }
    let width = length(rect.left, rect.right, of: canvas.width)
    let height = length(rect.top, rect.bottom, of: canvas.height)
    return "\(width) × \(height)"
  }
}

extension CropRect {
  /// The part of the photo that `frame` is around, where all of it has `size`.
  init(_ frame: CGRect, in size: CGSize) {
    self.init(
      left: frame.minX / size.width,
      top: frame.minY / size.height,
      right: frame.maxX / size.width,
      bottom: frame.maxY / size.height
    )
  }

  /// The frame around this part of the photo, where all of it has `size`.
  public func frame(in size: CGSize) -> CGRect {
    CGRect(
      x: left * size.width,
      y: top * size.height,
      width: (right - left) * size.width,
      height: (bottom - top) * size.height
    )
  }
}

extension CGRect {
  /// This times `scale`, while the point at `anchor`, from 0 to 1 in both directions, stays where it is.
  func scaled(by scale: Double, around anchor: CGPoint) -> CGRect {
    CGRect(
      x: minX + width * (1 - scale) * anchor.x,
      y: minY + height * (1 - scale) * anchor.y,
      width: width * scale,
      height: height * scale
    )
  }

  /// The smallest frame around this one that is `ratio` times as wide as high, with the same middle.
  func enlarged(toRatio ratio: Double) -> CGRect {
    let width = max(width, height * ratio)
    let height = width / ratio
    return CGRect(x: midX - width / 2, y: midY - height / 2, width: width, height: height)
  }

  /// This moved inside a photo of `size`, and with the same aspect only as large as that.
  func moved(into size: CGSize) -> CGRect {
    let scale = min(size.width / width, size.height / height, 1)
    let frame = scaled(by: scale, around: CGPoint(x: 0.5, y: 0.5))
    return frame.offsetBy(
      dx: max(-frame.minX, min(size.width - frame.maxX, 0)),
      dy: max(-frame.minY, min(size.height - frame.maxY, 0))
    )
  }
}
