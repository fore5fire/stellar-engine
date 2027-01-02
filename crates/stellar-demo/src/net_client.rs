//! Client-side network state skeleton, implemented in pure Rust.
//!
//! This module performs no I/O, async work, rendering, or physics. A transport
//! adapter can drive the connection state machine and pass decoded snapshots to
//! [`apply_snapshot`]. Snapshot data is presentation-only and must not be written
//! back to authoritative simulation state.
//!
//! `stellar-demo` does not currently depend on `stellar-net`, so the snapshot
//! types here are a local fallback. Their validation and bounded, ordered buffer
//! semantics mirror `stellar_net::interpolate`; they can be replaced with that
//! crate's types when the dependency is added.

const SNAPSHOT_BUFFER_CAPACITY: usize = 8;

fn finite_vec(value: [f64; 3]) -> bool {
    value.iter().all(|component| component.is_finite())
}

/// High-level connection state. There is deliberately no transport state here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
}

/// Transport-neutral events accepted by [`ClientState::handle_connection_event`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionEvent {
    /// Start a connection attempt from [`ConnectionState::Disconnected`].
    Connect,
    /// Complete the pending attempt and enter [`ConnectionState::Connected`].
    Established,
    /// Abort a pending attempt, report a lost connection, or explicitly
    /// disconnect. Disconnecting an already-disconnected client is idempotent.
    Disconnected,
}

/// An event that is not valid in the current connection state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionError {
    InvalidTransition {
        from: ConnectionState,
        event: ConnectionEvent,
    },
}

/// One body's presentation state in a snapshot.
///
/// Positions and velocities are relative to the snapshot's focus anchor.
/// `present == false` represents a replicated removal.
#[derive(Clone, Debug, PartialEq)]
pub struct BodySnapshot {
    pub body_id: u64,
    pub relative_position: [f64; 3],
    pub relative_velocity: [f64; 3],
    pub present: bool,
}

impl BodySnapshot {
    pub fn new(body_id: u64, relative_position: [f64; 3], relative_velocity: [f64; 3]) -> Self {
        Self {
            body_id,
            relative_position,
            relative_velocity,
            present: true,
        }
    }

    pub fn removed(body_id: u64) -> Self {
        Self {
            body_id,
            relative_position: [0.0; 3],
            relative_velocity: [0.0; 3],
            present: false,
        }
    }
}

/// An applied snapshot's presentation data.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub server_step: u64,
    /// `None` means the exact focus anchor is unavailable. Such a snapshot can
    /// be buffered, but a later interpolation stage must not use it across
    /// origins.
    pub focus_anchor: Option<[f64; 3]>,
    pub bodies: Vec<BodySnapshot>,
}

impl Snapshot {
    pub fn new(
        server_step: u64,
        focus_anchor: Option<[f64; 3]>,
        bodies: Vec<BodySnapshot>,
    ) -> Self {
        Self {
            server_step,
            focus_anchor,
            bodies,
        }
    }

    fn finite(&self) -> bool {
        if self.focus_anchor.is_some_and(|anchor| !finite_vec(anchor)) {
            return false;
        }
        if self
            .bodies
            .iter()
            .any(|body| !finite_vec(body.relative_position) || !finite_vec(body.relative_velocity))
        {
            return false;
        }
        // Duplicate ids would make later per-body interpolation ambiguous.
        for (index, body) in self.bodies.iter().enumerate() {
            if self.bodies[..index]
                .iter()
                .any(|other| other.body_id == body.body_id)
            {
                return false;
            }
        }
        true
    }
}

/// The result of validating and inserting one snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngestResult {
    Accepted,
    Duplicate,
    Stale,
    Invalid,
}

/// Ordered, bounded snapshot storage.
///
/// Frames are sorted by increasing `server_step`; gaps are retained rather
/// than filled with fabricated data. When full, inserting a new frame drops
/// the oldest frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotBuffer {
    frames: Vec<Snapshot>,
}

