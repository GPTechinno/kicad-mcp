//! The client side of NNG's request/reply protocol (REQ0) over its IPC transport, on a Unix
//! socket, which is how KiCad serves its API.
//!
//! A connection starts with an 8-byte header each way: `\0SP\0`, the protocol (REQ0 is 0x30, its
//! peer REP0 0x31, big-endian), two reserved bytes. Each message is then a type byte (1), its
//! length (64-bit big-endian) and its body. A request's body starts with its 32-bit ID, high bit
//! set, which the reply repeats.

use std::path::Path;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const REQ0: u16 = 0x30;
const REP0: u16 = 0x31;
/// The largest reply taken.
const MAX_MESSAGE: u64 = 256 << 20;

pub struct Req {
    stream: UnixStream,
    next_id: u32,
}

impl Req {
    /// Connects to `address`: `ipc:///path`, or a path.
    pub async fn connect(address: &str) -> Result<Self> {
        let path = address.strip_prefix("ipc://").unwrap_or(address);
        let mut stream = UnixStream::connect(Path::new(path))
            .await
            .with_context(|| format!("connecting to {path}"))?;
        let mut header = [0, b'S', b'P', 0, 0, 0, 0, 0];
        header[4..6].copy_from_slice(&REQ0.to_be_bytes());
        stream.write_all(&header).await?;
        let mut theirs = [0; 8];
        stream.read_exact(&mut theirs).await.context("handshake")?;
        if theirs[..4] != *b"\0SP\0" {
            bail!("not an NNG socket: {theirs:02x?}");
        }
        let protocol = u16::from_be_bytes([theirs[4], theirs[5]]);
        if protocol != REP0 {
            bail!("the socket speaks protocol {protocol:#x}, not REP0");
        }
        Ok(Self {
            stream,
            // any start will do; the high bit marks the last word of the header
            next_id: std::process::id() & 0x7fff_ffff,
        })
    }

    /// Sends `body` as a request and returns the body of its reply.
    pub async fn request(&mut self, body: &[u8]) -> Result<Vec<u8>> {
        let id = (self.next_id | 0x8000_0000).to_be_bytes();
        self.next_id = self.next_id.wrapping_add(1) & 0x7fff_ffff;
        let mut frame = Vec::with_capacity(13 + body.len());
        frame.push(1);
        frame.extend_from_slice(&((4 + body.len()) as u64).to_be_bytes());
        frame.extend_from_slice(&id);
        frame.extend_from_slice(body);
        self.stream.write_all(&frame).await?;
        loop {
            let mut head = [0; 9];
            self.stream.read_exact(&mut head).await?;
            let len = u64::from_be_bytes(head[1..].try_into().expect("8 bytes"));
            if !(4..=MAX_MESSAGE).contains(&len) {
                bail!("a reply of {len} bytes");
            }
            let mut message = vec![0; len as usize];
            self.stream.read_exact(&mut message).await?;
            // a late reply to an earlier request is dropped
            if message[..4] == id {
                message.drain(..4);
                return Ok(message);
            }
        }
    }
}
