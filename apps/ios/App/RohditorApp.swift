import SwiftUI

@main
struct RohditorApp: App {
  @State private var model = AppModel()

  var body: some Scene {
    WindowGroup {
      LibraryView()
        .environment(model.account)
        .environment(model.sync)
        .environment(model.backgroundSync)
        .environment(model.thumbnails)
        .environment(model.writer)
        .environment(model.clipboard)
        .environment(model.speed)
        // Beside photos nothing has a color. The main action of a page asks for the accent.
        .tint(Look.text)
    }
    .backgroundTask(.appRefresh(BackgroundWork.regularSync)) {
      // iOS forgets a task once it runs.
      await BackgroundWork.scheduleRegularSync(model.backgroundSync)
      await model.backgroundSync.runRegular()
    }
  }
}
