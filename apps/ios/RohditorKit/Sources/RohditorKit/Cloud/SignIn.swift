import Foundation

/// Proves that the app that asks for the tokens is the one that opened the sign-in page (RFC 7636).
public struct PKCE: Equatable, Sendable {
  public let verifier: String
  /// The SHA-256 of the verifier.
  public let challenge: String

  public init(verifier: String, challenge: String) {
    self.verifier = verifier
    self.challenge = challenge
  }
}

/// The browser in which the user signs in.
@MainActor
public protocol SignInBrowser {
  func makePKCE() -> PKCE

  /// Open `page` and return the address with `callbackScheme` it ends at, or `nil` if the user turned
  /// back.
  func open(_ page: URL, callbackScheme: String) async throws -> URL?
}

/// Why the user is not signed in, as text to show.
public struct SignInError: LocalizedError, Equatable {
  public let reason: String
  public var errorDescription: String? { "Could not sign in: \(reason)" }
}

/// One visit to the sign-in page.
struct SignInVisit {
  let pkce: PKCE
  /// Comes back with the answer, which tells it from one to another question.
  let state = UUID().uuidString

  var page: URL? {
    var page = URLComponents(string: OneDrive.signInPage)
    page?.queryItems = [
      URLQueryItem(name: "client_id", value: OneDrive.clientID),
      URLQueryItem(name: "response_type", value: "code"),
      URLQueryItem(name: "redirect_uri", value: OneDrive.redirectURL),
      URLQueryItem(name: "scope", value: OneDrive.scopes),
      URLQueryItem(name: "state", value: state),
      URLQueryItem(name: "code_challenge", value: pkce.challenge),
      URLQueryItem(name: "code_challenge_method", value: "S256"),
      // The browser may still know an account, which need not be the one to use.
      URLQueryItem(name: "prompt", value: "select_account"),
    ]
    return page?.url
  }

  /// The code in the address that the page ended at, which can be exchanged for tokens. `nil` if the
  /// user turned back on the page itself.
  func code(from answer: URL) throws -> String? {
    let items = URLComponents(url: answer, resolvingAgainstBaseURL: false)?.queryItems ?? []
    func value(_ name: String) -> String? { items.first { $0.name == name }?.value }

    guard value("state") == state else {
      throw SignInError(reason: "the answer is not from this sign-in")
    }
    if let error = value("error") {
      if error == "access_denied" { return nil }
      throw SignInError(reason: value("error_description") ?? error)
    }
    guard let code = value("code") else {
      throw SignInError(reason: "Microsoft sent no code")
    }
    return code
  }
}
