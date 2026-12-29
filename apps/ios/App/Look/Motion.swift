import SwiftUI

extension Animation {
  /// The one speed at which things come, go and move. `nil` for users who asked iOS for less motion.
  static func look(reducesMotion: Bool) -> Animation? {
    reducesMotion ? nil : .smooth(duration: 0.3)
  }
}

/// Do something without any animation, such as opening a page that has its own.
func withoutAnimation(_ change: () -> Void) {
  var transaction = Transaction()
  transaction.disablesAnimations = true
  withTransaction(transaction, change)
}
