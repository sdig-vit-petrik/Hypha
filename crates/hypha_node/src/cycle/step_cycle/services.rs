//! Fed service server/client helpers on [`HyphaStepCycle`].

use super::HyphaStepCycle;
use crate::service::{CallOutcome, FedAnswer, FedCall, ServiceDecl, Slot};
use crate::status::Error;

/// What became of a request a test delivered to a headless server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestState {
    /// No step read it yet.
    Queued,
    /// A step read it and deferred it; no answer was given yet.
    Deferred,
    /// The answer, stamped with the time of the step it left after.
    Answered(FedAnswer, i64),
}

impl HyphaStepCycle {
    /// Bind a service server to this headless cycle; returns its index.
    ///
    /// # Errors
    /// `InvalidArgument` for a malformed table or invalid policy.
    pub fn bind_server(&mut self, decl: &ServiceDecl<'_>) -> Result<u32, Error> {
        crate::last_error::clear();
        self.services.add_fed_server(self.config.as_ref(), decl)
    }

    /// Bind a service client to this headless cycle; returns its index.
    ///
    /// # Errors
    /// `InvalidArgument` for a malformed table or invalid policy.
    pub fn bind_client(&mut self, decl: &ServiceDecl<'_>) -> Result<u32, Error> {
        crate::last_error::clear();
        let index = self.services.add_fed_client(self.config.as_ref(), decl)?;
        self.sent_calls.push(Vec::new());
        Ok(index)
    }

    /// Deliver a service request to server `server`; returns the request id.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown server.
    pub fn deliver_request(
        &mut self,
        server: u32,
        request: &[u8],
        client: &str,
        stamp: Option<i64>,
    ) -> Result<u64, Error> {
        self.services.with_fed_server(server, |fed| fed.deliver(request.to_vec(), client, stamp))
    }

    /// Finish the oldest in-flight call of client `client` with `outcome`.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown client; `InvalidState` with no call in flight.
    pub fn feed_call(
        &mut self,
        client: u32,
        outcome: CallOutcome,
        stamp: Option<i64>,
    ) -> Result<(), Error> {
        let fed = self.services.with_fed_client(client, |fed| fed.finish_oldest(outcome, stamp))?;
        if fed { Ok(()) } else { Err(Error::InvalidState) }
    }

    /// What became of request `id` on server `server`.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown server or request id.
    pub fn request_state(&self, server: u32, id: u64) -> Result<RequestState, Error> {
        let queued = self.services.queues(server, Slot::Fed(id));
        self.services.with_fed_server(server, |fed| {
            if queued || fed.holds(id) {
                return Ok(RequestState::Queued);
            }
            match fed.answer_of(id) {
                Ok(Some((answer, stamp))) => Ok(RequestState::Answered(answer.clone(), *stamp)),
                Ok(None) => Ok(RequestState::Deferred),
                Err(_) => Err(Error::InvalidArgument),
            }
        })?
    }

    /// Calls sent by client `client` in the last step, in call order.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown client.
    pub fn sent_calls(&self, client: u32) -> Result<&[FedCall], Error> {
        let index = hypha_cycle::widen(client);
        self.sent_calls.get(index).map(Vec::as_slice).ok_or(Error::InvalidArgument)
    }
}
