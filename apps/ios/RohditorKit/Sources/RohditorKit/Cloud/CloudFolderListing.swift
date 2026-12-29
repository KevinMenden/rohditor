import Observation
import RohditorPhone

/// The subfolders of one folder in OneDrive, for choosing the one with the photos.
@MainActor
@Observable
public final class CloudFolderListing {
  public enum State: Equatable {
    case loading
    case loaded(CloudFolderContents)
    /// With the reason, as text to show.
    case failed(String)
  }

  /// Lists the folder with this id, or the top folder without one. It blocks.
  public typealias List = @Sendable (String?, any AccessTokens) throws -> CloudFolderContents

  public private(set) var state = State.loading
  private let folder: CloudFolder?
  private let account: OneDriveAccount
  private let list: List

  /// Without a `folder` it is about the top one.
  public init(
    folder: CloudFolder?,
    account: OneDriveAccount,
    list: @escaping List = { try listCloudFolder(id: $0, accessTokens: $1) }
  ) {
    self.folder = folder
    self.account = account
    self.list = list
  }

  public func load() async {
    state = .loading
    let (id, account, list) = (folder?.id, account, list)
    do {
      let contents = try await account.withAccess {
        try await RustQueue.run { try list(id, account) }
      }
      state = .loaded(contents)
    } catch {
      state = .failed(account.isSignedIn ? errorText(error) : "You need to sign in again.")
    }
  }
}