impl SnapshotBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn frames(&self) -> &[Snapshot] {
        &self.frames
    }

    pub fn newest(&self) -> Option<&Snapshot> {
        self.frames.last()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

/// Validate and insert a snapshot into an ordered, bounded buffer.
///
/// Duplicate and stale frames are rejected before validation, matching the
/// interpolation module's ingest behavior. Only accepted frames alter the
/// buffer.
pub fn ingest_snapshot(buffer: &mut SnapshotBuffer, frame: Snapshot) -> IngestResult {
    if buffer
        .frames
        .iter()
        .any(|existing| existing.server_step == frame.server_step)
    {
        return IngestResult::Duplicate;
    }
    if buffer
        .frames
        .last()
        .is_some_and(|newest| frame.server_step < newest.server_step)
    {
        return IngestResult::Stale;
    }
    if !frame.finite() {
        return IngestResult::Invalid;
    }

    if buffer.frames.len() == SNAPSHOT_BUFFER_CAPACITY {
        buffer.frames.remove(0);
    }
    buffer.frames.push(frame);
    IngestResult::Accepted
}

/// Result of attempting to apply a snapshot through [`ClientState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplySnapshotResult {
    /// The client is not connected, so no validation or buffer mutation occurred.
    NotConnected,
    /// The connected client passed the snapshot to its buffer.
    Ingested(IngestResult),
}

/// Complete client-side network state, independent of any transport.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientState {
    connection: ConnectionState,
    snapshots: SnapshotBuffer,
}

impl ClientState {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn connection_state(&self) -> ConnectionState {
        self.connection
    }

    pub fn snapshots(&self) -> &SnapshotBuffer {
        &self.snapshots
    }

    /// Advance the connection state machine without performing any I/O.
    ///
    /// Invalid transitions leave the client unchanged. Every transition to
    /// [`ConnectionState::Disconnected`] clears buffered snapshots so a later
    /// connection cannot accidentally interpolate across sessions.
    pub fn handle_connection_event(
        &mut self,
        event: ConnectionEvent,
    ) -> Result<(), ConnectionError> {
        let next = match (self.connection, event) {
            (ConnectionState::Disconnected, ConnectionEvent::Connect) => {
                ConnectionState::Connecting
            }
            (ConnectionState::Connecting, ConnectionEvent::Established) => {
                ConnectionState::Connected
            }
            (_, ConnectionEvent::Disconnected) => ConnectionState::Disconnected,
            (from, event) => {
                return Err(ConnectionError::InvalidTransition { from, event });
            }
        };

        self.connection = next;
        if self.connection == ConnectionState::Disconnected {
            self.snapshots.clear();
        }
        Ok(())
    }

    /// Apply a snapshot only while connected.
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) -> ApplySnapshotResult {
        apply_snapshot(self, snapshot)
    }
}

