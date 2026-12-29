import BackgroundTasks
import RohditorKit
import UIKit

/// Asks iOS for the time to sync while the app is not on the screen.
enum BackgroundWork {
  /// iOS knows it from `Info.plist`.
  nonisolated static let regularSync = "io.github.kevinmenden.rohditor.regular-sync"

  /// iOS decides when it is time after that, by how often the user opens the app.
  private static let interval: TimeInterval = 4 * 60 * 60

  /// Let iOS run the next regular sync, in place of one that it was asked for before.
  static func scheduleRegularSync(_ sync: BackgroundSync) {
    guard sync.isWanted else {
      BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: regularSync)
      return
    }
    let request = BGAppRefreshTaskRequest(identifier: regularSync)
    request.earliestBeginDate = Date(timeIntervalSinceNow: interval)
    // It fails in the simulator, and when the user turned it off in the settings of iOS. The app works
    // without it.
    try? BGTaskScheduler.shared.submit(request)
  }

  /// Send what was edited last, in the time that iOS gives an app after the user leaves it.
  static func syncAfterLeaving(_ sync: BackgroundSync) {
    guard sync.isWanted else { return }
    let work = Task { await sync.run() }
    // The sync has a time limit of its own, so this rarely comes to its end.
    let id = UIApplication.shared.beginBackgroundTask(withName: "sync-after-leaving") {
      work.cancel()
    }
    Task {
      await work.value
      UIApplication.shared.endBackgroundTask(id)
    }
  }
}
