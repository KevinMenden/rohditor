/// The parts that the adjustments are shown in, in this order.
public enum AdjustmentSection: CaseIterable, Sendable {
  case light
  case color
  case effects

  public var name: String {
    switch self {
    case .light: "Light"
    case .color: "Color"
    case .effects: "Effects"
    }
  }
}
