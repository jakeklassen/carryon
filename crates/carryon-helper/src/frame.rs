//! One message on a pipe: both lengths, the message as JSON, then the bytes
//! that go with it.

use std::io::{self, Read, Write};

use serde::{Serialize, de::DeserializeOwned};

/// More than any real message, so a damaged length can't use up the memory.
const MAX_LEN: usize = 64 * 1024 * 1024;

pub fn write(out: &mut impl Write, message: &impl Serialize, body: &[u8]) -> io::Result<()> {
    let head = serde_json::to_vec(message)?;
    for part in [&head[..], body] {
        let len = u32::try_from(part.len())
            .ok()
            .filter(|_| part.len() <= MAX_LEN)
            .ok_or_else(|| io::Error::other("the message is too long"))?;
        out.write_all(&len.to_be_bytes())?;
    }
    out.write_all(&head)?;
    out.write_all(body)?;
    out.flush()
}

/// The next message, or `None` when the other side has finished.
pub fn read<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<Option<(T, Vec<u8>)>> {
    let mut head_len = [0; 4];
    // Ending between messages is fine; ending inside one isn't.
    if input.read(&mut head_len[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut head_len[1..])?;
    let mut body_len = [0; 4];
    input.read_exact(&mut body_len)?;
    let head = part(input, head_len)?;
    let body = part(input, body_len)?;
    Ok(Some((serde_json::from_slice(&head)?, body)))
}

fn part(input: &mut impl Read, len: [u8; 4]) -> io::Result<Vec<u8>> {
    let len = usize::try_from(u32::from_be_bytes(len))
        .ok()
        .filter(|len| *len <= MAX_LEN)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a Carryon message"))?;
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_whole_or_not_at_all() {
        let mut pipe = Vec::new();
        write(&mut pipe, &"one", b"body").unwrap();
        write(&mut pipe, &"two", b"").unwrap();
        let mut input = &pipe[..];
        let mut next = || read::<String>(&mut input).unwrap();
        assert_eq!(next(), Some(("one".into(), b"body".to_vec())));
        assert_eq!(next(), Some(("two".into(), Vec::new())));
        assert_eq!(next(), None);

        assert!(read::<String>(&mut &pipe[..12]).is_err(), "cut off");
        assert!(read::<String>(&mut &b"Welcome to mini!"[..]).is_err());
    }
}
