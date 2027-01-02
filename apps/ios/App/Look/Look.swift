import SwiftUI

/// The colors and sizes of the app. Next to photos the colors are neutral, so that they do not change how
/// the colors of a photo look.
enum Look {
  /// Behind an open photo.
  static let photo = Color.black

  /// Behind the library and all other pages. The launch screen has it too.
  static let page = Color(.page)

  /// Tiles on ``page``.
  static let raised = Color(red: 42 / 255, green: 42 / 255, blue: 45 / 255)

  /// A control on ``raised`` while a finger is on it.
  static let touched = Color(red: 58 / 255, green: 58 / 255, blue: 62 / 255)
  static let text = Color.white
  static let secondaryText = Color(red: 161 / 255, green: 161 / 255, blue: 166 / 255)

  /// Only for the main action of a page, and for what the user changed about a photo.
  static let accent = Color(red: 157 / 255, green: 140 / 255, blue: 1)

  /// The space between a page and the edge of the screen.
  static let margin = 16.0
}
