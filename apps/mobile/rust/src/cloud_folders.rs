//! The folders in the cloud, for the folder picker. The access token comes from Dart, which does
//! the sign-in.

use rohditor_cloud::{ItemId, OneDriveFolders, RemoteFolder, StorageError, TokenProvider};

use crate::api::{CloudError, CloudFolder, CloudFolderContents};

/// Lists `folder`, or the top folder without one.
pub(crate) fn list(
    folder: Option<String>,
    token: TokenProvider,
) -> Result<CloudFolderContents, CloudError> {
    let folders = OneDriveFolders::new(token);
    let id = match folder {
        Some(id) => ItemId(id),
        None => folders.root()?,
    };
    let subfolders = folders.subfolders(&id)?;
    Ok(CloudFolderContents {
        id: id.0,
        subfolders: subfolders.into_iter().map(CloudFolder::from).collect(),
    })
}

/// Makes a provider of `ask_dart`, which gives a token, `None` when the user has to sign in, or an
/// error when there is no new token for now, such as without a connection.
pub(crate) fn token_provider(
    ask_dart: impl Fn() -> anyhow::Result<Option<String>> + Send + Sync + 'static,
) -> TokenProvider {
    Box::new(move || match ask_dart() {
        Ok(Some(token)) => Ok(token),
        Ok(None) => Err(StorageError::SignInRequired),
        // The bridge adds Dart's stack trace, after an empty line.
        Err(error) => {
            let text = error.to_string();
            let message = text.split("\n\n").next().unwrap_or_default();
            Err(StorageError::Unavailable(message.to_owned()))
        }
    })
}

impl From<RemoteFolder> for CloudFolder {
    fn from(folder: RemoteFolder) -> Self {
        Self {
            id: folder.id.0,
            name: folder.name,
        }
    }
}

impl From<StorageError> for CloudError {
    fn from(error: StorageError) -> Self {
        Self {
            sign_in_required: matches!(error, StorageError::SignInRequired),
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The provider is asked before anything is sent, so these need no server.
    fn list_error(ask_dart: fn() -> anyhow::Result<Option<String>>) -> CloudError {
        list(None, token_provider(ask_dart))
            .err()
            .expect("no token")
    }

    #[test]
    fn a_token_reaches_the_provider() {
        let token = token_provider(|| Ok(Some("secret".to_owned())));
        assert_eq!(token().expect("a token"), "secret");
    }

    #[test]
    fn no_token_means_the_user_has_to_sign_in() {
        assert!(list_error(|| Ok(None)).sign_in_required);
    }

    #[test]
    fn a_failed_refresh_is_not_a_lost_sign_in() {
        let error = list_error(|| Err(anyhow::anyhow!("no connection\n\n#0 main")));
        assert!(!error.sign_in_required);
        assert!(
            error.message.ends_with("no connection"),
            "{}",
            error.message
        );
    }
}
