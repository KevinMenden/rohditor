import RohditorPhone

/// What a dial shows and changes.
public protocol DialValue {
  var name: String { get }

  /// The value as it is shown.
  var text: String { get }

  /// How many lines of the dial the value is above the one that a reset gives.
  var ticks: Double { get }

  /// The lines that the dial has, counted from the value that a reset gives.
  var tickRange: ClosedRange<Double> { get }

  /// Whether a reset gives another value.
  var changed: Bool { get }

  /// The value that is `ticks` above the one that a reset gives, or the nearest there is.
  func value(at ticks: Double) -> Double
}

extension AdjustmentState: DialValue {
  public var name: String { adjustment.name }
}
