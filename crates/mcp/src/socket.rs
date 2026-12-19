//! Local socket transport for the live MCP server: Unix domain sockets on Unix and
//! named pipes on Windows, plus stdio forwarding for `rohditor-cli mcp`.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use rmcp::ServiceExt as _;
use tokio::sync::watch;

use crate::host::PhotoHost;
use crate::server::PhotoServer;

/// Brief pause before retrying `accept` after a transient error (e.g. `EMFILE`, `ECONNABORTED`).
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Outcome of forwarding `rohditor-cli mcp`'s stdio to a running desktop app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardOutcome {
    /// Connected to the running app and forwarded until EOF.
    Served,
    /// No running app could be connected to at the socket path.
    NotRunning,
}

/// Runs [`PhotoServer`] on a local per-user socket until dropped.
pub struct SocketServer {
    #[cfg(unix)]
    path: PathBuf,
    shutdown: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl SocketServer {
    /// Start listening on `path` in a background thread, serving each client with `host`.
    pub fn start(path: PathBuf, host: Arc<dyn PhotoHost>) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("rohditor-mcp-socket")
            .build()?;
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        #[cfg(unix)]
        let listener = {
            let _guard = runtime.enter();
            bind_unix_listener(&path)?
        };

        #[cfg(windows)]
        let first_pipe = {
            let _guard = runtime.enter();
            bind_windows_pipe(&path, true)?
        };

        let server_path = path.clone();
        let thread = std::thread::Builder::new()
            .name("rohditor-mcp-socket-accept".to_owned())
            .spawn(move || {
                runtime.block_on(async move {
                    #[cfg(unix)]
                    serve_unix(listener, host, shutdown_rx).await;
                    #[cfg(windows)]
                    serve_windows(&server_path, first_pipe, host, shutdown_rx).await;
                    let _ = &server_path;
                });
                // Do not wait for in-flight blocking tool calls: on the desktop app, `Drop` runs
                // on the main thread, which is the only thread that can reply to those calls.
                runtime.shutdown_background();
            })?;

        Ok(Self {
            #[cfg(unix)]
            path,
            shutdown: shutdown_tx,
            thread: Some(thread),
        })
    }
}

impl Drop for SocketServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Forward this process's stdin/stdout to a running [`SocketServer`] at `path`.
pub fn forward_stdio_to_socket(path: &Path) -> io::Result<ForwardOutcome> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(forward_async(path));
    // `tokio::io::stdin()` reads on a blocking thread; dropping the runtime normally would wait
    // for that read even after the app closed the socket.
    runtime.shutdown_background();
    result
}

/// Copy `input` to `stream` and `stream` to `output` until the app closes the connection.
///
/// When `input` ends first (a one-shot client that sends its requests and closes stdin), the
/// write half of `stream` is shut down but the responses still in flight are copied to `output`
/// until the app closes its side. When the app closes first, this returns without waiting for
/// `input`: a stdin read cannot be cancelled and would otherwise keep the process alive.
pub(crate) async fn forward_streams<S, I, O>(
    stream: S,
    mut input: I,
    mut output: O,
) -> io::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite,
    I: tokio::io::AsyncRead + Unpin,
    O: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt as _;

    let (mut reader, mut writer) = tokio::io::split(stream);
    let to_server = async {
        tokio::io::copy(&mut input, &mut writer).await?;
        writer.shutdown().await
    };
    let to_client = tokio::io::copy(&mut reader, &mut output);
    tokio::pin!(to_server, to_client);
    tokio::select! {
        sent = &mut to_server => {
            sent?;
            to_client.await?;
        }
        received = &mut to_client => {
            received?;
        }
    }
    Ok(())
}

/// Wait briefly after a transient accept error, returning `false` if shutdown was signalled.
async fn retry_delay(shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        changed = shutdown.changed() => !(changed.is_err() || *shutdown.borrow()),
        () = tokio::time::sleep(ACCEPT_RETRY_DELAY) => !*shutdown.borrow(),
    }
}

