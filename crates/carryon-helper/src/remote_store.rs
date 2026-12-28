//! A vault at the other end of a pipe, and the end that answers for it.

use std::{
    cell::RefCell,
    io::{self, Read, Write},
};

use carryon_core::{Error, Result, store::Store, sync::Progress};

use crate::{
    frame,
    protocol::{Answer, Message, StoreReply, StoreRequest},
};

/// Asks the other side for everything.
pub struct RemoteStore<R, W> {
    pipe: RefCell<(R, W)>,
}

impl<R: Read, W: Write> RemoteStore<R, W> {
    pub fn new(input: R, output: W) -> Self {
        Self {
            pipe: RefCell::new((input, output)),
        }
    }

    /// Says something that needs no answer, such as the result of the work.
    pub fn tell(&self, message: &Message) -> io::Result<()> {
        frame::write(&mut self.pipe.borrow_mut().1, message, &[])
    }

    fn ask(&self, request: StoreRequest, body: &[u8]) -> Result<(StoreReply, Vec<u8>)> {
        let (input, output) = &mut *self.pipe.borrow_mut();
        let reply = frame::write(output, &Message::Store(request), body)
            .and_then(|()| frame::read(input))
            .map_err(|e| Error::VaultUnavailable(e.to_string()))?;
        match reply {
            Some((StoreReply::Failed(problem), _)) => Err(Error::VaultUnavailable(problem)),
            Some(reply) => Ok(reply),
            None => Err(Error::VaultUnavailable("the connection closed".into())),
        }
    }
}

fn unexpected<T>(reply: &StoreReply) -> Result<T> {
    Err(Error::VaultUnavailable(format!(
        "it gave an unexpected answer: {reply:?}"
    )))
}

impl<R: Read, W: Write> Store for RemoteStore<R, W> {
    fn read(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match self.ask(StoreRequest::Read(key.into()), &[])? {
            (StoreReply::Content, body) => Ok(Some(body)),
            (StoreReply::Nothing, _) => Ok(None),
            (reply, _) => unexpected(&reply),
        }
    }

    fn contains(&self, key: &str) -> Result<bool> {
        match self.ask(StoreRequest::Contains(key.into()), &[])? {
            (StoreReply::Is(there), _) => Ok(there),
            (reply, _) => unexpected(&reply),
        }
    }

    fn create(&self, key: &str, bytes: &[u8]) -> Result<bool> {
        match self.ask(StoreRequest::Create(key.into()), bytes)? {
            (StoreReply::Is(created), _) => Ok(created),
            (reply, _) => unexpected(&reply),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        match self.ask(StoreRequest::List(prefix.into()), &[])? {
            (StoreReply::Names(names), _) => Ok(names),
            (reply, _) => unexpected(&reply),
        }
    }
}

/// Passes what a working helper asks for to `store`, and how far it is to
/// `progress`, until it is done. The inner error is the helper's own.
pub fn relay(
    store: &dyn Store,
    input: &mut impl Read,
    output: &mut impl Write,
    progress: Progress<'_>,
) -> io::Result<std::result::Result<Answer, String>> {
    loop {
        match frame::read(input)? {
            Some((Message::Store(request), body)) => {
                let (reply, body) = answer(store, &request, &body);
                frame::write(output, &reply, &body)?;
            }
            Some((Message::Progress { done, total }, _)) => progress(done, total),
            Some((Message::Done(answer), _)) => return Ok(Ok(answer)),
            Some((Message::Failed(problem), _)) => return Ok(Err(problem)),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

/// Answers one request from `store`.
pub fn answer(store: &dyn Store, request: &StoreRequest, body: &[u8]) -> (StoreReply, Vec<u8>) {
    let (StoreRequest::Read(key)
    | StoreRequest::Contains(key)
    | StoreRequest::Create(key)
    | StoreRequest::List(key)) = request;
    // A key becomes a path, so it must stay inside the vault.
    let inside = key.split('/').all(|part| {
        !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':', '\0'])
    });
    if !inside {
        return (StoreReply::Failed(format!("bad name {key:?}")), Vec::new());
    }
    let reply = match request {
        StoreRequest::Read(_) => match store.read(key) {
            Ok(Some(bytes)) => return (StoreReply::Content, bytes),
            Ok(None) => Ok(StoreReply::Nothing),
            Err(e) => Err(e),
        },
        StoreRequest::Contains(_) => store.contains(key).map(StoreReply::Is),
        StoreRequest::Create(_) => store.create(key, body).map(StoreReply::Is),
        StoreRequest::List(_) => store.list(key).map(StoreReply::Names),
    };
    let reply = reply.unwrap_or_else(|e| StoreReply::Failed(e.to_string()));
    (reply, Vec::new())
}
