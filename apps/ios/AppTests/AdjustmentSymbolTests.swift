import RohditorKit
import RohditorPhone
import Testing
import UIKit

struct AdjustmentSymbolTests {
  /// A name that iOS does not know draws nothing, without an error.
  @Test(arguments: Adjustment.allCases)
  func isOneOfIOS(adjustment: Adjustment) {
    #expect(UIImage(systemName: adjustment.symbol) != nil)
  }
}
