/// The parts that the adjustments are shown in, in this order. Not the sections of a recipe: Effects has
/// more sliders here.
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
