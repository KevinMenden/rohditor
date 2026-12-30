import Foundation
import RohditorPhone

/// How each adjustment is called, drawn and written. Everything else about them comes from Rust. A new one
/// does not compile until it is in each `switch` here.
extension Adjustment {
  public var name: String {
    switch self {
    case .exposure: "Exposure"
    case .contrast: "Contrast"
    case .highlights: "Highlights"
    case .shadows: "Shadows"
    case .whites: "Whites"
    case .blacks: "Blacks"
    case .temperature: "Temperature"
    case .tint: "Tint"
    case .saturation: "Saturation"
    case .vibrance: "Vibrance"
    case .texture: "Texture"
    case .clarity: "Clarity"
    case .dehaze: "Dehaze"
    case .vignette: "Vignette"
    }
  }

  /// The name of its SF Symbol.
  public var symbol: String {
    switch self {
    case .exposure: "plusminus.circle"
    case .contrast: "circle.lefthalf.filled"
    case .highlights: "circle.tophalf.filled"
    case .shadows: "circle.bottomhalf.filled"
    case .whites: "sun.max"
    case .blacks: "moon"
    case .temperature: "thermometer.medium"
    case .tint: "drop"
    case .saturation: "paintpalette"
    case .vibrance: "camera.filters"
    case .texture: "checkerboard.rectangle"
    case .clarity: "triangle.lefthalf.filled"
    case .dehaze: "sun.haze"
    case .vignette: "smallcircle.filled.circle"
    }
  }

  var format: AdjustmentFormat {
    switch self {
    case .exposure: .stops
    case .temperature: .kelvins
    case .contrast, .highlights, .shadows, .whites, .blacks, .tint, .saturation, .vibrance,
      .texture, .clarity, .dehaze, .vignette:
      .percent
    }
  }
}

/// How the value of an adjustment is written, the same as in the desktop app, and laid out on the dial.
enum AdjustmentFormat {
  case stops
  case kelvins

  /// The distance from no effect.
  case percent

  /// Between two lines of the dial, in the units of ``track(_:)``.
  var tick: Double {
    switch self {
    case .stops: 0.1
    // 5 mireds.
    case .kelvins: 5e-6
    case .percent: 0.02
    }
  }

  /// The place of `value` on a scale where the same distance looks like the same change.
  func track(_ value: Double) -> Double {
    switch self {
    case .kelvins: -1 / value
    case .stops, .percent: value
    }
  }

  /// The value at a place on that scale.
  func value(at track: Double) -> Double {
    switch self {
    case .kelvins: -1 / track
    case .stops, .percent: track
    }
  }

  func text(_ value: Double, neutral: Double) -> String {
    switch self {
    case .stops: signed(value, digits: 2) + " EV"
    case .kelvins: "\(Int(value.rounded())) K"
    case .percent: signed((value - neutral) * 100, digits: 0)
    }
  }
}

/// With a plus or minus, but neither "-0" nor "+0".
private func signed(_ value: Double, digits: Int) -> String {
  let text = String(format: "%.\(digits)f", value)
  if Double(text) == 0 { return String(format: "%.\(digits)f", 0.0) }
  return value > 0 ? "+" + text : text
}
