import Foundation
import RohditorKit
import Security

/// Keeps secrets in the Keychain, under the names that `flutter_secure_storage` gave them.
nonisolated struct KeychainStore: SecretStore {
  struct Failure: LocalizedError {
    let status: OSStatus

    var errorDescription: String? {
      SecCopyErrorMessageString(status, nil) as String? ?? "Keychain error \(status)"
    }
  }

  var service = "flutter_secure_storage_service"

  func read(_ secret: Secret) throws -> String? {
    var query = query(secret)
    query[kSecReturnData] = true
    var found: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &found)
    if status == errSecItemNotFound { return nil }
    guard status == errSecSuccess, let data = found as? Data else { throw Failure(status: status) }
    return String(decoding: data, as: UTF8.self)
  }

  func write(_ value: String, for secret: Secret) throws {
    let attributes: [CFString: Any] = [
      kSecValueData: Data(value.utf8),
      // A sync in the background needs it while the phone is locked.
      kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlock,
    ]
    let query = query(secret)
    var status = SecItemUpdate(query as CFDictionary, attributes as CFDictionary)
    if status == errSecItemNotFound {
      let item = query.merging(attributes) { _, new in new }
      status = SecItemAdd(item as CFDictionary, nil)
    }
    guard status == errSecSuccess else { throw Failure(status: status) }
  }

  func delete(_ secret: Secret) throws {
    let status = SecItemDelete(query(secret) as CFDictionary)
    guard status == errSecSuccess || status == errSecItemNotFound else {
      throw Failure(status: status)
    }
  }

  private func query(_ secret: Secret) -> [CFString: Any] {
    [
      kSecClass: kSecClassGenericPassword,
      kSecAttrService: service,
      kSecAttrAccount: secret.rawValue,
    ]
  }
}
