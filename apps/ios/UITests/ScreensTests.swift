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

    let dial = app.control("dial")
    XCTAssertTrue(dial.waitForExistence(timeout: 10))
    let undo = app.buttons["Undo"]
    XCTAssertTrue(undo.waitForExistence(timeout: 10))
    XCTAssertFalse(undo.isEnabled)
    let before = dial.value as? String
    keepScreenshot("edit")
    try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])

    // To the left there is more.
    let middle = dial.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    middle.press(
      forDuration: 0.1,
      thenDragTo: middle.withOffset(CGVector(dx: -120, dy: 0)),
      withVelocity: .slow,
      thenHoldForDuration: 0.5
    )
    let after = try XCTUnwrap(dial.value as? String)
    XCTAssertNotEqual(after, before)
    XCTAssertTrue(after.hasPrefix("+"), after)
    XCTAssertTrue(undo.isEnabled)
    keepScreenshot("edited")

    // The edit is still there after a swipe down, which closes the viewer but not the editing.
    app.images["photo"].swipeDown(velocity: .fast)
    app.buttons["Temperature"].tap()
    keepScreenshot("temperature")
    // The last one is outside the screen until the row is scrolled.
    let vignette = app.buttons["Vignette"]
    app.buttons["Temperature"].swipeLeft()
    vignette.tap()
    XCTAssertEqual(dial.label, "Vignette")
    keepScreenshot("vignette")
    app.buttons["Done"].tap()
    XCTAssertTrue(dial.waitForNonExistence(timeout: 10))
    app.navigationBars.buttons.firstMatch.tap()
    XCTAssertTrue(app.navigationBars["Library"].waitForExistence(timeout: 10))

    app.buttons.element(labelStartingWith: "D750 896").tap()
    XCTAssertTrue(edit.waitForExistence(timeout: 10))
    expectation(for: NSPredicate(format: "isEnabled == true"), evaluatedWith: edit)
    waitForExpectations(timeout: 30)
    edit.tap()
    XCTAssertTrue(dial.waitForExistence(timeout: 10))
    XCTAssertEqual(dial.value as? String, after)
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
    let dial = app.control("dial")
    XCTAssertTrue(dial.waitForExistence(timeout: 10))
    let middle = dial.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
    middle.press(forDuration: 0.1, thenDragTo: middle.withOffset(CGVector(dx: -120, dy: 0)))
    app.buttons["Done"].tap()
    XCTAssertTrue(dial.waitForNonExistence(timeout: 10))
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
}

extension XCUIElementQuery {
  @MainActor
  fileprivate func element(labelStartingWith text: String) -> XCUIElement {
    matching(NSPredicate(format: "label BEGINSWITH %@", text)).firstMatch
  }
}
