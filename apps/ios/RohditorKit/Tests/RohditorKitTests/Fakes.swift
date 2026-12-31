import Foundation
import RohditorPhone
import Synchronization
import Testing

@testable import RohditorKit

/// The Keychain.
final class FakeSecrets: SecretStore {
  struct Locked: Error {}

  private let values: Mutex<[Secret: String]>
  private let locked = Mutex(false)

  init(_ values: [Secret: String] = [:]) {
    self.values = Mutex(values)
  }

  /// As after a restart of the phone, before it is unlocked.
  var isLocked: Bool {
    get { locked.withLock { $0 } }
    set { locked.withLock { $0 = newValue } }
  }

  subscript(secret: Secret) -> String? { values.withLock { $0[secret] } }

  func read(_ secret: Secret) throws -> String? {
    if isLocked { throw Locked() }
    return self[secret]
  }

  func write(_ value: String, for secret: Secret) throws {
    values.withLock { $0[secret] = value }
  }

  func delete(_ secret: Secret) throws {
    values.withLock { $0[secret] = nil }
  }
}

/// Microsoft's token endpoint, with an answer for each request in turn.
final class FakeHTTP: HTTPClient {
  struct Offline: LocalizedError {
    var errorDescription: String? { "offline" }
  }

  private let answers: Mutex<[(status: Int, body: String)?]>
  private let received = Mutex<[String]>([])

  /// `nil` stands for no connection.
  init(_ answers: [(status: Int, body: String)?] = []) {
    self.answers = Mutex(answers)
  }

  /// The forms that were sent.
  var forms: [String] { received.withLock { $0 } }

  func post(_ form: Data, to url: URL) async throws -> (status: Int, body: Data) {
    received.withLock { $0.append(String(decoding: form, as: UTF8.self)) }
    await Task.yield()
    guard let answer = answers.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) else {
      throw Offline()
    }
    return (answer.status, Data(answer.body.utf8))
  }

  static func tokens(_ access: String, refresh: String? = nil) -> (status: Int, body: String) {
    let refresh = refresh.map { #","refresh_token":"\#($0)""# } ?? ""
    return (200, #"{"access_token":"\#(access)","expires_in":3600\#(refresh)}"#)
  }

  static func failure(_ error: String) -> (status: Int, body: String) {
    (400, #"{"error":"\#(error)","error_description":"Microsoft says \#(error)"}"#)
  }
}

/// One sync, which does what the test says.
final class FakeCloud: CloudSyncProtocol {
  struct State {
    var openFolder: String?
    var isCancelled = false
    var runs = 0
    var fetched: [String] = []
  }

  private let state = Mutex(State())
  private let photos: String
  private let onRun: @Sendable (FakeCloud) -> SyncOutcome
  private let onFetch: @Sendable () throws -> Void

  init(
    photos: String,
    onRun: @escaping @Sendable (FakeCloud) -> SyncOutcome = { _ in .finished },
    onFetch: @escaping @Sendable () throws -> Void = {}
  ) {
    self.photos = photos
    self.onFetch = onFetch
    self.onRun = onRun
  }

  var now: State { state.withLock { $0 } }

  func cancel() { state.withLock { $0.isCancelled = true } }
  func fetchSmartPreview(rawFile: String) throws {
    state.withLock { $0.fetched.append(rawFile) }
    try onFetch()
  }
  func folder() -> String { photos }
  func previewsInCloud() -> [String]? { nil }
  func run() -> SyncOutcome {
    state.withLock { $0.runs += 1 }
    return onRun(self)
  }
  func setOpenFolder(path: String?) { state.withLock { $0.openFolder = path } }
  func status() throws -> SyncStatus {
    SyncStatus(pending: [], lastSuccess: 1_800_000_000, previewsInCloud: ["a.ARW.rohsmart"])
  }
}

extension SyncOutcome {
  static let finished = outcome(.finished)

  static func outcome(
    _ end: SyncEnd,
    error: String? = nil,
    smartPreviews: [String] = []
  ) -> SyncOutcome {
    SyncOutcome(
      pulled: [],
      pushed: [],
      conflictCopies: [],
      smartPreviews: smartPreviews,
      luts: [],
      skipped: [],
      end: end,
      error: error
    )
  }
}

extension Photo {
  static func test(
    _ rawFile: String = "/photos/a.ARW",
    _ smartPreview: SmartPreviewStatus = .current,
    otherVersions: UInt32 = 0,
    keptThumbnail: String? = nil
  ) -> Photo {
    Photo(
      rawFile: rawFile,
      copy: nil,
      name: "a.ARW",
      aspectRatio: 1.5,
      smartPreview: smartPreview,
      keptThumbnail: keptThumbnail,
      otherVersions: otherVersions
    )
  }
}

/// A folder of its own for a test, deleted with this object.
final class ScratchFolder: Sendable {
  let path = NSTemporaryDirectory() + "rohditor-" + UUID().uuidString

  init() throws {
    try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
  }

  /// Copy a sample photo to `path` in here.
  func addPhoto(_ path: String) throws {
    let samples = URL(filePath: #filePath)
      .appending(path: "../../../../photos").standardizedFileURL
    let sample = try #require(
      FileManager.default.contentsOfDirectory(at: samples, includingPropertiesForKeys: nil)
        .first { $0.lastPathComponent.hasSuffix(".rohsmart") }
    )
    try FileManager.default.copyItem(at: sample, to: URL(filePath: self.path + "/" + path))
  }

  deinit { try? FileManager.default.removeItem(atPath: path) }
}

/// Wait until `condition` is true.
///
/// For up to a minute, because the tests that render real photos, in a debug build, can take all of the
/// processor from the others for seconds.
@MainActor
func eventually(_ condition: () -> Bool) async -> Bool {
  for _ in 0..<6000 {
    if condition() { return true }
    try? await Task.sleep(for: .milliseconds(10))
  }
  return false
}
