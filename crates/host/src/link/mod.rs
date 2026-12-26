//! How the host's processes talk. Main is in the middle: it has one link each to the
//! network process, the session agent and the user helper.
//!
//! Each link is two one-way pipes, because reading and writing one two-way pipe at the same time
//! blocks. Both calls here wait, so give each direction its own thread.

pub mod messages;
#[cfg(windows)]
pub mod pipes;

use std::io::{self, ErrorKind, Read, Write};
use std::marker::PhantomData;

use wr_connect_protocol::framing::{Error, Message, decode, encode};

/// The writing end of one direction.
pub struct Sender<W, M> {
    output: W,
    message: PhantomData<fn(M)>,
}

impl<W: Write, M: Message> Sender<W, M> {
    pub fn new(output: W) -> Self {
        Self {
            output,
            message: PhantomData,
        }
    }

    /// Waits until the pipe has taken the whole message. After an error the link is over.
    pub fn send(&mut self, message: &M) -> io::Result<()> {
        self.output.write_all(&encode(message).map_err(invalid)?)?;
        self.output.flush()
    }
}

/// The reading end of one direction.
pub struct Receiver<R, M> {
    input: R,
    /// Kept between messages, so that each video frame does not need new memory.
    body: Vec<u8>,
    message: PhantomData<fn() -> M>,
}

impl<R: Read, M: Message> Receiver<R, M> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            body: Vec::new(),
            message: PhantomData,
        }
    }

    /// Waits for the next message. `None` means the other side closed the pipe or ended. After an
    /// error the link is over, because nobody can tell where the next message starts.
    pub fn next_message(&mut self) -> io::Result<Option<M>> {
        let mut length = [0; 4];
        let first = loop {
            match self.input.read(&mut length) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                result => break result?,
            }
        };
        if first == 0 {
            return Ok(None);
        }
        self.input.read_exact(&mut length[first..]).map_err(cut)?;
        let length = u32::from_be_bytes(length) as usize;
        // Checked before any room is made for the message.
        if length > M::LIMIT {
            return Err(invalid(Error::TooLong));
        }
        if self.body.len() < length {
            self.body.resize(length, 0);
        }
        let body = &mut self.body[..length];
        self.input.read_exact(body).map_err(cut)?;
        decode(body).map(Some).map_err(invalid)
    }
}

fn invalid(error: Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

fn cut(error: io::Error) -> io::Error {
    match error.kind() {
        ErrorKind::UnexpectedEof => invalid(Error::CutOff),
        _ => error,
    }
}

/// One direction inside this process, for testing a role without starting it.
pub fn pair<M: Message>() -> io::Result<(Sender<io::PipeWriter, M>, Receiver<io::PipeReader, M>)> {
    let (reader, writer) = io::pipe()?;
    Ok((Sender::new(writer), Receiver::new(reader)))
}
