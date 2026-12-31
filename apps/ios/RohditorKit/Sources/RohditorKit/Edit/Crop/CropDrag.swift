import Foundation

#if canImport(CoreGraphics)
  import CoreGraphics
#endif

/// The part of the crop frame that a finger holds: an edge, a corner, or the inside to move all of it.
struct CropGrip: Equatable {
  enum Side {
    /// Left or top.
    case low
    /// Right or bottom.
    case high

    var sign: Double { self == .low ? -1 : 1 }

    /// The opposite side, from 0 to 1.
    var opposite: Double { self == .low ? 1 : 0 }
  }

  /// How far from an edge a finger still holds it, on both sides of it.
  static let reach = 28.0

  let horizontal: Side?
  let vertical: Side?

  init(horizontal: Side?, vertical: Side?) {
    self.horizontal = horizontal
    self.vertical = vertical
  }

  /// What a finger at `point` holds of `frame`, `nil` for nothing.
  init?(at point: CGPoint, of frame: CGRect) {
    guard frame.insetBy(dx: -Self.reach, dy: -Self.reach).contains(point) else { return nil }
    self.init(
      horizontal: Self.side(at: point.x, from: frame.minX, to: frame.maxX),
      vertical: Self.side(at: point.y, from: frame.minY, to: frame.maxY)
    )
  }

  private static func side(at place: Double, from low: Double, to high: Double) -> Side? {
    // The middle third of a small frame is still there to move it.
    let reach = min(reach, (high - low) / 3)
    return place < low + reach ? .low : place > high - reach ? .high : nil
  }

  var isInside: Bool { horizontal == nil && vertical == nil }
}

/// A finger that drags the crop frame. Where the photo ends is not known here: Rust stops the frame there.
struct CropDrag {
  /// The shortest edge that a drag leaves, so that a finger can still hold the frame.
  static let shortestEdge = 48.0

  let grip: CropGrip
  let start: CGRect
  let keepsAspect: Bool

  /// Whether the edges can only stop together, because the frame would change its aspect otherwise.
  var movesTogether: Bool { keepsAspect && !grip.isInside }

  func frame(movedBy way: CGSize) -> CGRect {
    if grip.isInside { return start.offsetBy(dx: way.width, dy: way.height) }
    return keepsAspect ? scaled(by: way) : resized(by: way)
  }

  private func resized(by way: CGSize) -> CGRect {
    let (left, right) = Self.edges(start.minX, start.maxX, grip.horizontal, movedBy: way.width)
    let (top, bottom) = Self.edges(start.minY, start.maxY, grip.vertical, movedBy: way.height)
    return CGRect(x: left, y: top, width: right - left, height: bottom - top)
  }

  private static func edges(
    _ low: Double,
    _ high: Double,
    _ side: CropGrip.Side?,
    movedBy way: Double
  ) -> (Double, Double) {
    // One from the computer may be shorter already.
    let shortest = min(shortestEdge, high - low)
    return switch side {
    case .low: (min(low + way, high - shortest), high)
    case .high: (low, max(high + way, low + shortest))
    case nil: (low, high)
    }
  }

  /// The opposite corner stays, or the middle of the opposite edge.
  private func scaled(by way: CGSize) -> CGRect {
    // From the opposite corner to the one that is held. Only the way along this counts.
    let x = (grip.horizontal?.sign ?? 0) * start.width
    let y = (grip.vertical?.sign ?? 0) * start.height
    let scale = 1 + (way.width * x + way.height * y) / (x * x + y * y)
    let smallest = min(Self.shortestEdge / min(start.width, start.height), 1)
    let anchor = CGPoint(
      x: grip.horizontal?.opposite ?? 0.5,
      y: grip.vertical?.opposite ?? 0.5
    )
    return start.scaled(by: max(scale, smallest), around: anchor)
  }
}
