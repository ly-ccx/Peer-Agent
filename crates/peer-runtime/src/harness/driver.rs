//! Host operations are statically typed at their existing call sites. A Peer
//! operation borrows the live projection, lease and cancellation token in its
//! native future. External operations correlate a persistent protocol session.
use super::PeerBuiltinHarness;
use std::future::Future;

pub trait HarnessRuntime<Operation> {
    type Output;
    fn drive(&mut self, operation: Operation) -> impl Future<Output = Self::Output>;
}

impl<F: Future> HarnessRuntime<F> for PeerBuiltinHarness {
    type Output = F::Output;
    fn drive(&mut self, operation: F) -> impl Future<Output = F::Output> {
        operation
    }
}
