//! What has to hold for any bytes. Shared by the fuzz target and the tests.

use alloc::vec::Vec;

use crate::{LinkError, MAX_MESSAGE, Open, Receiver, TAG};

/// No cipher: takes the tag away and believes everything. So the bytes of the fuzzer are
/// what a node with the right key could send.
struct Believes;

impl Open for Believes {
    fn open(&mut self, buffer: &mut Vec<u8>) -> Option<()> {
        buffer.truncate(buffer.len().checked_sub(TAG)?);
        Some(())
    }
}

/// How a stream ended, and its messages.
type Outcome = (Vec<Vec<u8>>, Result<(), LinkError>);

fn receive(stream: &[u8], step: usize) -> Outcome {
    let Ok(mut r) = Receiver::new(Believes) else {
        return (Vec::new(), Err(LinkError::NoMemory));
    };
    let mut messages = Vec::new();
    for mut chunk in stream.chunks(step) {
        while !chunk.is_empty() {
            let before = chunk.len();
            match r.receive(&mut chunk) {
                Ok(Some(m)) => {
                    assert!((1..=MAX_MESSAGE).contains(&m.len()));
                    messages.push(m.to_vec());
                }
                Ok(None) => assert!(chunk.is_empty()),
                Err(e) => {
                    // It stays that way.
                    assert_eq!(r.receive(&mut &[0; 40][..]), Err(LinkError::Ended));
                    assert_eq!(r.end(), Err(LinkError::Ended));
                    return (messages, Err(e));
                }
            }
            assert!(chunk.len() < before);
        }
    }
    let end = r.end();
    (messages, end)
}

/// Receive `data`. The first byte says into which pieces the network cut it, which must
/// not matter.
pub fn run(data: &[u8]) {
    let Some((&cut, stream)) = data.split_first() else {
        return;
    };
    let whole = receive(stream, usize::MAX);
    assert_eq!(receive(stream, usize::from(cut) + 1), whole);
}
