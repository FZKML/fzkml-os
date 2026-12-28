//! The part of the NBD protocol that QEMU needs: one export, simple replies,
//! read, write and flush. FUA is not offered, so QEMU sends a flush instead.

use std::io::{ErrorKind, Read, Result, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::{Event, Log, SECTOR};

const MAGIC: &[u8; 8] = b"NBDMAGIC";
const OPTION: &[u8; 8] = b"IHAVEOPT";
const OPTION_REPLY: u64 = 0x0003_E889_0455_65A9;
const FIXED_NEWSTYLE: u16 = 1;
const EXPORT_NAME: u32 = 1;
const ABORT: u32 = 2;
const GO: u32 = 7;
const ACK: u32 = 1;
const INFO: u32 = 3;
const UNSUPPORTED: u32 = 0x8000_0001;
/// The flags are valid, and flush is offered.
const EXPORT_FLAGS: u16 = 1 | 1 << 2;
const REQUEST: u32 = 0x2560_9513;
const REPLY: u32 = 0x6744_6698;
const INVALID: u32 = 22;
const LARGEST: u32 = 32 << 20;

/// A disk that QEMU can use as `file=nbd:unix:PATH`.
#[derive(Debug)]
pub struct Server {
    state: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct State {
    log: Log,
    now: Vec<u8>,
}

impl Server {
    /// Listen on a new Unix socket at `path`. One client at a time; a second
    /// one continues with what the first left.
    pub fn start(path: &Path, contents: Vec<u8>) -> Result<Self> {
        let listener = UnixListener::bind(path)?;
        let state = Arc::new(Mutex::new(State {
            log: Log::new(contents.clone()),
            now: contents,
        }));
        let shared = Arc::clone(&state);
        // It ends with the process: this is a test tool.
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                // A client that goes away in the middle is a normal end.
                let _ = serve(client, &shared);
            }
        });
        Ok(Self { state })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no client thread has panicked")
    }

    /// How many events there have been.
    #[must_use]
    pub fn position(&self) -> usize {
        self.state().log.events().len()
    }

    /// Everything so far.
    #[must_use]
    pub fn log(&self) -> Log {
        self.state().log.clone()
    }
}

fn u16_from(s: &mut impl Read) -> Result<u16> {
    let mut b = [0; 2];
    s.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn u32_from(s: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    s.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn u64_from(s: &mut impl Read) -> Result<u64> {
    let mut b = [0; 8];
    s.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

fn wrong(what: &str) -> std::io::Error {
    std::io::Error::new(ErrorKind::InvalidData, what)
}

fn option_reply(s: &mut UnixStream, option: u32, kind: u32, data: &[u8]) -> Result<()> {
    let mut reply = OPTION_REPLY.to_be_bytes().to_vec();
    reply.extend(option.to_be_bytes());
    reply.extend(kind.to_be_bytes());
    reply.extend((data.len() as u32).to_be_bytes());
    reply.extend(data);
    s.write_all(&reply)
}

fn serve(mut s: UnixStream, state: &Mutex<State>) -> Result<()> {
    let lock = || state.lock().map_err(|_| wrong("another client failed"));
    let size = lock()?.now.len() as u64;
    let mut hello = MAGIC.to_vec();
    hello.extend(OPTION);
    hello.extend(FIXED_NEWSTYLE.to_be_bytes());
    s.write_all(&hello)?;
    u32_from(&mut s)?;
    loop {
        let mut magic = [0; 8];
        s.read_exact(&mut magic)?;
        let (option, len) = (u32_from(&mut s)?, u32_from(&mut s)?);
        if &magic != OPTION || len > 4096 {
            return Err(wrong("not an NBD option"));
        }
        s.read_exact(&mut vec![0; len as usize])?;
        match option {
            GO => {
                let mut info = 0u16.to_be_bytes().to_vec();
                info.extend(size.to_be_bytes());
                info.extend(EXPORT_FLAGS.to_be_bytes());
                option_reply(&mut s, option, INFO, &info)?;
                option_reply(&mut s, option, ACK, &[])?;
                break;
            }
            EXPORT_NAME => {
                let mut answer = size.to_be_bytes().to_vec();
                answer.extend(EXPORT_FLAGS.to_be_bytes());
                answer.extend([0; 124]);
                s.write_all(&answer)?;
                break;
            }
            ABORT => return option_reply(&mut s, option, ACK, &[]),
            _ => option_reply(&mut s, option, UNSUPPORTED, &[])?,
        }
    }
    loop {
        if u32_from(&mut s)? != REQUEST {
            return Err(wrong("not an NBD request"));
        }
        let (_flags, kind) = (u16_from(&mut s)?, u16_from(&mut s)?);
        let (cookie, from, len) = (u64_from(&mut s)?, u64_from(&mut s)?, u32_from(&mut s)?);
        if len > LARGEST {
            return Err(wrong("a request that is too long"));
        }
        let mut data = vec![0; if kind == 1 { len as usize } else { 0 }];
        s.read_exact(&mut data)?;
        let place = usize::try_from(from)
            .ok()
            .and_then(|f| Some(f..f.checked_add(len as usize)?))
            .filter(|r| r.end as u64 <= size);
        let mut answer = Vec::new();
        let ok = match (kind, place) {
            (0, Some(place)) => {
                answer.extend_from_slice(&lock()?.now[place]);
                true
            }
            (1, Some(place)) if from.is_multiple_of(SECTOR as u64) => {
                let mut state = lock()?;
                let now = data.clone();
                let sector = from / SECTOR as u64;
                let ok = state.log.push(Event::Write { sector, data });
                if ok {
                    state.now[place].copy_from_slice(&now);
                }
                ok
            }
            (2, _) => return Ok(()),
            (3, _) => lock()?.log.push(Event::Flush),
            _ => false,
        };
        let mut reply = REPLY.to_be_bytes().to_vec();
        reply.extend(if ok { 0 } else { INVALID }.to_be_bytes());
        reply.extend(cookie.to_be_bytes());
        reply.extend(answer);
        s.write_all(&reply)?;
    }
}
