import AuthenticationServices
import RohditorKit
import SwiftUI

/// The button for the sign-in, and why it failed.
struct SignInSection: View {
  /// Called when the user has signed in.
  let signedIn: () -> Void

  @Environment(OneDriveAccount.self) private var account
  @Environment(\.webAuthenticationSession) private var session
  @State private var isSigningIn = false
  @State private var error: String?

  var body: some View {
    Section {
      VStack(spacing: 16) {
        Text(
          """
          Sign in to your personal Microsoft account and choose the folder that holds your photos. \
          Your edits are synced with it while the app is open, and now and then while it is not.
          """
        )
        .foregroundStyle(Look.secondaryText)
        .frame(maxWidth: .infinity, alignment: .leading)
        Button {
          Task { await signIn() }
        } label: {
          Text("Sign In").frame(maxWidth: .infinity)
        }
        .mainAction()
        .disabled(isSigningIn)
      }
      .padding(.vertical, 8)
    } footer: {
      if let error { Text(error).foregroundStyle(.red) }
    }
  }

  private func signIn() async {
    isSigningIn = true
    error = nil
    defer { isSigningIn = false }
    do {
      if try await account.signIn(in: WebSignIn(session: session)) { signedIn() }
    } catch {
      self.error = errorText(error)
    }
  }
}
