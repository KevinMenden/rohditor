import SwiftUI

@main
struct RohditorApp: App {
  @State private var model = AppModel()

  var body: some Scene {
    WindowGroup {
      LibraryView()
        .environment(model.account)
        .environment(model.sync)
        .environment(model.thumbnails)
        .environment(model.writer)
        .environment(model.speed)
        // Beside photos nothing has a color. The main action of a page asks for the accent.
        .tint(Look.text)
    }
  }
}
