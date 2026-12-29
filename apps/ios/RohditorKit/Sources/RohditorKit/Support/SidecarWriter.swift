import Observation

/// Writes the edits of the viewer to the sidecars, one after the other, so that the last change wins also
/// when a photo is closed and opened again quickly.
@MainActor
@Observable
public final class SidecarWriter {
  /// Why the last write failed, as text to show. Set it to `nil` once the user has seen it.
  public var problem: String?

  @ObservationIgnored private var last: Task<Void, Never>?
  @ObservationIgnored private var hasNews = false

  public init() {}

  /// Write after the writes before. `work` blocks.
  func write(_ work: @escaping @Sendable () throws -> Void) {
    hasNews = true
    last = Task { [last] in
      await last?.value
      do {
        try await RustQueue.run(work)
      } catch {
        Log.failure("saving an edit", error)
        problem = errorText(error)
      }
    }
  }

  /// Wait until everything so far is written.
  func finish() async {
    await last?.value
  }

  /// Whether anything was written since this was asked last.
  func takeNews() -> Bool {
    defer { hasNews = false }
    return hasNews
  }
}
