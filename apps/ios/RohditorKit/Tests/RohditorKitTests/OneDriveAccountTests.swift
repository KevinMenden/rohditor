import Foundation
import RohditorPhone
import Testing

@testable import RohditorKit

@MainActor
struct OneDriveAccountTests {
  private static let photos = ChosenCloudFolder(id: "42", name: "OneDrive/Photos")

  /// What the Flutter app stored.
  private static let stored: [Secret: String] = [
    .refreshToken: "refresh-1", .folder: #"{"id":"42","name":"OneDrive/Photos"}"#,
  ]

  private func account(
    _ secrets: FakeSecrets = FakeSecrets(stored),
    http: FakeHTTP = FakeHTTP(),
    now: @escaping () -> Date = { Date() }
  ) -> OneDriveAccount {
    let account = OneDriveAccount(secrets: secrets, http: http, now: now)
    account.load()
    return account
  }

  /// Answers the sign-in page with the state it was opened with, unless the test has another one.
  private struct Browser: SignInBrowser {
    var answer: String? = "code=secret-code"
    var state: String?

    func makePKCE() -> PKCE { PKCE(verifier: "verifier", challenge: "challenge") }

    func open(_ page: URL, callbackScheme: String) async throws -> URL? {
      let items = URLComponents(url: page, resolvingAgainstBaseURL: false)?.queryItems ?? []
      let query = Dictionary(uniqueKeysWithValues: items.map { ($0.name, $0.value ?? "") })
      #expect(query["code_challenge"] == "challenge")
      #expect(query["code_challenge_method"] == "S256")
      #expect(query["redirect_uri"] == "io.github.kevinmenden.rohditor://auth/")
      #expect(callbackScheme == "io.github.kevinmenden.rohditor")
      guard let answer else { return nil }
      let state = state ?? query["state"] ?? ""
      return URL(string: "\(callbackScheme)://auth/?\(answer)&state=\(state)")
    }
  }

  @Test func whatTheFlutterAppStoredIsStillThere() {
    let account = account()
    #expect(account.isLoaded && account.isSignedIn)
    #expect(account.folder == Self.photos)
  }

  @Test func aLockedPhoneIsNotASignOut() {
    let secrets = FakeSecrets(Self.stored)
    secrets.isLocked = true
    let account = account(secrets)
    #expect(!account.isLoaded)
    secrets.isLocked = false
    account.load()
    #expect(account.isLoaded && account.folder == Self.photos)
  }

  @Test func aSignInExchangesTheCodeAndOutlastsTheApp() async throws {
    let secrets = FakeSecrets()
    let http = FakeHTTP([FakeHTTP.tokens("access", refresh: "refresh")])
    let account = account(secrets, http: http)
    #expect(try await account.signIn(in: Browser()))
    #expect(account.isSignedIn && account.folder == nil)
    #expect(http.forms.count == 1)
    let form = try #require(http.forms.first)
    #expect(form.contains("grant_type=authorization_code&code=secret-code&code_verifier=verifier"))
    #expect(form.contains("redirect_uri=io.github.kevinmenden.rohditor%3A%2F%2Fauth%2F"))
    #expect(try await account.accessToken() == "access")
    #expect(self.account(secrets).isSignedIn)
  }

  @Test func turningBackIsNoError() async throws {
    let account = account(FakeSecrets())
    #expect(try await !account.signIn(in: Browser(answer: nil)))
    #expect(try await !account.signIn(in: Browser(answer: "error=access_denied")))
    #expect(!account.isSignedIn)
  }

  @Test func anAnswerToAnotherSignInIsRefused() async {
    let http = FakeHTTP([FakeHTTP.tokens("access", refresh: "refresh")])
    let account = account(FakeSecrets(), http: http)
    await #expect(throws: SignInError.self) {
      try await account.signIn(in: Browser(state: "of somebody else"))
    }
    #expect(http.forms.isEmpty && !account.isSignedIn)
  }

  @Test func aTokenIsKeptUntilShortlyBeforeItExpires() async throws {
    var time = Date(timeIntervalSince1970: 0)
    let http = FakeHTTP([FakeHTTP.tokens("one", refresh: "refresh-2"), FakeHTTP.tokens("two")])
    let secrets = FakeSecrets(Self.stored)
    let account = account(secrets, http: http, now: { time })
    #expect(try await account.accessToken() == "one")
    #expect(secrets[.refreshToken] == "refresh-2")
    time += 3600 - 301
    #expect(try await account.accessToken() == "one")
    time += 2
    #expect(try await account.accessToken() == "two")
    #expect(http.forms.last?.hasSuffix("refresh_token=refresh-2") == true)
    #expect(secrets[.refreshToken] == "refresh-2", "none came with the second answer")
  }

  @Test func allWhoNeedATokenWaitForTheSameOne() async throws {
    let http = FakeHTTP([FakeHTTP.tokens("one"), FakeHTTP.tokens("two")])
    let account = account(http: http)
    async let first = account.accessToken()
    async let second = account.accessToken()
    #expect(try await [first, second] == ["one", "one"])
    #expect(http.forms.count == 1)
  }

  @Test func aRefusedRefreshTokenSignsOut() async throws {
    let secrets = FakeSecrets(Self.stored)
    let account = account(secrets, http: FakeHTTP([FakeHTTP.failure("invalid_grant")]))
    #expect(try await account.accessToken() == nil)
    #expect(!account.isSignedIn && account.folder == nil)
    #expect(secrets[.refreshToken] == nil && secrets[.folder] == nil)
  }

  @Test(arguments: [nil, FakeHTTP.failure("temporarily_unavailable"), (502, "<html>")])
  func anyOtherFailureKeepsTheSignIn(answer: (status: Int, body: String)?) async throws {
    let http = FakeHTTP([answer, FakeHTTP.tokens("later")])
    let account = account(http: http)
    await #expect(throws: AccessTokenError.self) { try await account.accessToken() }
    #expect(account.isSignedIn && account.folder == Self.photos)
    #expect(try await account.accessToken() == "later")
  }

  @Test func aRefreshFromBeforeASignOutIsForgotten() async throws {
    let secrets = FakeSecrets(Self.stored)
    let account = account(secrets, http: FakeHTTP([FakeHTTP.tokens("one", refresh: "refresh-2")]))
    let token = Task { try await account.accessToken() }
    await Task.yield()
    account.signOut()
    #expect(try await token.value == nil)
    #expect(!account.isSignedIn && secrets[.refreshToken] == nil)
  }

  @Test func aFolderIsOnlyChosenWhileSignedIn() throws {
    let secrets = FakeSecrets(Self.stored)
    let account = account(secrets)
    let other = ChosenCloudFolder(id: "7", name: "OneDrive")
    try account.choose(other)
    #expect(self.account(secrets).folder == other)
    account.signOut()
    try account.choose(other)
    #expect(account.folder == nil && secrets[.folder] == nil)
  }
}
