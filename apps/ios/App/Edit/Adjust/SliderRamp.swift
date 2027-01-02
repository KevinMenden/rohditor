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
    default: nil
    }
  }
}
