/// Keeps small texts encrypted, also when the app is closed.
///
/// The names are those that the Flutter app used, so that nobody has to sign in again.
public protocol SecretStore: Sendable {
  /// `nil` if there is none. Throws while the phone is locked after a restart.
  func read(_ secret: Secret) throws -> String?
  func write(_ value: String, for secret: Secret) throws
  func delete(_ secret: Secret) throws
}

public enum Secret: String, CaseIterable, Sendable {
  case refreshToken = "onedrive_refresh_token"
  /// The ``ChosenCloudFolder`` as JSON.
  case folder = "onedrive_folder"
  /// How much space downloaded smart previews may take.
  case smartPreviewMegabytes = "smart_preview_megabytes"
}
