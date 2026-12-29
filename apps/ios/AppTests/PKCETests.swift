import RohditorKit
import Testing

@testable import Rohditor

struct PKCETests {
  /// The example of RFC 7636, appendix B.
  @Test func hashesTheVerifierAsTheStandardSays() {
    let pkce = PKCE(verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
    #expect(pkce.challenge == "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
  }

  @Test func isAnotherOneEachTime() {
    #expect(PKCE.random() != PKCE.random())
    #expect(PKCE.random().verifier.count == 43)
  }
}
