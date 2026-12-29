import XCTest

/// Goes through the screens of the app with a few sample photos, and keeps a screenshot of each.
final class ScreensTests: XCTestCase {
  @MainActor
  func testShowsFoldersPhotosAndLicenses() throws {
    continueAfterFailure = false
    let app = XCUIApplication()
    app.launchEnvironment["ROHDITOR_PHOTOS"] = try sampleLibrary().path(percentEncoded: false)
    app.launch()

    // One photo is in the folder, two are beside it.
    let folder = app.buttons.element(labelStartingWith: "Garden")
    XCTAssertTrue(folder.waitForExistence(timeout: 30))
    app.buttons.element(labelStartingWith: "D750 896").tap()
    XCTAssertTrue(app.images["photo"].waitForExistence(timeout: 30))
    keepScreenshot("photo")

    app.navigationBars.buttons.firstMatch.tap()
    XCTAssertTrue(folder.waitForExistence(timeout: 10))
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

extension XCUIElementQuery {
  @MainActor
  fileprivate func element(labelStartingWith text: String) -> XCUIElement {
    matching(NSPredicate(format: "label BEGINSWITH %@", text)).firstMatch
  }
}
