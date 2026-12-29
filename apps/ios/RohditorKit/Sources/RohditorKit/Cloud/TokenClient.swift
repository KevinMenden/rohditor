import Foundation

/// Sends requests to Microsoft's token endpoint.
public protocol HTTPClient: Sendable {
  func post(_ form: Data, to url: URL) async throws -> (status: Int, body: Data)
}

/// What Microsoft gives a signed-in app.
struct Tokens: Equatable {
  let access: String
  /// How long the access token is valid.
  let lifetime: TimeInterval
  /// Comes with most answers, and replaces the one before.
  let refresh: String?
}

enum TokenError: Error, Equatable {
  /// Only a new sign-in helps, for example after the user changed the password or withdrew the
  /// permission.
  case signInRequired(String)
  /// Trying again may help.
  case unavailable(String)

  var message: String {
    switch self {
    case .signInRequired(let message), .unavailable(let message): message
    }
  }
}

/// Gets tokens from Microsoft.
struct TokenClient {
  let http: any HTTPClient

  /// The tokens for the `code` of a sign-in.
  func exchange(code: String, pkce: PKCE) async throws(TokenError) -> Tokens {
    try await request([
      ("grant_type", "authorization_code"), ("code", code), ("code_verifier", pkce.verifier),
    ])
  }

  func refresh(_ token: String) async throws(TokenError) -> Tokens {
    try await request([("grant_type", "refresh_token"), ("refresh_token", token)])
  }

  private func request(_ fields: [(String, String)]) async throws(TokenError) -> Tokens {
    let common = [
      ("client_id", OneDrive.clientID), ("redirect_uri", OneDrive.redirectURL),
      ("scope", OneDrive.scopes),
    ]
    guard let url = URL(string: OneDrive.tokens) else { throw .unavailable("bad address") }
    let answer: (status: Int, body: Data)
    do {
      answer = try await http.post(formData(common + fields), to: url)
    } catch {
      throw .unavailable(error.localizedDescription)
    }
    return try Self.read(answer.body, status: answer.status)
  }

  private static func read(_ body: Data, status: Int) throws(TokenError) -> Tokens {
    let decoder = JSONDecoder()
    decoder.keyDecodingStrategy = .convertFromSnakeCase
    if status == 200, let tokens = try? decoder.decode(Success.self, from: body) {
      return Tokens(
        access: tokens.accessToken,
        lifetime: tokens.expiresIn,
        refresh: tokens.refreshToken
      )
    }
    guard let failure = try? decoder.decode(Failure.self, from: body) else {
      throw .unavailable("Microsoft sent an answer that is not expected (\(status))")
    }
    let message = failure.errorDescription ?? failure.error
    throw signInErrors.contains(failure.error) ? .signInRequired(message) : .unavailable(message)
  }

  private static let signInErrors: Set = [
    "invalid_grant", "interaction_required", "consent_required",
  ]

  private struct Success: Decodable {
    let accessToken: String
    let expiresIn: TimeInterval
    let refreshToken: String?
  }

  private struct Failure: Decodable {
    let error: String
    let errorDescription: String?
  }
}

/// `fields` as browsers send a form.
func formData(_ fields: [(String, String)]) -> Data {
  var allowed = CharacterSet(charactersIn: "-._~")
  allowed.insert(charactersIn: "a"..."z")
  allowed.insert(charactersIn: "A"..."Z")
  allowed.insert(charactersIn: "0"..."9")
  func encode(_ text: String) -> String {
    text.addingPercentEncoding(withAllowedCharacters: allowed) ?? ""
  }
  return Data(fields.map { "\(encode($0.0))=\(encode($0.1))" }.joined(separator: "&").utf8)
}
