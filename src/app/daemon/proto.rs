//! Tiny framed protocol multiplexing stdin/stdout/stderr/exit over one socket.
//!
//! Each frame is `[u8 channel][u32 BE length][payload]`. The client opens with a
//! `HEADER` frame (JSON `{argv}`), then streams `STDIN`/`STDIN_EOF`; the daemon
//! streams `STDOUT`/`STDERR` and finishes with a single `EXIT` frame (4-byte BE
//! exit code).

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Upper bound on a single frame's payload. Frames carry argv and stdio chunks,
/// which are small; the cap stops a malformed length prefix from triggering a huge
/// allocation in `read_frame`.
const MAX_FRAME_LEN: u32 = 64 * 1024 * 1024;

// Client → daemon.
pub const C_HEADER: u8 = 0x01;
pub const C_STDIN: u8 = 0x02;
pub const C_STDIN_EOF: u8 = 0x03;
// Daemon → client.
pub const C_STDOUT: u8 = 0x11;
pub const C_STDERR: u8 = 0x12;
pub const C_EXIT: u8 = 0x13;
// steamclient.so → daemon.
pub const C_SW_HELLO: u8 = 0x21;
pub const C_SW_REQUEST: u8 = 0x22;
// Windows DLL → daemon TCP.
pub const C_SW_TOKEN: u8 = 0x24;
// Launcher → daemon socket.
pub const C_SW_LEASE: u8 = 0x25;
// Daemon → steamclient.so.
pub const C_SW_WELCOME: u8 = 0x31;
pub const C_SW_RESPONSE: u8 = 0x32;
pub const C_SW_PUSH: u8 = 0x33;
// Daemon → launcher.
pub const C_SW_LEASE_GRANT: u8 = 0x35;

/// Write one frame and flush.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    channel: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "frame payload exceeds u32",
        )
    })?;
    w.write_u8(channel).await?;
    w.write_u32(len).await?;
    if !payload.is_empty() {
        w.write_all(payload).await?;
    }
    w.flush().await?;
    Ok(())
}

/// Read one frame. Returns `Ok(None)` on a clean EOF (peer closed the stream).
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let channel = match r.read_u8().await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = r.read_u32().await?;
    if len > MAX_FRAME_LEN {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame length exceeds maximum",
        ));
    }
    let len = len as usize;
    let mut buf = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut buf).await?;
    }
    Ok(Some((channel, buf)))
}

/// Write half shared between writers.
pub type SharedWriter<W> = std::sync::Arc<tokio::sync::Mutex<W>>;

/// Split; share the write half.
pub fn split_shared<S>(
    stream: S,
) -> (
    tokio::io::ReadHalf<S>,
    SharedWriter<tokio::io::WriteHalf<S>>,
)
where
    S: AsyncRead + AsyncWrite,
{
    let (reader, writer) = tokio::io::split(stream);
    (reader, std::sync::Arc::new(tokio::sync::Mutex::new(writer)))
}

/// Lock writer; send one frame.
pub async fn send_frame<W: AsyncWrite + Unpin>(
    writer: &SharedWriter<W>,
    channel: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut w = writer.lock().await;
    write_frame(&mut *w, channel, payload).await
}
