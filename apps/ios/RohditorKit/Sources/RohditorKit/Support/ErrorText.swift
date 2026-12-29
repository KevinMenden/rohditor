import Foundation
import RohditorPhone

/// What to tell the user about `error`.
public func errorText(_ error: any Error) -> String {
  switch error {
  case PhoneError.Failed(let message): message
  case CloudError.SignInRequired(let message): message
  case CloudError.Failed(let message): message
  case AccessTokenError.Unavailable(let message): message
  default: error.localizedDescription
  }
}
