import RohditorPhone

/// A finger that turns the dial of one adjustment. The dial catches at the value that a reset gives: the
/// finger has to go a little further to leave it.
public struct DialDrag {
  /// What the finger feels.
  public enum Feel: Equatable, Sendable {
    /// A line passed the mark.
    case line
    /// The dial came to the value that a reset gives, or passed it.
    case reset
  }

  /// How far the finger goes, in lines, before the value leaves the one that a reset gives.
  private static let hold = 0.8

  /// Where the value is, in lines from the one that a reset gives.
  public private(set) var ticks: Double

  /// Where the finger is, with the hold around that value as part of the way.
  private var finger: Double
  private let range: ClosedRange<Double>

  public init(from state: AdjustmentState) {
    ticks = state.ticks
    // Too close to tell apart from no change at all.
    finger = abs(ticks) < 1e-3 ? 0 : ticks + (ticks < 0 ? -Self.hold : Self.hold)
    range = state.tickRange
  }

  /// Move the finger by so many lines. Returns what it feels, `nil` for nothing.
  public mutating func move(by lines: Double) -> Feel? {
    finger = (finger + lines)
      .limited(to: (range.lowerBound - Self.hold)...(range.upperBound + Self.hold))
    let before = ticks
    ticks = abs(finger) <= Self.hold ? 0 : finger - (finger < 0 ? -Self.hold : Self.hold)
    if ticks == before { return nil }
    if ticks == 0 || before * ticks < 0 { return .reset }
    return before.rounded(.down) == ticks.rounded(.down) ? nil : .line
  }
}
