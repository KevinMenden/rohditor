import RohditorPhone
import SwiftUI

/// The colors that the values of a slider lead to, the same as in the desktop app.
struct SliderRamp {
  let start: Color
  let neutral: Color
  let end: Color

  func stops(neutral place: Double) -> [Gradient.Stop] {
    [
      Gradient.Stop(color: start, location: 0),
      Gradient.Stop(color: neutral, location: place),
      Gradient.Stop(color: end, location: 1),
    ]
  }
}

extension Adjustment {
  var ramp: SliderRamp? {
    switch self {
    case .temperature:
      SliderRamp(
        start: Color(red: 72 / 255, green: 143 / 255, blue: 222 / 255),
        neutral: Color(red: 220 / 255, green: 224 / 255, blue: 214 / 255),
        end: Color(red: 239 / 255, green: 177 / 255, blue: 63 / 255)
      )
    case .tint:
      SliderRamp(
        start: Color(red: 72 / 255, green: 180 / 255, blue: 96 / 255),
        neutral: Color(red: 220 / 255, green: 220 / 255, blue: 220 / 255),
        end: Color(red: 205 / 255, green: 75 / 255, blue: 164 / 255)
      )
    case .mixer(let color, let setting): color.ramp(of: setting)
    default: nil
    }
  }
}

extension MixerColor {
  /// How the app shows this color.
  var look: Color { look() }

  fileprivate func ramp(of setting: MixerSetting) -> SliderRamp {
    switch setting {
    case .hue:
      // As far as the slider shifts the color.
      SliderRamp(start: look(turnedBy: -45), neutral: look, end: look(turnedBy: 45))
    case .saturation:
      SliderRamp(
        start: look(saturation: 0),
        neutral: look(saturation: 0.4),
        end: look(saturation: 0.85)
      )
    case .luminance:
      SliderRamp(start: look(lightness: 0.18), neutral: look, end: look(lightness: 0.82))
    }
  }

  /// In degrees.
  private var hue: Double {
    switch self {
    case .red: 0
    case .orange: 30
    case .yellow: 60
    case .green: 120
    case .aqua: 180
    case .blue: 240
    case .purple: 270
    case .magenta: 300
    }
  }

  /// From HSL, while SwiftUI takes HSB.
  private func look(
    turnedBy degrees: Double = 0,
    saturation: Double = 0.65,
    lightness: Double = 0.52
  ) -> Color {
    let brightness = lightness + saturation * min(lightness, 1 - lightness)
    return Color(
      hue: (hue + degrees + 360).truncatingRemainder(dividingBy: 360) / 360,
      saturation: 2 * (1 - lightness / brightness),
      brightness: brightness
    )
  }
}
