import AuthenticationServices
import CryptoKit
import RohditorKit
import SwiftUI

/// Shows the sign-in page in the browser window that iOS has for this.
struct WebSignIn: SignInBrowser {
  let session: WebAuthenticationSession

  func makePKCE() -> PKCE { .random() }

  func open(_ page: URL, callbackScheme: String) async throws -> URL? {
    do {
      return try await session.authenticate(using: page, callbackURLScheme: callbackScheme)
    } catch let error as ASWebAuthenticationSessionError where error.code == .canceledLogin {
      return nil
    }
  }
}

extension PKCE {
  static func random() -> PKCE {
    let bytes = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
    return PKCE(verifier: bytes.base64URL)
  }

  init(verifier: String) {
    let hash = SHA256.hash(data: Data(verifier.utf8))
    self.init(verifier: verifier, challenge: Data(hash).base64URL)
  }
}

extension Data {
  /// Base64 with only what an address can hold.
  fileprivate var base64URL: String {
    base64EncodedString()
      .replacing("+", with: "-").replacing("/", with: "_").replacing("=", with: "")
  }
}
