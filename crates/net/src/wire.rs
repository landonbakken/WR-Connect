//! Messages on QUIC streams. Every error is plain English, and never holds any of a message.

use std::time::Duration;

use quinn::{
    Connection, ConnectionError, ReadExactError, RecvStream, SendStream, TransportErrorCode, VarInt,
};
use tokio::time::timeout;
use wr_connect_protocol::framing::{Error, Message, decode, encode};

/// How long each step of the checks may take, and how long to wait for the other side to close.
pub const STEP: Duration = Duration::from_secs(5);

pub async fn write<M: Message>(stream: &mut SendStream, message: &M) -> Result<(), String> {
    let bytes = encode(message).map_err(broke_rules)?;
    write_bytes(stream, &bytes).await
}

pub async fn write_bytes(stream: &mut SendStream, bytes: &[u8]) -> Result<(), String> {
    stream.write_all(bytes).await.map_err(cut)
}

/// Waits for the next message. The streams stay open for as long as the connection.
pub async fn read<M: Message>(stream: &mut RecvStream) -> Result<M, String> {
    let length = u32::from_be_bytes(read_bytes(stream).await?) as usize;
    // Checked before any room is made for the message.
    if length > M::LIMIT {
        return Err(broke_rules(Error::TooLong));
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.map_err(cut_read)?;
    decode(&body).map_err(broke_rules)
}

pub async fn read_bytes<const N: usize>(stream: &mut RecvStream) -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).await.map_err(cut_read)?;
    Ok(bytes)
}

fn cut_read(error: ReadExactError) -> String {
    match error {
        ReadExactError::FinishedEarly(_) => broke_rules(Error::CutOff),
        ReadExactError::ReadError(error) => cut(error),
    }
}

/// For the errors of a stream. Those of a connection can hold the other side's own text, so they
/// need [`ended`].
pub fn cut(error: impl std::fmt::Display) -> String {
    format!("The connection broke: {error}.")
}

/// Why a connection ended, without anything that the other side wrote. It may be a stranger.
pub fn ended(error: ConnectionError) -> String {
    let code = match error {
        ConnectionError::ApplicationClosed(_) => TransportErrorCode::APPLICATION_ERROR,
        ConnectionError::ConnectionClosed(closed) => closed.error_code,
        ConnectionError::TransportError(error) => error.code,
        ConnectionError::TimedOut => return "The other computer stopped answering.".into(),
        error => return cut(error),
    };
    if code == TransportErrorCode::APPLICATION_ERROR {
        return "The other computer ended the connection.".into();
    }
    cut(format!("{code} (error {})", u64::from(code)))
}

pub fn broke_rules(error: Error) -> String {
    format!("The other computer broke the rules of the connection: {error}.")
}

/// Sends the last message. Closing would drop it if it has not arrived, so the other side does it.
pub async fn last_words(connection: &Connection, stream: &mut SendStream, bytes: &[u8]) {
    if write_bytes(stream, bytes).await.is_ok() && stream.finish().is_ok() {
        let _ = timeout(STEP, connection.closed()).await;
    }
}

/// Closes the connection if it is still open, and says why it ended. `problem` is what the caller
/// noticed first, which may only be a result of the real reason.
pub fn close(connection: &Connection, problem: String) -> String {
    match connection.close_reason() {
        None => {
            connection.close(VarInt::from_u32(1), b"");
            problem
        }
        Some(error) => ended(error),
    }
}