#[cfg(unix)]
fn bind_unix_listener(path: &Path) -> io::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        // Only remove a stale socket file; never clobber a live instance.
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "{} is already served by another Rohditor instance",
                        path.display()
                    ),
                ));
            }
            // A socket file nobody listens on is stale. Any other error (a full backlog,
            // permissions) may still be a live instance, so it is not ours to remove.
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                let _ = std::fs::remove_file(path);
            }
            Err(error) => return Err(error),
        }
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(unix)]
async fn serve_unix(
    listener: tokio::net::UnixListener,
    host: Arc<dyn PhotoHost>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let host = Arc::clone(&host);
                        let mut client_shutdown = shutdown.clone();
                        tokio::spawn(async move {
                            match PhotoServer::new(host).serve(stream).await {
                                Ok(service) => {
                                    let cancel = service.cancellation_token();
                                    tokio::select! {
                                        result = service.waiting() => {
                                            if let Err(error) = result {
                                                tracing::debug!(%error, "MCP socket client ended");
                                            }
                                        }
                                        _ = client_shutdown.changed() => {
                                            cancel.cancel();
                                        }
                                    }
                                }
                                Err(error) => {
                                    tracing::debug!(%error, "MCP socket handshake failed");
                                }
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "MCP socket accept failed; retrying");
                        if !retry_delay(&mut shutdown).await {
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
async fn forward_async(path: &Path) -> io::Result<ForwardOutcome> {
    // Any connect failure means no usable app: nothing has touched stdin yet, so the caller can
    // still fall back to the headless host. Errors after this point are returned as errors.
    let Ok(stream) = tokio::net::UnixStream::connect(path).await else {
        return Ok(ForwardOutcome::NotRunning);
    };
    forward_streams(stream, tokio::io::stdin(), tokio::io::stdout()).await?;
    Ok(ForwardOutcome::Served)
}

#[cfg(windows)]
fn bind_windows_pipe(
    path: &Path,
    first: bool,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .create(path)
}

#[cfg(windows)]
async fn serve_windows(
    path: &Path,
    mut pipe: tokio::net::windows::named_pipe::NamedPipeServer,
    host: Arc<dyn PhotoHost>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            connected = pipe.connect() => {
                match connected {
                    Ok(()) => {
                        let connected_pipe = pipe;
                        pipe = match bind_windows_pipe(path, false) {
                            Ok(next) => next,
                            Err(error) => {
                                tracing::warn!(%error, "MCP named pipe rebind failed");
                                break;
                            }
                        };
                        let host = Arc::clone(&host);
                        let mut client_shutdown = shutdown.clone();
                        tokio::spawn(async move {
                            match PhotoServer::new(host).serve(connected_pipe).await {
                                Ok(service) => {
                                    let cancel = service.cancellation_token();
                                    tokio::select! {
                                        result = service.waiting() => {
                                            if let Err(error) = result {
                                                tracing::debug!(%error, "MCP named pipe client ended");
                                            }
                                        }
                                        _ = client_shutdown.changed() => {
                                            cancel.cancel();
                                        }
                                    }
                                }
                                Err(error) => {
                                    tracing::debug!(%error, "MCP named pipe handshake failed");
                                }
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, "MCP named pipe connect failed; retrying");
                        if !retry_delay(&mut shutdown).await {
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
async fn forward_async(path: &Path) -> io::Result<ForwardOutcome> {
    // Any connect failure means no usable app: nothing has touched stdin yet, so the caller can
    // still fall back to the headless host. Errors after this point are returned as errors.
    let Ok(client) = tokio::net::windows::named_pipe::ClientOptions::new().open(path) else {
        return Ok(ForwardOutcome::NotRunning);
    };
    forward_streams(client, tokio::io::stdin(), tokio::io::stdout()).await?;
    Ok(ForwardOutcome::Served)
}
