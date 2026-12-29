import Foundation

/// Rohditor's app registration at Microsoft. It has no secret: the sign-in is protected by PKCE.
public enum OneDrive {
  static let clientID = "15af36ed-08f5-4a59-9f56-8c1689bbac84"

  /// Where the browser goes after the sign-in. The registration has it too, with the slash that
  /// Microsoft puts at its end.
  static let redirectURL = "io.github.kevinmenden.rohditor://auth/"
  static let callbackScheme = "io.github.kevinmenden.rohditor"

  /// `offline_access` gives the refresh token that keeps the user signed in.
  static let scopes = "Files.ReadWrite offline_access"

  /// `consumers` stands for personal Microsoft accounts, the only ones the registration allows.
  private static let host = "https://login.microsoftonline.com/consumers/oauth2/v2.0"
  static let signInPage = "\(host)/authorize"
  static let tokens = "\(host)/token"
}
