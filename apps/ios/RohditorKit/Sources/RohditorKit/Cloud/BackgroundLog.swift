import Foundation

/// When iOS ran the regular background sync during the last day. It decides that by itself, so this is how
/// to find out.
struct BackgroundLog {
  private static let day: TimeInterval = 24 * 60 * 60

  private let file: URL

  /// - Parameter folder: Where the sync keeps its files.
  init(folder: String) {
    file = URL(filePath: folder).appending(path: "background-syncs.txt")
  }

  /// The runs in the 24 hours before `now`, the oldest first.
  func lastDay(before now: Date) -> [Date] {
    // There is no file before the first run.
    guard let text = try? String(contentsOf: file, encoding: .utf8) else { return [] }
    return text.split(separator: "\n")
      .compactMap { try? Date(String($0), strategy: .iso8601) }
      .filter { now.timeIntervalSince($0) < Self.day }
  }

  /// Note a run, and forget those from before the last day. A failure is not worth the sync.
  func add(_ now: Date) {
    let lines = (lastDay(before: now) + [now]).map { $0.formatted(.iso8601) }
    do {
      try FileManager.default.createDirectory(
        at: file.deletingLastPathComponent(),
        withIntermediateDirectories: true
      )
      try lines.joined(separator: "\n").write(to: file, atomically: true, encoding: .utf8)
    } catch {
      Log.failure("noting a background sync", error)
    }
  }
}
