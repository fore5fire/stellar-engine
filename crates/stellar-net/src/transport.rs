//! Transport abstraction and an in-memory loopback implementation.
//!
//! The wire protocol and quantization are transport-free. QUIC
//! (`quinn`) and WebTransport (`wtransport`) endpoints will implement
//! [`Transport`] later; for now this module provides the trait plus a
//! deterministic in-memory loopback so protocol code can be tested
//! end-to-end without opening sockets or adding an async runtime.
//!
//! Semantics mirror ADR-0009/0016:
//! * reliable stream messages are delivered in order;
//! * datagrams are delivered as-is (the test harness does not simulate
//!   loss or reordering — that belongs to the real transport);
//! * closing is idempotent and further sends return an error.

use crate::protocol::{Datagram, StreamMessage};

/// Error returned by transport operations.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    #[error("transport is closed")]
    Closed,
    #[error("no peer connected")]
    NoPeer,
    #[error("send failed: {0}")]
    Send(String),
}

/// Minimal transport contract used by the protocol layer.
pub trait Transport {
    /// Send a reliable, ordered stream message.
    fn send_reliable(&mut self, message: &StreamMessage) -> Result<(), TransportError>;
    /// Send an unreliable datagram.
    fn send_datagram(&mut self, datagram: &Datagram) -> Result<(), TransportError>;
    /// Close the transport. Idempotent.
    fn close(&mut self);
    /// Whether the transport is closed.
    fn is_closed(&self) -> bool;
}

/// In-memory loopback transport for tests and local development.
///
/// Each endpoint owns two queues: messages to send and messages received
/// from the peer. `deliver()` moves queued outgoing messages to the
/// peer's incoming queue, simulating a perfect, ordered transport.
#[derive(Default)]
pub struct LoopbackTransport {
    outgoing_reliable: Vec<StreamMessage>,
    outgoing_datagrams: Vec<Datagram>,
    incoming_reliable: Vec<StreamMessage>,
    incoming_datagrams: Vec<Datagram>,
    closed: bool,
}

impl LoopbackTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Move this endpoint's outgoing messages to `peer`'s incoming
    /// queues, preserving order. Returns the number delivered.
    pub fn deliver_to(&mut self, peer: &mut LoopbackTransport) -> usize {
        if self.closed {
            return 0;
        }
        let reliable = std::mem::take(&mut self.outgoing_reliable);
        let datagrams = std::mem::take(&mut self.outgoing_datagrams);
        let delivered = reliable.len() + datagrams.len();
        peer.incoming_reliable.extend(reliable);
        peer.incoming_datagrams.extend(datagrams);
        delivered
    }

    /// Take the peer's incoming reliable messages (draining the queue).
    pub fn take_reliable(&mut self) -> Vec<StreamMessage> {
        std::mem::take(&mut self.incoming_reliable)
    }

    /// Take the peer's incoming datagrams (draining the queue).
    pub fn take_datagrams(&mut self) -> Vec<Datagram> {
        std::mem::take(&mut self.incoming_datagrams)
    }

    pub fn pending_outgoing(&self) -> usize {
        self.outgoing_reliable.len() + self.outgoing_datagrams.len()
    }
}

impl Transport for LoopbackTransport {
    fn send_reliable(&mut self, message: &StreamMessage) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        self.outgoing_reliable.push(message.clone());
        Ok(())
    }

    fn send_datagram(&mut self, datagram: &Datagram) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        self.outgoing_datagrams.push(datagram.clone());
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{EdgeCounters, Hello, InputFrame, ShipThrust};

    fn hello() -> StreamMessage {
        StreamMessage::Hello(Hello {
            protocol_version: crate::protocol::PROTOCOL_VERSION,
            content_digest: [0u8; 32],
            build_info: "test".to_string(),
        })
    }

    fn input_frame() -> Datagram {
        Datagram::InputFrame(InputFrame {
            seq: 1,
            target_step: 1,
            last_applied_step: 0,
            inputs: vec![ShipThrust {
                body_id: 1,
                thrust: [0.0; 3],
            }],
            counters: EdgeCounters::default(),
        })
    }

    #[test]
    fn loopback_delivers_reliable_and_datagrams_in_order() {
        let mut a = LoopbackTransport::new();
        let mut b = LoopbackTransport::new();
        a.send_reliable(&hello()).unwrap();
        a.send_datagram(&input_frame()).unwrap();
        assert_eq!(a.pending_outgoing(), 2);
        assert_eq!(a.deliver_to(&mut b), 2);
        assert_eq!(a.pending_outgoing(), 0);
        assert_eq!(b.take_reliable(), vec![hello()]);
        assert_eq!(b.take_datagrams(), vec![input_frame()]);
        assert!(b.take_reliable().is_empty());
    }

    #[test]
    fn closed_transport_rejects_sends_and_close_is_idempotent() {
        let mut t = LoopbackTransport::new();
        t.close();
        t.close();
        assert!(t.is_closed());
        assert_eq!(t.send_reliable(&hello()), Err(TransportError::Closed));
        assert_eq!(t.send_datagram(&input_frame()), Err(TransportError::Closed));
        assert_eq!(t.deliver_to(&mut LoopbackTransport::new()), 0);
    }
}
