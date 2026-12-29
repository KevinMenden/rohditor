import Foundation
import RohditorPhone
import Testing

@testable import RohditorKit

@MainActor
struct BackgroundSyncTests {
  private let account = OneDriveAccount(
    secrets: FakeSecrets([.refreshToken: "refresh", .folder: #"{"id":"42","name":"OneDrive"}"#]),
    http: FakeHTTP([FakeHTTP.tokens("one")])
  )
  private let scratch: ScratchFolder

  init() throws {
    scratch = try ScratchFolder()
  }

  /// A sync that runs until it is cancelled if it `isEndless`.
  private func syncs(isEndless: Bool, timeLimit: Duration) -> (PhotoSync, BackgroundSync) {
    let sync = PhotoSync(
      account: account,
      secrets: FakeSecrets(),
      root: scratch.path,
      localFolder: "/local",
      prepare: { [scratch] _, _ in
        FakeCloud(
          photos: scratch.path + "/synced",
          onRun: { cloud in
            while isEndless, !cloud.now.isCancelled { usleep(1000) }
            return .outcome(cloud.now.isCancelled ? .cancelled : .finished)
          }
        )
      }
    )
    let background = BackgroundSync(
      account: account,
      sync: sync,
      root: scratch.path,
      timeLimit: timeLimit
    )
    return (sync, background)
  }

  @Test func theRegularSyncIsNotedAndSyncs() async {
    let (sync, background) = syncs(isEndless: false, timeLimit: .seconds(20))
    background.readRuns()
    #expect(background.summary == "No background sync in the last 24 hours")
    await background.runRegular()
    #expect(!sync.isSyncing && sync.status != nil)
    background.readRuns()
    #expect(background.summary == "Background sync: once in the last 24 hours")
    await background.runRegular()
    background.readRuns()
    #expect(background.summary == "Background sync: 2 times in the last 24 hours")
  }

  @Test func aSyncStopsWhenItsTimeIsOver() async {
    let (sync, background) = syncs(isEndless: true, timeLimit: .milliseconds(20))
    await background.runRegular()
    #expect(!sync.isSyncing && sync.error == nil)
  }

  @Test func aSyncStopsWhenIOSEndsTheTask() async {
    let (sync, background) = syncs(isEndless: true, timeLimit: .seconds(20))
    let run = Task { await background.runRegular() }
    #expect(await eventually { sync.isSyncing })
    run.cancel()
    await run.value
    #expect(!sync.isSyncing)
  }

  @Test func aSyncGoesOnWhenTheAppIsBack() async throws {
    let (sync, background) = syncs(isEndless: true, timeLimit: .milliseconds(50))
    account.load()
    let run = Task { await background.run() }
    await Task.yield()
    background.appIsBack()
    try await Task.sleep(for: .milliseconds(100))
    #expect(sync.isSyncing)
    run.cancel()
    await run.value
  }

  @Test func withoutAFolderThereIsNothingToDo() async {
    let (sync, background) = syncs(isEndless: false, timeLimit: .seconds(20))
    #expect(!background.isWanted)
    await background.run()
    #expect(!sync.isSyncing && sync.status == nil)
  }

  @Test func runsOfBeforeTheLastDayAreForgotten() {
    let log = BackgroundLog(folder: scratch.path + "/new")
    let now = Date(timeIntervalSince1970: 1_800_000_000)
    log.add(now.addingTimeInterval(-90000))
    log.add(now.addingTimeInterval(-3600))
    log.add(now)
    #expect(log.lastDay(before: now) == [now.addingTimeInterval(-3600), now])
  }
}
