//! The folders in the cloud, for the folder picker. The access token comes from the app, which
//! does the sign-in.

use std::sync::Arc;

use rohditor_cloud::{ItemId, OneDriveFolders, RemoteFolder, StorageError, TokenProvider};

use crate::api::{AccessTokens, CloudError, CloudFolder, CloudFolderContents};
use crate::wait;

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

/// Makes a provider that asks the app, and waits for its answer.
pub(crate) fn token_provider(access_tokens: Arc<dyn AccessTokens>) -> TokenProvider {
    Box::new(move || match wait::wait(access_tokens.access_token()) {
        Some(Ok(Some(token))) => Ok(token),
        Some(Ok(None)) => Err(StorageError::SignInRequired),
        Some(Err(error)) => Err(StorageError::Unavailable(error.to_string())),
        None => Err(StorageError::Unavailable(
            "the app did not answer".to_owned(),
        )),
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
        let message = error.to_string();
        match error {
            StorageError::SignInRequired => Self::SignInRequired { message },
            _ => Self::Failed { message },
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::api::AccessTokenError;

    /// Answers with the token, `None` for a lost sign-in, or a failure with this text.
    struct App(Result<Option<&'static str>, &'static str>);

    #[async_trait]
    impl AccessTokens for App {
        async fn access_token(&self) -> Result<Option<String>, AccessTokenError> {
            match self.0 {
                Ok(token) => Ok(token.map(str::to_owned)),
                Err(message) => Err(AccessTokenError::Unavailable {
                    message: message.to_owned(),
                }),
            }
        }
    }

    // The provider is asked before anything is sent, so these need no server.
    fn list_error(app: App) -> CloudError {
        list(None, token_provider(Arc::new(app)))
            .err()
            .expect("no token")
    }

    #[test]
    fn a_token_reaches_the_provider() {
        let token = token_provider(Arc::new(App(Ok(Some("secret")))));
        assert_eq!(token().expect("a token"), "secret");
    }

    #[test]
    fn no_token_means_the_user_has_to_sign_in() {
        let error = list_error(App(Ok(None)));
        assert!(matches!(error, CloudError::SignInRequired { .. }));
    }

    #[test]
    fn a_failed_refresh_is_not_a_lost_sign_in() {
        let error = list_error(App(Err("no connection")));
        assert!(matches!(error, CloudError::Failed { .. }));
        let message = error.to_string();
        assert!(message.ends_with("no connection"), "{message}");
    }
}