/// Pure helper for applying a snapshot to a client.
///
/// Connection gating happens first: while disconnected or connecting, the
/// snapshot is ignored and the buffer is untouched.
pub fn apply_snapshot(client: &mut ClientState, snapshot: Snapshot) -> ApplySnapshotResult {
    if client.connection != ConnectionState::Connected {
        return ApplySnapshotResult::NotConnected;
    }
    ApplySnapshotResult::Ingested(ingest_snapshot(&mut client.snapshots, snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(step: u64) -> Snapshot {
        Snapshot::new(
            step,
            Some([0.0; 3]),
            vec![BodySnapshot::new(
                7,
                [step as f64, 0.0, 0.0],
                [1.0, 0.0, 0.0],
            )],
        )
    }

    fn connected_client() -> ClientState {
        let mut client = ClientState::new();
        client
            .handle_connection_event(ConnectionEvent::Connect)
            .unwrap();
        client
            .handle_connection_event(ConnectionEvent::Established)
            .unwrap();
        client
    }

    #[test]
    fn connection_state_machine_rejects_invalid_transitions() {
        let mut client = ClientState::new();
        assert_eq!(client.connection_state(), ConnectionState::Disconnected);
        assert_eq!(
            client.handle_connection_event(ConnectionEvent::Established),
            Err(ConnectionError::InvalidTransition {
                from: ConnectionState::Disconnected,
                event: ConnectionEvent::Established,
            })
        );
        assert_eq!(client.connection_state(), ConnectionState::Disconnected);

        client
            .handle_connection_event(ConnectionEvent::Connect)
            .unwrap();
        assert_eq!(client.connection_state(), ConnectionState::Connecting);
        client
            .handle_connection_event(ConnectionEvent::Established)
            .unwrap();
        assert_eq!(client.connection_state(), ConnectionState::Connected);

        assert_eq!(
            client.handle_connection_event(ConnectionEvent::Connect),
            Err(ConnectionError::InvalidTransition {
                from: ConnectionState::Connected,
                event: ConnectionEvent::Connect,
            })
        );
        assert_eq!(client.connection_state(), ConnectionState::Connected);
    }

    #[test]
    fn snapshots_require_connection_and_disconnect_clears_buffer() {
        let mut client = ClientState::new();
        assert_eq!(
            client.apply_snapshot(snapshot(10)),
            ApplySnapshotResult::NotConnected
        );
        assert!(client.snapshots().is_empty());

        let mut client = connected_client();
        assert_eq!(
            client.apply_snapshot(snapshot(10)),
            ApplySnapshotResult::Ingested(IngestResult::Accepted)
        );
        assert_eq!(client.snapshots().newest().unwrap().server_step, 10);

        client
            .handle_connection_event(ConnectionEvent::Disconnected)
            .unwrap();
        assert_eq!(client.connection_state(), ConnectionState::Disconnected);
        assert!(client.snapshots().is_empty());
        assert_eq!(
            client.apply_snapshot(snapshot(20)),
            ApplySnapshotResult::NotConnected
        );

        // Disconnect is idempotent and remains safe with an empty buffer.
        client
            .handle_connection_event(ConnectionEvent::Disconnected)
            .unwrap();
    }

    #[test]
    fn ingest_rejects_duplicate_stale_and_invalid_frames() {
        let mut buffer = SnapshotBuffer::new();
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(10)),
            IngestResult::Accepted
        );
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(10)),
            IngestResult::Duplicate
        );
        assert_eq!(
            ingest_snapshot(&mut buffer, snapshot(5)),
            IngestResult::Stale
        );

        let mut non_finite = snapshot(20);
        non_finite.bodies[0].relative_position[1] = f64::NAN;
        assert_eq!(
            ingest_snapshot(&mut buffer, non_finite),
            IngestResult::Invalid
        );

        let mut duplicate_ids = snapshot(20);
        duplicate_ids.bodies.push(BodySnapshot::removed(7));
        assert_eq!(
            ingest_snapshot(&mut buffer, duplicate_ids),
            IngestResult::Invalid
        );
        assert_eq!(buffer.len(), 1);
        assert_eq!(buffer.newest().unwrap().server_step, 10);
    }

    #[test]
    fn buffer_retains_newest_eight_frames() {
        let mut buffer = SnapshotBuffer::new();
        for step in 0..10 {
            assert_eq!(
                ingest_snapshot(&mut buffer, snapshot(step)),
                IngestResult::Accepted
            );
        }
        assert_eq!(buffer.len(), SNAPSHOT_BUFFER_CAPACITY);
        assert_eq!(buffer.frames().first().unwrap().server_step, 2);
        assert_eq!(buffer.newest().unwrap().server_step, 9);
    }

    #[test]
    fn removals_and_missing_focus_anchor_are_valid_to_buffer() {
        let mut buffer = SnapshotBuffer::new();
        let frame = Snapshot::new(3, None, vec![BodySnapshot::removed(42)]);
        assert_eq!(ingest_snapshot(&mut buffer, frame), IngestResult::Accepted);
        assert!(!buffer.newest().unwrap().bodies[0].present);
    }
}
