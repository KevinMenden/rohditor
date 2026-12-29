import RohditorPhone

extension AdjustmentState: Identifiable {
  public var id: Adjustment { adjustment }

  /// The value as it is shown.
  public var text: String { text(of: value) }

  public func text(of value: Double) -> String { adjustment.format.text(value, neutral: neutral) }

  /// The value without its unit, for where there is little room.
  public var shortText: String { String(text.prefix { $0 != " " }) }

  /// How many lines of the dial the value is above the one that a reset gives.
  public var ticks: Double { ticks(of: value) }

  /// The lines that the dial has, counted from the value that a reset gives.
  public var tickRange: ClosedRange<Double> {
    ticks(of: minimum)...max(ticks(of: minimum), ticks(of: maximum))
  }

  /// How far the value is from the one that a reset gives, from -1 to 1. The end that is further away is
  /// at -1 or 1.
  public var distance: Double {
    let longest = max(-tickRange.lowerBound, tickRange.upperBound)
    return longest > 0 ? ticks / longest : 0
  }

  /// The value that is `ticks` above the one that a reset gives, or the nearest there is.
  public func value(at ticks: Double) -> Double {
    guard ticks != 0 else { return initial }
    let format = adjustment.format
    // Limited before it is a temperature, which has no meaning beyond infinitely many kelvins.
    let track = (format.track(initial) + ticks * format.tick)
      .limited(to: format.track(minimum)...format.track(maximum))
    return format.value(at: track)
  }

  private func ticks(of value: Double) -> Double {
    let format = adjustment.format
    return (format.track(value) - format.track(initial)) / format.tick
  }
}

extension Double {
  func limited(to range: ClosedRange<Double>) -> Double {
    min(max(self, range.lowerBound), range.upperBound)
  }
}
