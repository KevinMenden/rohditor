import RohditorPhone

/// How far a photo is turned to straighten it, clockwise. A line of its dial is a degree.
public struct StraightenAngle: DialValue {
  /// Rust goes no further either.
  private static let limit = 45.0

  public let degrees: Double

  public init(degrees: Double) {
    self.degrees = degrees
  }

  public var name: String { "Straighten" }
  public var text: String { signed(degrees, digits: 1) + "°" }
  public var ticks: Double { degrees }
  public var tickRange: ClosedRange<Double> { -Self.limit...Self.limit }
  public var changed: Bool { degrees != 0 }

  /// In tenths of a degree, so that the value is what the text says.
  public func value(at ticks: Double) -> Double {
    (ticks.limited(to: tickRange) * 10).rounded() / 10
  }
}

extension CropState {
  public var straightenAngle: StraightenAngle { StraightenAngle(degrees: straightenDegrees) }
}
