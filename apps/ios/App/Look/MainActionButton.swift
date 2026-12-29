import SwiftUI

extension View {
  /// The one button of a page that has the accent color.
  func mainAction() -> some View {
    buttonStyle(.glassProminent)
      .controlSize(.large)
      .tint(Look.accent)
      .foregroundStyle(.black)
  }
}
