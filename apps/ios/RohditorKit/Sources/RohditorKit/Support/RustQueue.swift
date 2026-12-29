import Dispatch

/// The threads for calls into Rust that read files, render or use the network.
///
/// They block until they are done, so they must not run on the main thread. Nor on the threads that
/// Swift shares between all tasks: those are few, and a sync that waits for an access token could take
/// the one that is needed to get it.
public enum RustQueue {
  private static let queue = DispatchQueue(
    label: "io.github.kevinmenden.rohditor.rust",
    qos: .userInitiated,
    attributes: .concurrent
  )

  /// Run `work` there and wait for its result without blocking.
  public static func run<Result: Sendable>(
    _ work: @escaping @Sendable () throws -> Result
  ) async throws -> Result {
    try await withCheckedThrowingContinuation { continuation in
      queue.async { continuation.resume(with: Swift.Result(catching: work)) }
    }
  }

  /// The same for work that cannot fail.
  public static func run<Result: Sendable>(_ work: @escaping @Sendable () -> Result) async -> Result
  {
    await withCheckedContinuation { continuation in
      queue.async { continuation.resume(returning: work()) }
    }
  }
}
