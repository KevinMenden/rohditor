import RohditorPhone
import Testing

@testable import RohditorKit

struct AdjustmentStyleTests {
  @Test func noTwoHaveTheSameName() {
    let all = Adjustment.allCases
    #expect(Set(all.map(\.name)).count == all.count)
  }
}

struct AdjustmentSectionTests {
  /// The edit page makes room for as many sliders as Light has.
  @Test func lightHasTheMostSliders() {
    let counts = AdjustmentSection.allCases.map { section in
      Adjustment.allCases.count { $0.section == section }
    }
    #expect(counts == [6, 4, 4])
  }
}

struct AdjustmentScaleTests {
  private let temperature = AdjustmentState.test(
    .temperature,
    value: 5000,
    2000...50000,
    neutral: 5000,
    initial: 5000
  )

  @Test(
    arguments: [
      (.exposure, 1.5, "+1.50 EV"),
      (.exposure, -0.001, "0.00 EV"),
      (.temperature, 5512.4, "5512 K"),
      (.contrast, 1.2, "+20"),
      (.contrast, 0.996, "0"),
      (.contrast, 0.5, "-50"),
      (.vignette, -0.375, "-38"),
      (.clarity, 0.2, "+20"),
    ] as [(Adjustment, Double, String)]
  )
  func valuesReadAsInTheDesktopApp(
    adjustment: Adjustment,
    value: Double,
    text: String
  ) {
    let neutral = adjustment == .contrast ? 1.0 : 0
    let state = AdjustmentState.test(adjustment, value: value, 0...9, neutral: neutral)
    #expect(state.text == text)
  }

  @Test func aLineIsATenthOfAStop() {
    let state = AdjustmentState.test(value: 1, initial: 0.5)
    #expect(abs(state.ticks - 5) < 1e-9)
    #expect(abs(state.value(at: 10) - 1.5) < 1e-9)
    #expect(state.value(at: 0) == 0.5)
    #expect(state.value(at: 1000) == 5)
    #expect(state.value(at: -1000) == -5)
  }

  @Test func temperatureFeelsEvenInMireds() {
    // 5000 K are 200 mireds, and a line is 5 of them.
    #expect(abs(temperature.value(at: 10) - 1e6 / 150) < 1e-6)
    #expect(abs(temperature.value(at: -10) - 1e6 / 250) < 1e-6)
    #expect(abs(temperature.value(at: 1000) - 50000) < 1e-6)
    #expect(temperature.tickRange.lowerBound < -59 && temperature.tickRange.upperBound > 35)
  }

  @Test func theSliderGoesFromTheLeastToTheMost() {
    #expect(AdjustmentState.test(value: -5).place == 0)
    #expect(abs(AdjustmentState.test(value: 2.5).place - 0.75) < 1e-9)
    #expect(AdjustmentState.test(value: 5, initial: 1).place == 1)
    // 200 mireds between 500 and 20.
    #expect(abs(temperature.place - 300.0 / 480) < 1e-9)
  }
}

struct DialDragTests {
  @Test func eachLineIsFeltOnce() {
    var drag = DialDrag(from: AdjustmentState.test(value: 1.05))
    #expect(drag.move(by: 0.2) == nil)
    #expect(drag.move(by: 0.5) == .line)
    #expect(drag.move(by: 0.1) == nil)
    #expect(drag.move(by: -0.5) == .line)
  }

  @Test func theDialCatchesAtTheResetValue() {
    var drag = DialDrag(from: AdjustmentState.test(value: 0.1))
    #expect(drag.move(by: -1.2) == .reset)
    #expect(drag.ticks == 0)
    // It takes a little more to leave it.
    #expect(drag.move(by: -1) == nil)
    #expect(drag.ticks == 0)
    #expect(drag.move(by: -1.1) == .line)
    #expect(abs(drag.ticks + 0.7) < 1e-9)
    // A quick finger passes it.
    #expect(drag.move(by: 5) == .reset)
    #expect(drag.ticks > 0)
  }

  @Test func aSliderCanHoldForLonger() {
    var drag = DialDrag(from: AdjustmentState.test(value: 0), hold: 3)
    #expect(drag.move(by: 2.9) == nil)
    #expect(drag.move(by: 2.1) != nil)
    #expect(abs(drag.ticks - 2) < 1e-9)
  }

  @Test func theDialEndsWhereTheRangeDoes() {
    var drag = DialDrag(from: AdjustmentState.test(value: 4.9))
    _ = drag.move(by: 500)
    #expect(abs(drag.ticks - 50) < 1e-9)
    // The way back begins there.
    _ = drag.move(by: -1)
    #expect(abs(drag.ticks - 49) < 1e-9)
    #expect(drag.move(by: 0.01) == nil)
  }
}

struct StraightenAngleTests {
  @Test func aLineIsADegreeAndTheValueIsWhatIsShown() {
    let angle = StraightenAngle(degrees: -2.5)
    #expect(angle.text == "-2.5°")
    #expect(angle.ticks == -2.5)
    #expect(angle.value(at: 1.234) == 1.2)
    #expect(angle.value(at: 99) == 45 && angle.value(at: -99) == -45)
    #expect(StraightenAngle(degrees: 3).text == "+3.0°")
    #expect(StraightenAngle(degrees: 0).text == "0.0°")
  }

  @Test func theDialCatchesWhereThePhotoIsNotTurned() {
    var drag = DialDrag(from: StraightenAngle(degrees: 0.5))
    #expect(drag.move(by: -1) == .reset)
    #expect(drag.ticks == 0)
  }
}
