import Foundation
import Observation

/// Syncs while the app is not on the screen: once after the user leaves it, and now and then when iOS wakes
/// it up. It is the same ``PhotoSync`` as that of the open app, so there are never two at once.
@MainActor
@Observable
public final class BackgroundSync {
  /// iOS suspends the app after about 30 seconds. This leaves the rest to finish the current file, and the
  /// next sync goes on from there.
  public static let usualTimeLimit = Duration.seconds(20)

  /// When iOS ran the regular sync in the last 24 hours, as of the last ``readRuns()``.
  public private(set) var runs: [Date] = []

  /// Whether there is anything to sync.
  public var isWanted: Bool { account.folder != nil }

  private let account: OneDriveAccount
  private let sync: PhotoSync
  private let log: BackgroundLog
  private let timeLimit: Duration
  private var timer: Task<Void, Never>?

  /// - Parameter root: Where the sync keeps its files.
  public init(
    account: OneDriveAccount,
    sync: PhotoSync,
    root: String,
    timeLimit: Duration = usualTimeLimit
  ) {
    self.account = account
    self.sync = sync
    self.timeLimit = timeLimit
    log = BackgroundLog(folder: root)
  }

  /// The regular sync, for which iOS may have started the app.
  public func runRegular() async {
    log.add(Date())
    // The app may have started while the phone was locked.
    account.load()
    await run()
  }

  /// Sync until it is done, the time is over or the task is cancelled. Then nothing runs any more.
  public func run() async {
    guard isWanted else { return }
    timer?.cancel()
    timer = Task { [sync, timeLimit] in
      try? await Task.sleep(for: timeLimit)
      if !Task.isCancelled { sync.stop() }
    }
    await withTaskCancellationHandler {
      await sync.sync()
    } onCancel: { [sync] in
      Task { @MainActor in sync.stop() }
    }
    timer?.cancel()
  }

  /// The app is on the screen again, so a sync that runs has all the time it needs.
  public func appIsBack() {
    timer?.cancel()
  }

  public func readRuns() {
    runs = log.lastDay(before: Date())
  }
}
