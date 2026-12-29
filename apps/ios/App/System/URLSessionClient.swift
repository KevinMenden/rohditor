import Foundation
import RohditorKit

/// Sends the requests for access tokens. Rust does the rest of the network itself.
nonisolated struct URLSessionClient: HTTPClient {
  /// Keeps nothing, because the answers are secret.
  private let session = URLSession(configuration: .ephemeral)

  func post(_ form: Data, to url: URL) async throws -> (status: Int, body: Data) {
    var request = URLRequest(url: url)
    request.httpMethod = "POST"
    request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
    let (body, response) = try await session.upload(for: request, from: form)
    return ((response as? HTTPURLResponse)?.statusCode ?? 0, body)
  }
}
