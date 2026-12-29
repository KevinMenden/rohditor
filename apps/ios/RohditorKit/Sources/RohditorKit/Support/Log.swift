#if canImport(os)
  import os
#endif

/// Where failures go that the user need not know about.
enum Log {
  static func failure(_ what: String, _ error: any Error) {
    #if canImport(os)
      Logger(subsystem: "io.github.kevinmenden.rohditor", category: "app")
        .error("\(what, privacy: .public): \(errorText(error), privacy: .public)")
    #else
      print("\(what): \(errorText(error))")
    #endif
  }
}
