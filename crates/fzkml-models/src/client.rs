//! The client's side.

use fzkml_runtime::Slot;
use fzkml_runtime::abi::Error;
use fzkml_runtime::ipc::Ipc;

use crate::message::{About, Refusal, Reply, Request, Values};

/// Why a client did not get what it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The kernel refused, or the service did not answer in time.
    System(Error),
    /// The service refused.
    Refused(Refusal),
    /// The service did not keep to the protocol.
    Protocol,
}

impl From<Error> for ClientError {
    fn from(e: Error) -> Self {
        ClientError::System(e)
    }
}

/// A model this process may use.
#[derive(Clone, Copy, Debug)]
pub struct Model {
    endpoint: Slot,
    timeout: u64,
}

impl Model {
    /// The one `endpoint` leads to, waiting at most `timeout` nanoseconds for every
    /// answer.
    #[must_use]
    pub fn new(endpoint: Slot, timeout: u64) -> Model {
        Model { endpoint, timeout }
    }

    /// What it is. A client that relies on a certain model compares the digest.
    pub fn about(&self, ipc: &mut Ipc) -> Result<About, ClientError> {
        match self.call(ipc, &Request::About)? {
            Reply::About(is) => Ok(is),
            other => Err(wrong(other)),
        }
    }

    /// Run it.
    pub fn run(&self, ipc: &mut Ipc, input: &[i32]) -> Result<Values, ClientError> {
        let too_long = ClientError::Refused(Refusal::InputLength);
        let input = Values::new(input).ok_or(too_long)?;
        match self.call(ipc, &Request::Run(input))? {
            Reply::Output(values) => Ok(values),
            other => Err(wrong(other)),
        }
    }

    fn call(&self, ipc: &mut Ipc, request: &Request) -> Result<Reply, ClientError> {
        let m = ipc.call(self.endpoint, &request.write(), self.timeout)?;
        Reply::read(&m).ok_or(ClientError::Protocol)
    }
}

fn wrong(reply: Reply) -> ClientError {
    match reply {
        Reply::Refused(why) => ClientError::Refused(why),
        _ => ClientError::Protocol,
    }
}
