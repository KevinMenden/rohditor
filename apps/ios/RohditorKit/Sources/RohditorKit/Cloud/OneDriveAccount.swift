import Foundation
import Observation
import RohditorPhone

/// The folder in OneDrive that holds the photos.
public struct ChosenCloudFolder: Codable, Equatable, Sendable {
  public let id: String
  /// Its path, to show.
  public let name: String

  public init(id: String, name: String) {
    self.id = id
    self.name = name
  }
}

/// The user's OneDrive: the sign-in, and the folder that holds the photos. Both outlast the app, in a
/// ``SecretStore``.
@MainActor
@Observable
public final class OneDriveAccount {
  /// An access token is replaced this long before it expires, so that it lasts for the request.
  private static let margin: TimeInterval = 5 * 60

  /// Whether ``load()`` has worked. The rest is unknown before.
  public private(set) var isLoaded = false
  public private(set) var folder: ChosenCloudFolder? {
    didSet { if folder != oldValue { folderChanged() } }
  }
  public var isSignedIn: Bool { refreshToken != nil }

  /// Called when the folder is another one.
  @ObservationIgnored var folderChanged: () -> Void = {}

  private var refreshToken: String?
  @ObservationIgnored private var access: (token: String, expires: Date)?

  /// The request for a new access token that is under way. All who need one wait for the same.
  @ObservationIgnored private var refreshing: Task<String?, any Error>?

  /// Counts sign-ins and sign-outs, so that a refresh from before one is not kept after it.
  @ObservationIgnored private var session = 0

  private let secrets: any SecretStore
  private let tokens: TokenClient
  private let now: () -> Date

  public init(
    secrets: any SecretStore,
    http: any HTTPClient,
    now: @escaping () -> Date = { Date() }
  ) {
    self.secrets = secrets
    self.tokens = TokenClient(http: http)
    self.now = now
  }

  /// Read what an earlier run of the app stored. Does nothing once that has worked.
  public func load() {
    guard !isLoaded else { return }
    do {
      refreshToken = try secrets.read(.refreshToken)
      let stored = try secrets.read(.folder)
      isLoaded = true
      folder = try stored.map {
        try JSONDecoder().decode(ChosenCloudFolder.self, from: Data($0.utf8))
      }
    } catch {
      Log.failure("reading the sign-in", error)
    }
  }

  /// Let the user sign in. Returns `false` if they turned back.
  public func signIn(in browser: any SignInBrowser) async throws -> Bool {
    let visit = SignInVisit(pkce: browser.makePKCE())
    guard let page = visit.page else { throw SignInError(reason: "bad address") }
    guard let answer = try await browser.open(page, callbackScheme: OneDrive.callbackScheme),
      let code = try visit.code(from: answer)
    else { return false }

    let new: Tokens
    do {
      new = try await tokens.exchange(code: code, pkce: visit.pkce)
    } catch {
      throw SignInError(reason: error.message)
    }
    guard new.refresh != nil else { throw SignInError(reason: "Microsoft sent no token") }
    beginSession()
    try keep(new)
    return true
  }

  /// Forget the account. The folder goes too, because the next sign-in may be to another account. What
  /// the browser knows about the account stays there.
  public func signOut() {
    beginSession()
    refreshToken = nil
    folder = nil
    for secret in [Secret.refreshToken, .folder] {
      do {
        try secrets.delete(secret)
      } catch {
        Log.failure("signing out", error)
      }
    }
  }

  /// Does nothing when nobody is signed in any more: the folder belongs to the account that was.
  public func choose(_ folder: ChosenCloudFolder) throws {
    guard isSignedIn else { return }
    self.folder = folder
    let json = try JSONEncoder().encode(folder)
    try secrets.write(String(decoding: json, as: UTF8.self), for: .folder)
  }

  /// Do `work` in the cloud, and once more with a new access token if the cloud refused the old one. If
  /// that is no use either, the account signs out by itself.
  func withAccess<Result>(_ work: () async throws -> Result) async throws -> Result {
    do {
      return try await work()
    } catch CloudError.SignInRequired {
      rejectAccessToken()
      return try await work()
    }
  }

  /// Ask for a new access token next time, because OneDrive refused this one.
  func rejectAccessToken() {
    access = nil
  }

  private func beginSession() {
    session += 1
    refreshing = nil
    rejectAccessToken()
  }

  private func keep(_ tokens: Tokens) throws {
    access = (tokens.access, now().addingTimeInterval(tokens.lifetime))
    guard let refresh = tokens.refresh else { return }
    refreshToken = refresh
    try secrets.write(refresh, for: .refreshToken)
  }
}

/// Rust asks for a token before every request.
extension OneDriveAccount: AccessTokens {
  /// A token that is valid now, or `nil` when the user has to sign in. Throws when there is none for now,
  /// such as without a connection.
  public func accessToken() async throws -> String? {
    if let access, now() < access.expires.addingTimeInterval(-Self.margin) { return access.token }
    guard let refreshToken else { return nil }
    if let refreshing { return try await refreshing.value }
    // Known before the task starts, since the user may sign out until then.
    let refresh = Task { [session] in try await self.refresh(with: refreshToken, in: session) }
    refreshing = refresh
    return try await refresh.value
  }

  private func refresh(with token: String, in session: Int) async throws -> String? {
    defer { if session == self.session { refreshing = nil } }
    let new: Tokens
    do {
      new = try await tokens.refresh(token)
    } catch {
      guard session == self.session else { return nil }
      switch error {
      case .signInRequired:
        signOut()
        return nil
      case .unavailable(let message):
        throw AccessTokenError.Unavailable(message: message)
      }
    }
    guard session == self.session else { return nil }
    do {
      try keep(new)
    } catch {
      // The older refresh token, which is still stored, stays valid for a while.
      Log.failure("storing the sign-in", error)
    }
    return new.access
  }
}
