//! Bitcoin P2P message framing: 24-byte header plus payload.

use bitcoin::hashes::{sha256d, Hash};
use bytes::{Bytes, BytesMut};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Mainnet network magic.
pub const MAINNET_MAGIC: [u8; 4] = [0xf9, 0xbe, 0xb4, 0xd9];
/// Header: magic, command, length, checksum.
pub(crate) const HEADER_LEN: usize = 24;
/// Command field width.
pub(crate) const COMMAND_LEN: usize = 12;
/// Checksum width.
const CHECKSUM_LEN: usize = 4;
/// Core's `MAX_PROTOCOL_MESSAGE_LENGTH`: no legitimate message is larger.
pub(crate) const MAX_PAYLOAD_LEN: usize = 4_000_000;
/// Larger payloads are hashed off the async workers. A block takes tens of milliseconds on a CPU
/// without SHA instructions, and every connection served by that worker would wait for it.
pub(crate) const INLINE_HASH_MAX: usize = 32 * 1024;

/// Framing failure.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FrameError {
    /// Socket error or EOF.
    #[error("p2p read failed: {0}")]
    Io(#[from] io::Error),
    /// Wrong network magic.
    #[error("bad network magic {0:02x?}")]
    BadMagic([u8; 4]),
    /// Declared payload exceeds [`MAX_PAYLOAD_LEN`].
    #[error("payload length {0} exceeds the {MAX_PAYLOAD_LEN} byte limit")]
    Oversized(usize),
    /// Command field is not NUL-padded printable ASCII.
    #[error("malformed command field")]
    BadCommand,
    /// Payload does not match the header checksum.
    #[error("checksum mismatch for command {0:?}")]
    BadChecksum(String),
}

/// One framed message.
#[derive(Debug)]
pub(crate) struct Frame {
    command: [u8; COMMAND_LEN],
    /// Raw payload, checksum verified.
    pub payload: Bytes,
}

impl Frame {
    /// Command name without NUL padding.
    pub fn name(&self) -> &[u8] {
        let end = self
            .command
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(COMMAND_LEN);
        &self.command[..end]
    }
}

/// First four bytes of the double SHA-256 of `payload`.
pub(crate) fn checksum(payload: &[u8]) -> [u8; CHECKSUM_LEN] {
    let digest = sha256d::Hash::hash(payload).to_byte_array();
    let mut out = [0u8; CHECKSUM_LEN];
    out.copy_from_slice(&digest[..CHECKSUM_LEN]);
    out
}

/// [`checksum`] of a received payload, computed where it does not hold up other tasks.
async fn payload_checksum(payload: &Bytes) -> Result<[u8; CHECKSUM_LEN], FrameError> {
    if payload.len() <= INLINE_HASH_MAX {
        return Ok(checksum(payload));
    }
    let payload = payload.clone();
    tokio::task::spawn_blocking(move || checksum(&payload))
        .await
        .map_err(|e| io::Error::other(format!("hashing a payload: {e}")).into())
}

/// Serialize a message. `command` must be at most 12 ASCII bytes.
pub(crate) fn encode(magic: [u8; 4], command: &str, payload: &[u8]) -> Vec<u8> {
    debug_assert!(command.len() <= COMMAND_LEN && command.is_ascii());
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&magic);
    let mut name = [0u8; COMMAND_LEN];
    name[..command.len()].copy_from_slice(command.as_bytes());
    out.extend_from_slice(&name);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&checksum(payload));
    out.extend_from_slice(payload);
    out
}

fn validate_command(command: &[u8; COMMAND_LEN]) -> Result<(), FrameError> {
    let end = command.iter().position(|b| *b == 0).unwrap_or(COMMAND_LEN);
    let printable = command[..end].iter().all(|b| (0x20..0x7f).contains(b));
    let padded = command[end..].iter().all(|b| *b == 0);
    if end == 0 || !printable || !padded {
        return Err(FrameError::BadCommand);
    }
    Ok(())
}

async fn read_payload<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: usize,
) -> Result<Bytes, FrameError> {
    let mut buf = BytesMut::with_capacity(len);
    let mut limited = reader.take(len as u64);
    while buf.len() < len {
        if limited.read_buf(&mut buf).await? == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
    }
    Ok(buf.freeze())
}

/// Read one frame. The payload buffer is allocated only after the length is validated.
pub(crate) async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    magic: [u8; 4],
) -> Result<Frame, FrameError> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header).await?;
    let got_magic: [u8; 4] = header[..4].try_into().expect("slice of 4");
    if got_magic != magic {
        return Err(FrameError::BadMagic(got_magic));
    }
    let command: [u8; COMMAND_LEN] = header[4..16].try_into().expect("slice of 12");
    validate_command(&command)?;
    let len = u32::from_le_bytes(header[16..20].try_into().expect("slice of 4")) as usize;
    if len > MAX_PAYLOAD_LEN {
        return Err(FrameError::Oversized(len));
    }
    let payload = read_payload(reader, len).await?;
    if payload_checksum(&payload).await? != header[20..24] {
        let name = String::from_utf8_lossy(&command)
            .trim_end_matches('\0')
            .to_owned();
        return Err(FrameError::BadChecksum(name));
    }
    Ok(Frame { command, payload })
}
