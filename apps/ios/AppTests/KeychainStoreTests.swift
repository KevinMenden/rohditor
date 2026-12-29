import Foundation
import RohditorKit
import Security
import Testing

@testable import Rohditor

/// The real Keychain, under a name that the app doesn't use.
@Suite(.serialized)
struct KeychainStoreTests {
  private let store = KeychainStore(service: "rohditor-tests")

  init() throws {
    for secret in Secret.allCases { try store.delete(secret) }
  }

  @Test func keepsWhatWasWrittenLast() throws {
    #expect(try store.read(.refreshToken) == nil)
    try store.write("first", for: .refreshToken)
    try store.write("second", for: .refreshToken)
    try store.write("folder", for: .folder)
    #expect(try store.read(.refreshToken) == "second")

    try store.delete(.refreshToken)
    #expect(try store.read(.refreshToken) == nil)
    #expect(try store.read(.folder) == "folder")
  }

  @Test func readsAndReplacesWhatTheFlutterAppWrote() throws {
    let item: [CFString: Any] = [
      kSecClass: kSecClassGenericPassword,
      kSecAttrService: store.service,
      kSecAttrAccount: "onedrive_refresh_token",
      kSecAttrSynchronizable: false,
      kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlock,
      kSecValueData: Data("from Flutter".utf8),
    ]
    #expect(SecItemAdd(item as CFDictionary, nil) == errSecSuccess)
    #expect(try store.read(.refreshToken) == "from Flutter")

    try store.write("from Swift", for: .refreshToken)
    #expect(try store.read(.refreshToken) == "from Swift")
  }
}
