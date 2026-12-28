//! Serve games that use the stand-in.

use std::path::PathBuf;

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
use tokio::io::{AsyncRead, AsyncWrite};

use super::activity::InflightGuard;
use super::proto::SharedWriter;
use super::{game_tcp, steamworks};
#[cfg(target_os = "linux")]
use super::{proto, transport};

/// Steamworks backend and push router.
type Steamworks = (
    std::sync::Arc<steamworks::DaemonBackend>,
    std::sync::Arc<steamworks::Router>,
);

/// Shared backend; starts the event pump.
fn steamworks_backend() -> &'static Steamworks {
    static SW: std::sync::OnceLock<Steamworks> = std::sync::OnceLock::new();
    SW.get_or_init(|| {
        let backend = std::sync::Arc::new(steamworks::DaemonBackend);
        let router = std::sync::Arc::new(steamworks::Router::default());
        tokio::spawn(steamworks::pump_events(backend.clone(), router.clone()));
        tokio::spawn(super::steamworks_link::pump_queues(backend.clone()));
        (backend, router)
    })
}

/// Serve one admitted game.
pub async fn serve_game<R, W>(
    reader: R,
    writer: SharedWriter<W>,
    hello: &[u8],
    admit: steamworks::Admit,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // Game stays busy while connected.
    let _inflight = InflightGuard::new();
    let (backend, router) = steamworks_backend();
    steamworks::serve(
        reader,
        writer,
        hello,
        admit,
        backend.clone(),
        router.clone(),
    )
    .await
}

/// Router of connected games.
pub(crate) fn steamworks_router() -> std::sync::Arc<steamworks::Router> {
    steamworks_backend().1.clone()
}

/// Serves stand-in games until dropped.
#[derive(Debug)]
pub struct GameHost {
    /// Socket of native Linux games.
    socket: Option<PathBuf>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for GameHost {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        if let Some(socket) = &self.socket {
            let _ = std::fs::remove_file(socket);
        }
    }
}

/// Share one Steam session and serve launched games in this process.
///
/// Games launched with the aureliaworks stand-in need this, or a running
/// `aurelia daemon`. Take clients from [`super::shared_authed_client`]
/// afterwards, so the process logs on once. Call it once, before the first
/// launch, and keep the result while games run.
pub async fn start() -> Result<GameHost> {
    let mut host = GameHost {
        socket: None,
        tasks: Vec::new(),
    };
    // Windows DLLs connect here.
    game_tcp::start().await?;
    crate::launch::stand_in_dll::set_token_issuer(game_tcp::issue_game_token);
    #[cfg(target_os = "linux")]
    {
        // The daemon's socket stays its own.
        let path = transport::host_socket();
        let mut listener = transport::Listener::bind_at(&path)
            .with_context(|| format!("failed to bind {}", path.display()))?;
        crate::launch::steamworks_overlay::set_daemon_socket(path.clone());
        host.socket = Some(path);
        host.tasks.push(tokio::spawn(async move {
            loop {
                match listener.next().await {
                    Ok(stream) => {
                        tokio::spawn(serve_socket(stream));
                    }
                    Err(e) => {
                        tracing::warn!("host: accept error: {e:#}");
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                }
            }
        }));
    }
    host.tasks.push(super::hold_session());
    Ok(host)
}

/// One native game; other clients are refused.
#[cfg(target_os = "linux")]
async fn serve_socket(stream: tokio::net::UnixStream) {
    let pid = transport::peer_pid(&stream);
    let (mut reader, writer) = proto::split_shared(stream);
    let Ok(Some((proto::C_SW_HELLO, hello))) = proto::read_frame(&mut reader).await else {
        return;
    };
    let admit = steamworks::Admit::Peer(pid);
    if let Err(e) = serve_game(reader, writer, &hello, admit).await {
        tracing::warn!("host: game failed: {e:#}");
    }
}
