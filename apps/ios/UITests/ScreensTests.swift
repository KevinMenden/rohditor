import XCTest

/// Goes through the screens of the app with a few sample photos, and keeps a screenshot of each.
final class ScreensTests: XCTestCase {
  @MainActor
  func testShowsFoldersAndLicenses() throws {
    let app = try launch()
    let folder = app.buttons.element(labelStartingWith: "Garden")
    XCTAssertTrue(app.buttons.element(labelStartingWith: "D750 896").exists)
    keepScreenshot("library")
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])

    folder.tap()
    XCTAssertTrue(
      app.buttons.element(labelStartingWith: "ILCE-7RM4").waitForExistence(timeout: 10)
    )
    keepScreenshot("folder")
    app.navigationBars.buttons.firstMatch.tap()

    app.buttons["OneDrive"].tap()
    XCTAssertTrue(app.buttons["Sign In"].waitForExistence(timeout: 10))
    keepScreenshot("onedrive")

    app.buttons["Licenses"].tap()
    XCTAssertTrue(app.buttons["Rohditor"].waitForExistence(timeout: 10))
    keepScreenshot("licenses")
  }

  @MainActor
  func testViewsPhotos() throws {
    let app = try launch()
    app.buttons.element(labelStartingWith: "D750 896").tap()
    XCTAssertTrue(app.navigationBars["D750 896.NEF"].waitForExistence(timeout: 30))
    let photo = app.images["photo"]
    XCTAssertTrue(photo.waitForExistence(timeout: 30))
    keepScreenshot("photo")

    photo.swipeLeft()
    XCTAssertTrue(app.navigationBars["SLT-A55V 964.ARW"].waitForExistence(timeout: 10))
    keepScreenshot("next-photo")

    photo.tap()
    XCTAssertTrue(app.buttons["Edit"].waitForNonExistence(timeout: 10))
    let whole = photo.frame
    photo.doubleTap()
    keepScreenshot("zoomed")
    XCTAssertGreaterThan(photo.frame.width, whole.width * 2)
    photo.doubleTap()
    keepScreenshot("whole-again")
    XCTAssertEqual(photo.frame, whole)
    photo.tap()
    XCTAssertTrue(app.buttons["Edit"].waitForExistence(timeout: 10))
    // The strip follows the photo and leads it, too.
    let strip = app.control("filmstrip")
    XCTAssertEqual(strip.value as? String, "2 of 2")
    strip.swipeRight()
    XCTAssertTrue(app.navigationBars["D750 896.NEF"].waitForExistence(timeout: 10))

    photo.swipeDown(velocity: .fast)
    XCTAssertTrue(app.navigationBars["Library"].waitForExistence(timeout: 10))
    XCTAssertTrue(app.buttons["Edit"].waitForNonExistence(timeout: 10))
  }

  @MainActor
  func testEditsAPhoto() throws {
    let app = try launch()
    app.buttons.element(labelStartingWith: "D750 896").tap()
    let edit = app.buttons["Edit"]
    XCTAssertTrue(edit.waitForExistence(timeout: 30))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()

    let exposure = app.slider("Exposure")
    XCTAssertTrue(exposure.waitForExistence(timeout: 10))
    let undo = app.buttons["Undo"]
    XCTAssertTrue(undo.waitForExistence(timeout: 10))
    XCTAssertFalse(undo.isEnabled)
    let before = exposure.value as? String
    keepScreenshot("edit")
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])

    exposure.drag(by: 60)
    let after = try XCTUnwrap(exposure.value as? String)
    XCTAssertNotEqual(after, before)
    XCTAssertTrue(after.hasPrefix("+"), after)
    XCTAssertTrue(undo.isEnabled)
    app.slider("Shadows").drag(by: 50)
    app.slider("Highlights").drag(by: -50)
    keepScreenshot("edited")
    // A double tap takes one of them back.
    let shadows = app.slider("Shadows")
    shadows.doubleTap()
    XCTAssertEqual(shadows.value as? String, "0")

    let auto = app.buttons["Auto"]
    auto.tap()
    expectation(for: NSPredicate(format: "value != %@", after), evaluatedWith: exposure)
    waitForExpectations(timeout: 10)
    keepScreenshot("auto")
    undo.tap()
    XCTAssertEqual(exposure.value as? String, after)

    // The edit is still there after a swipe down, which closes the viewer but not the editing.
    let photo = app.images["photo"]
    photo.swipeDown(velocity: .fast)
    let photoFrame = photo.frame
    app.buttons["Color"].tap()
    let saturation = app.slider("Saturation")
    XCTAssertTrue(saturation.waitForExistence(timeout: 10))
    XCTAssertFalse(exposure.exists)
    XCTAssertEqual(photo.frame, photoFrame)
    app.slider("Temperature").drag(by: 40)
    keepScreenshot("color")

    app.buttons["Color Mixer"].tap()
    let blue = app.buttons["Blue"]
    XCTAssertTrue(blue.waitForExistence(timeout: 10))
    XCTAssertFalse(saturation.exists)
    XCTAssertEqual(photo.frame, photoFrame)
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])
    app.slider("Red Saturation").drag(by: -60)
    app.buttons["Green"].tap()
    let greenSaturation = app.slider("Green Saturation")
    greenSaturation.drag(by: 80)
    app.slider("Green Hue").drag(by: 60)
    XCTAssertNotEqual(blue.value as? String, "Changed")
    XCTAssertEqual(app.buttons["Green"].value as? String, "Changed")
    keepScreenshot("color-mixer")
    app.buttons["Reset"].firstMatch.tap()
    app.buttons["Reset Green"].tap()
    XCTAssertEqual(greenSaturation.value as? String, "0")
    XCTAssertEqual(app.buttons["Red"].value as? String, "Changed")
    app.buttons["Close Color Mixer"].tap()
    XCTAssertTrue(saturation.waitForExistence(timeout: 10))
    XCTAssertEqual(app.buttons["Color Mixer"].value as? String, "Changed")
    keepScreenshot("color-mixer-changed")
    let blackAndWhite = app.switches["Black and White"]
    XCTAssertTrue(blackAndWhite.waitForExistence(timeout: 10))
    // Only the switch itself reacts, which is at the end.
    blackAndWhite.coordinate(withNormalizedOffset: CGVector(dx: 0.85, dy: 0.5)).tap()
    XCTAssertEqual(blackAndWhite.value as? String, "1")
    XCTAssertTrue(saturation.waitForNonExistence(timeout: 10))
    XCTAssertFalse(app.slider("Vibrance").exists)
    XCTAssertFalse(app.buttons["Color Mixer"].exists)
    keepScreenshot("black-and-white")
    undo.tap()
    XCTAssertEqual(blackAndWhite.value as? String, "0")
    XCTAssertTrue(saturation.waitForExistence(timeout: 10))

    app.buttons["Effects"].tap()
    let vignette = app.slider("Vignette")
    XCTAssertTrue(vignette.waitForExistence(timeout: 10))
    vignette.drag(by: -80)
    app.slider("Dehaze").drag(by: 40)
    keepScreenshot("effects")
    // Only what is in this section.
    // iOS has the menu twice, one in the other.
    app.buttons["Reset"].firstMatch.tap()
    app.buttons["Reset Effects"].tap()
    XCTAssertEqual(vignette.value as? String, "0")
    app.buttons["Light"].tap()
    XCTAssertTrue(exposure.waitForExistence(timeout: 10))
    XCTAssertEqual(exposure.value as? String, after)

    // All of them can be reached on a phone on its side, where they scroll.
    XCUIDevice.shared.orientation = .landscapeLeft
    addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
    let blacks = app.slider("Blacks")
    XCTAssertTrue(blacks.waitForExistence(timeout: 10))
    keepScreenshot("edit-sideways")
    app.slider("Highlights").swipeUp()
    XCTAssertTrue(blacks.isHittable)
    XCTAssertEqual(exposure.value as? String, after)
    keepScreenshot("edit-sideways-scrolled")
    XCUIDevice.shared.orientation = .portrait

    app.buttons["Done"].tap()
    XCTAssertTrue(exposure.waitForNonExistence(timeout: 10))
    app.navigationBars.buttons.firstMatch.tap()
    XCTAssertTrue(app.navigationBars["Library"].waitForExistence(timeout: 10))

    app.buttons.element(labelStartingWith: "D750 896").tap()
    XCTAssertTrue(edit.waitForExistence(timeout: 10))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    XCTAssertTrue(exposure.waitForExistence(timeout: 10))
    XCTAssertEqual(exposure.value as? String, after)
  }

  @MainActor
  func testCopiesAnEditToOtherPhotos() throws {
    let app = try launch()
    app.buttons.element(labelStartingWith: "D750 896").tap()
    let edit = app.buttons["Edit"]
    XCTAssertTrue(edit.waitForExistence(timeout: 30))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    let exposure = app.slider("Exposure")
    XCTAssertTrue(exposure.waitForExistence(timeout: 10))
    exposure.drag(by: 60)
    app.buttons["Done"].tap()
    XCTAssertTrue(exposure.waitForNonExistence(timeout: 10))
    app.buttons["More"].tap()
    let copy = app.buttons["Copy Edit"]
    XCTAssertTrue(copy.waitForExistence(timeout: 10))
    keepScreenshot("copy-edit")
    copy.tap()
    app.navigationBars.buttons.firstMatch.tap()

    // Into another folder.
    let folder = app.buttons.element(labelStartingWith: "Garden")
    XCTAssertTrue(folder.waitForExistence(timeout: 10))
    folder.tap()
    let photo = app.buttons.element(labelStartingWith: "ILCE-7RM4")
    XCTAssertTrue(photo.waitForExistence(timeout: 10))
    app.buttons["Select"].tap()
    photo.tap()
    keepScreenshot("paste-selected")
    app.buttons["Paste Edit"].tap()
    let title = app.staticTexts["Edit pasted to 1 photo"]
    XCTAssertTrue(title.waitForExistence(timeout: 30))
    keepScreenshot("pasted")
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])
    app.buttons["Undo"].tap()
    XCTAssertTrue(title.waitForNonExistence(timeout: 10))
    XCTAssertFalse(app.buttons["Undo"].exists)
    keepScreenshot("paste-undone")
  }

  @MainActor
  func testSharesPhotos() throws {
    let app = try launch()
    app.buttons["Select"].tap()
    XCTAssertTrue(app.navigationBars["Select Photos"].waitForExistence(timeout: 10))
    let first = app.buttons.element(labelStartingWith: "D750 896")
    let second = app.buttons.element(labelStartingWith: "SLT-A55V")
    first.press(forDuration: 0.05, thenDragTo: second)
    XCTAssertTrue(app.navigationBars["2 Photos Selected"].waitForExistence(timeout: 10))
    second.tap()
    XCTAssertTrue(app.navigationBars["1 Photo Selected"].waitForExistence(timeout: 10))
    second.tap()
    keepScreenshot("selected")

    app.buttons["Share"].tap()
    // The share sheet of iOS, once the photos are prepared.
    let sheet = app.otherElements["ActivityListView"]
    XCTAssertTrue(sheet.waitForExistence(timeout: 30))
    keepScreenshot("share")
  }

  @MainActor
  func testCropsAPhoto() throws {
    let app = try launch()
    app.buttons.element(labelStartingWith: "D750 896").tap()
    let edit = app.buttons["Edit"]
    XCTAssertTrue(edit.waitForExistence(timeout: 30))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    let crop = app.buttons["Crop"]
    XCTAssertTrue(crop.waitForExistence(timeout: 10))
    crop.tap()

    let frame = app.control("crop-frame")
    XCTAssertTrue(frame.waitForExistence(timeout: 10))
    let whole = frame.frame
    keepScreenshot("crop")
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])

    let corner = frame.coordinate(withNormalizedOffset: CGVector(dx: 1, dy: 1))
    corner.press(
      forDuration: 0.1,
      thenDragTo: corner.withOffset(CGVector(dx: -90, dy: -40)),
      withVelocity: .slow,
      thenHoldForDuration: 0.5
    )
    XCTAssertLessThan(frame.frame.width, whole.width - 60)
    XCTAssertLessThan(frame.frame.height, whole.height - 20)
    XCTAssertEqual(frame.frame.minX, whole.minX, accuracy: 1)
    keepScreenshot("cropped")
    app.buttons["Square"].tap()
    XCTAssertEqual(frame.frame.width, frame.frame.height, accuracy: 1)
    keepScreenshot("crop-square")
    app.buttons["Undo"].tap()
    XCTAssertNotEqual(frame.frame.width, frame.frame.height, accuracy: 5)
    app.buttons["Redo"].tap()

    XCUIDevice.shared.orientation = .landscapeLeft
    addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
    XCTAssertTrue(app.buttons["Square"].waitForExistence(timeout: 10))
    keepScreenshot("crop-sideways")
    // The whole frame moves, up to where the photo ends.
    let middle = frame.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    let before = frame.frame
    middle.press(forDuration: 0.1, thenDragTo: middle.withOffset(CGVector(dx: 60, dy: 0)))
    XCTAssertGreaterThan(frame.frame.minX, before.minX + 20)
    XCTAssertEqual(frame.frame.width, before.width, accuracy: 1)
    XCUIDevice.shared.orientation = .portrait

    app.buttons["Done"].tap()
    XCTAssertTrue(frame.waitForNonExistence(timeout: 10))
    let photo = app.images["photo"]
    XCTAssertTrue(photo.waitForExistence(timeout: 10))
    XCTAssertEqual(photo.frame.width, photo.frame.height, accuracy: 1)
    keepScreenshot("cropped-photo")
    app.navigationBars.buttons.firstMatch.tap()
    XCTAssertTrue(app.navigationBars["Library"].waitForExistence(timeout: 10))
    keepScreenshot("cropped-library")
  }

  @MainActor
  func testStraightensAndTurnsAPhoto() throws {
    let app = try launch()
    app.buttons.element(labelStartingWith: "D750 896").tap()
    let edit = app.buttons["Edit"]
    XCTAssertTrue(edit.waitForExistence(timeout: 30))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    let crop = app.buttons["Crop"]
    XCTAssertTrue(crop.waitForExistence(timeout: 10))
    crop.tap()
    let frame = app.control("crop-frame")
    XCTAssertTrue(frame.waitForExistence(timeout: 10))
    let whole = frame.frame

    let dial = app.control("dial")
    XCTAssertEqual(dial.label, "Straighten")
    let middle = dial.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    middle.press(
      forDuration: 0.1,
      thenDragTo: middle.withOffset(CGVector(dx: -80, dy: 0)),
      withVelocity: .slow,
      thenHoldForDuration: 0.5
    )
    let angle = try XCTUnwrap(dial.value as? String)
    XCTAssertTrue(angle.hasPrefix("+"), angle)
    // No empty corners.
    XCTAssertLessThan(frame.frame.width, whole.width - 10)
    XCTAssertEqual(frame.frame.midX, whole.midX, accuracy: 1)
    keepScreenshot("straightened")

    app.buttons["Rotate Counterclockwise"].tap()
    let isTurned = NSPredicate { _, _ in
      MainActor.assumeIsolated { frame.frame.width < frame.frame.height }
    }
    expectation(for: isTurned, evaluatedWith: nil)
    waitForExpectations(timeout: 10)
    keepScreenshot("turned")
    app.buttons["Mirror"].tap()
    XCTAssertEqual(dial.value as? String, angle.replacing("+", with: "-"))
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])
    // By now the photo is rendered again.
    keepScreenshot("mirrored")

    XCUIDevice.shared.orientation = .landscapeLeft
    addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
    XCTAssertTrue(app.buttons["Mirror"].waitForExistence(timeout: 10))
    keepScreenshot("straighten-sideways")
    XCUIDevice.shared.orientation = .portrait

    app.buttons["Done"].tap()
    XCTAssertTrue(frame.waitForNonExistence(timeout: 10))
    let photo = app.images["photo"]
    XCTAssertTrue(photo.waitForExistence(timeout: 10))
    XCTAssertLessThan(photo.frame.width, photo.frame.height)
    keepScreenshot("turned-photo")
    app.navigationBars.buttons.firstMatch.tap()
    XCTAssertTrue(app.navigationBars["Library"].waitForExistence(timeout: 10))
    keepScreenshot("turned-library")

    app.buttons.element(labelStartingWith: "D750 896").tap()
    XCTAssertTrue(edit.waitForExistence(timeout: 10))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    XCTAssertTrue(crop.waitForExistence(timeout: 10))
    crop.tap()
    let reset = app.buttons["Reset Crop and Rotation"]
    XCTAssertTrue(reset.waitForExistence(timeout: 10))
    reset.tap()
    XCTAssertEqual(dial.value as? String, "0.0°")
    XCTAssertFalse(reset.isEnabled)
  }

  /// The app with one photo in a folder and two beside it.
  @MainActor
  private func launch() throws -> XCUIApplication {
    continueAfterFailure = false
    let app = XCUIApplication()
    app.launchEnvironment["ROHDITOR_PHOTOS"] = try sampleLibrary().path(percentEncoded: false)
    app.launch()
    XCTAssertTrue(app.buttons.element(labelStartingWith: "Garden").waitForExistence(timeout: 30))
    return app
  }

  /// A folder with the sample photos, one of them in a subfolder.
  private func sampleLibrary() throws -> URL {
    let files = FileManager.default
    let samples = try XCTUnwrap(
      Bundle(for: Self.self).url(forResource: "photos", withExtension: nil)
    )
    let library = files.temporaryDirectory.appending(path: UUID().uuidString)
    let garden = library.appending(path: "Garden")
    try files.createDirectory(at: garden, withIntermediateDirectories: true)
    addTeardownBlock { try FileManager.default.removeItem(at: library) }
    for photo in try files.contentsOfDirectory(at: samples, includingPropertiesForKeys: nil) {
      let folder = photo.lastPathComponent.hasPrefix("ILCE") ? garden : library
      try files.copyItem(at: photo, to: folder.appending(path: photo.lastPathComponent))
    }
    return library
  }

  @MainActor
  private func keepScreenshot(_ name: String) {
    let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
    attachment.name = name
    attachment.lifetime = .keepAlways
    add(attachment)
  }
}

extension XCUIApplication {
  /// One of our own controls, whatever iOS takes it for.
  @MainActor
  fileprivate func control(_ identifier: String) -> XCUIElement {
    descendants(matching: .any)[identifier].firstMatch
  }

  /// The slider of an adjustment.
  @MainActor
  fileprivate func slider(_ name: String) -> XCUIElement { control("slider-\(name)") }
}

extension XCUIElement {
  /// Drag sideways from the middle, and wait before the finger goes up.
  @MainActor
  fileprivate func drag(by width: Double) {
    let middle = coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    middle.press(
      forDuration: 0.1,
      thenDragTo: middle.withOffset(CGVector(dx: width, dy: 0)),
      withVelocity: .slow,
      thenHoldForDuration: 0.5
    )
  }
}

extension XCUIElementQuery {
  @MainActor
  fileprivate func element(labelStartingWith text: String) -> XCUIElement {
    matching(NSPredicate(format: "label BEGINSWITH %@", text)).firstMatch
  }
}
