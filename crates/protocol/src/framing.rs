//! Puts messages on a stream and takes them off again, with a length limit for each stream.
//!
//! Each message is a big-endian u32 length and then that many bytes of postcard. Every stream has
//! its own message type, so reading and writing go by the type and a message cannot be sent on
//! the wrong stream.

use std::fmt;
use std::marker::PhantomData;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// What one stream carries, in one direction.
pub trait Message: Serialize + DeserializeOwned {
    /// The longest message the stream takes, not counting the length in front of it.
    const LIMIT: usize;

    /// Whether every value is in its range.
    fn check(&self) -> Result<(), Error>;
}

/// Why a message was refused. It never holds any of the message, which may be keystrokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooLong,
    Malformed,
    LeftOver,
    OutOfRange,
    CutOff,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLong => "a message is longer than its stream allows",
            Self::Malformed => "a message could not be read",
            Self::LeftOver => "a message has extra bytes at its end",
            Self::OutOfRange => "a message has a value out of range",
            Self::CutOff => "the stream ended in the middle of a message",
        })
    }
}

impl std::error::Error for Error {}

/// The bytes to write to the stream for one message, its length included.
pub fn encode<M: Message>(message: &M) -> Result<Vec<u8>, Error> {
    message.check()?;
    let body = postcard::to_allocvec(message).map_err(|_| Error::Malformed)?;
    if body.len() > M::LIMIT {
        return Err(Error::TooLong);
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Reads one message from its bytes, without the length in front.
pub fn decode<M: Message>(body: &[u8]) -> Result<M, Error> {
    if body.len() > M::LIMIT {
        return Err(Error::TooLong);
    }
    let (message, rest) = postcard::take_from_bytes::<M>(body).map_err(|_| Error::Malformed)?;
    if !rest.is_empty() {
        return Err(Error::LeftOver);
    }
    message.check()?;
    Ok(message)
}

/// Puts a stream's messages back together from bytes in pieces of any size.
///
/// It holds at most one unfinished message. After an error the stream cannot be trusted, so every
/// later call gives the same error and the connection should be closed.
pub struct Reader<M> {
    /// The unfinished message, its length included.
    held: Vec<u8>,
    failed: Option<Error>,
    message: PhantomData<fn() -> M>,
}

impl<M: Message> Default for Reader<M> {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            failed: None,
            message: PhantomData,
        }
    }
}

impl<M: Message> Reader<M> {
    /// Takes bytes from the front of `input` until one message is complete. Call it again until it
    /// returns `None`, which means all of `input` has been taken.
    pub fn read(&mut self, input: &mut &[u8]) -> Result<Option<M>, Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let result = self.take(input);
        if let Err(error) = result {
            self.failed = Some(error);
        }
        result
    }

    /// Call when the stream ends, to find out whether it ended between messages.
    pub fn finish(&self) -> Result<(), Error> {
        match self.failed {
            Some(error) => Err(error),
            None if self.held.is_empty() => Ok(()),
            None => Err(Error::CutOff),
        }
    }

    fn take(&mut self, input: &mut &[u8]) -> Result<Option<M>, Error> {
        if !self.fill(4, input) {
            return Ok(None);
        }
        let length = u32::from_be_bytes([self.held[0], self.held[1], self.held[2], self.held[3]]);
        // Checked before any room is made for the message.
        let length = usize::try_from(length).map_err(|_| Error::TooLong)?;
        if length > M::LIMIT {
            return Err(Error::TooLong);
        }
        if !self.fill(4 + length, input) {
            return Ok(None);
        }
        let message = decode(&self.held[4..]);
        self.held.clear();
        message.map(Some)
    }

    /// Moves bytes from `input` until `wanted` are held. False if there are not enough yet.
    fn fill(&mut self, wanted: usize, input: &mut &[u8]) -> bool {
        let count = wanted.saturating_sub(self.held.len()).min(input.len());
        let (now, later) = input.split_at(count);
        self.held
            .reserve_exact(wanted.saturating_sub(self.held.len()));
        self.held.extend_from_slice(now);
        *input = later;
        self.held.len() >= wanted
    }
}
