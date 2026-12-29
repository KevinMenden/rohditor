/// Lets one piece of work run at a time, and of those that wait the newest one first.
@MainActor
final class NewestFirstQueue {
  private struct Waiting {
    let id: Int
    let turn: CheckedContinuation<Void, any Error>
  }

  private var waiting: [Waiting] = []
  private var isBusy = false
  private var lastID = 0

  /// Run `work` when it is its turn. A task that is cancelled before that throws.
  func run<Result>(_ work: () async throws -> Result) async throws -> Result {
    try await waitForTurn()
    defer { endTurn() }
    return try await work()
  }

  private func waitForTurn() async throws {
    try Task.checkCancellation()
    guard isBusy else {
      isBusy = true
      return
    }
    lastID += 1
    let id = lastID
    try await withTaskCancellationHandler {
      try await withCheckedThrowingContinuation { waiting.append(Waiting(id: id, turn: $0)) }
    } onCancel: {
      Task { @MainActor in self.giveUp(id) }
    }
  }

  private func endTurn() {
    if let next = waiting.popLast() {
      next.turn.resume()
    } else {
      isBusy = false
    }
  }

  /// Does nothing if its turn came first.
  private func giveUp(_ id: Int) {
    guard let index = waiting.firstIndex(where: { $0.id == id }) else { return }
    waiting.remove(at: index).turn.resume(throwing: CancellationError())
  }
}
