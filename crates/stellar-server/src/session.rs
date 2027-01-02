//! Transport-free session and connection management for the dedicated server.
//!
//! A manager owns a fixed set of server-configured slots. Each slot has a
//! focus body id, so a client cannot choose which authoritative body it owns.
//! Connections receive monotonically increasing ids. A valid `Hello` allocates
//! the lowest free slot deterministically; transport open alone reserves no
//! slot. Disconnecting releases a slot but never reuses a connection id.
//!
//! The workspace's `stellar_net::protocol` module defines `Hello` and `Welcome`,
//! but `stellar-server` does not depend on `stellar-net` yet. These local
//! handshake mirrors keep this module standalone without changing Cargo.toml.
//! When that dependency lands, transport adapters should convert to and from
//! the protocol types at the network boundary.
//!
//! No wall clock, random number generator, transport, or physics state is used.
//! The authoritative runner supplies `server_step` explicitly and monotonically;
//! each successful `Welcome` captures the step at which it was issued.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

/// Wire format version mirrored from `stellar_net::protocol`.
pub const PROTOCOL_VERSION: u16 = 1;

/// ALPN identifier for transport adapters. ALPN validation happens before
/// `Hello`; this constant does not perform transport I/O.
pub const ALPN: &str = "stellar/1";

pub type ConnectionId = u64;
pub type SlotId = u64;

/// Client -> server handshake, mirrored from `stellar_net::protocol::Hello`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u16,
    /// Digest of the simulation rules, system specification, and content.
    pub content_digest: [u8; 32],
    pub build_info: String,
}

/// Server -> client handshake acceptance, mirrored from
/// `stellar_net::protocol::Welcome`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
    pub session_id: u64,
    pub slot_id: u64,
    pub focus_id: u64,
    pub server_step: u64,
}

/// Lifecycle state of one connection. A welcomed connection retains the exact
/// welcome it received; later server-step changes do not rewrite that message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    AwaitingHello,
    Welcomed(Welcome),
}

/// One transport-independent connection and its server-owned slot assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    connection_id: ConnectionId,
    slot_id: Option<SlotId>,
    focus_id: Option<u64>,
    state: ConnectionState,
}

impl Connection {
    pub fn connection_id(&self) -> ConnectionId {
        self.connection_id
    }

    /// `None` until a valid `Hello` atomically assigns a slot.
    pub fn slot_id(&self) -> Option<SlotId> {
        self.slot_id
    }

    /// `None` until a valid `Hello` atomically assigns a slot.
    pub fn focus_id(&self) -> Option<u64> {
        self.focus_id
    }

    pub fn state(&self) -> &ConnectionState {
        &self.state
    }

    pub fn welcome(&self) -> Option<&Welcome> {
        match &self.state {
            ConnectionState::AwaitingHello => None,
            ConnectionState::Welcomed(welcome) => Some(welcome),
        }
    }
}

/// Public, copyable view of a slot. An empty slot still has a stable focus id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    pub slot_id: SlotId,
    pub focus_id: u64,
    pub connection_id: Option<ConnectionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Slot {
    slot_id: SlotId,
    focus_id: u64,
    connection_id: Option<ConnectionId>,
}

impl Slot {
    fn info(&self) -> SlotInfo {
        SlotInfo {
            slot_id: self.slot_id,
            focus_id: self.focus_id,
            connection_id: self.connection_id,
        }
    }
}

/// Immutable session policy plus the initial authoritative clock value.
///
/// `slot_focus_ids` is indexed by slot id. Every focus id must be unique so two
/// connections cannot be assigned ownership of the same body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    pub session_id: u64,
    pub content_digest: [u8; 32],
    pub server_step: u64,
    pub slot_focus_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    DuplicateFocusId {
        focus_id: u64,
        first_slot: SlotId,
        duplicate_slot: SlotId,
    },
    TooManySlots {
        count: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateFocusId {
                focus_id,
                first_slot,
                duplicate_slot,
            } => write!(
                f,
                "focus id {focus_id} is configured in slots {first_slot} and {duplicate_slot}"
            ),
            Self::TooManySlots { count } => {
                write!(
                    f,
                    "slot count {count} cannot be represented by u64 slot ids"
                )
            }
        }
    }
}

impl Error for ConfigError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectError {
    SessionFull,
    ConnectionIdExhausted,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionFull => f.write_str("all session slots are occupied"),
            Self::ConnectionIdExhausted => {
                f.write_str("connection id space is exhausted; refusing to reuse an id")
            }
        }
    }
}

impl Error for ConnectError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    UnknownConnection {
        connection_id: ConnectionId,
    },
    SessionFull,
    AlreadyWelcomed {
        connection_id: ConnectionId,
    },
    ProtocolMismatch {
        connection_id: ConnectionId,
        found: u16,
        expected: u16,
    },
    ContentDigestMismatch {
        connection_id: ConnectionId,
    },
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownConnection { connection_id } => {
                write!(f, "unknown connection {connection_id}")
            }
            Self::SessionFull => f.write_str("all session slots are occupied"),
            Self::AlreadyWelcomed { connection_id } => {
                write!(f, "connection {connection_id} has already been welcomed")
            }
            Self::ProtocolMismatch {
                connection_id,
                found,
                expected,
            } => write!(
                f,
                "connection {connection_id} protocol mismatch: got {found}, expected {expected}"
            ),
            Self::ContentDigestMismatch { connection_id } => {
                write!(f, "connection {connection_id} content digest mismatch")
            }
        }
    }
}

impl Error for HandshakeError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerStepError {
    Regression { current: u64, attempted: u64 },
}

impl fmt::Display for ServerStepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Regression { current, attempted } => write!(
                f,
                "server step cannot regress from {current} to {attempted}"
            ),
        }
    }
}

impl Error for ServerStepError {}

/// Deterministic, transport-free session state.
///
/// `BTreeMap` makes connection iteration independent of insertion/hash order.
/// Failed connects and handshakes do not partially mutate this state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionManager {
    session_id: u64,
    content_digest: [u8; 32],
    server_step: u64,
    slots: Vec<Slot>,
    connections: BTreeMap<ConnectionId, Connection>,
    next_connection_id: ConnectionId,
}

impl SessionManager {
    pub fn new(config: SessionConfig) -> Result<Self, ConfigError> {
        let SessionConfig {
            session_id,
            content_digest,
            server_step,
            slot_focus_ids,
        } = config;

        let count = slot_focus_ids.len();
        u64::try_from(count).map_err(|_| ConfigError::TooManySlots { count })?;

        let mut seen_focus_ids = BTreeMap::new();
        let mut slots = Vec::with_capacity(count);
        for (index, focus_id) in slot_focus_ids.into_iter().enumerate() {
            let slot_id = u64::try_from(index).map_err(|_| ConfigError::TooManySlots { count })?;
            if let Some(first_slot) = seen_focus_ids.insert(focus_id, slot_id) {
                return Err(ConfigError::DuplicateFocusId {
                    focus_id,
                    first_slot,
                    duplicate_slot: slot_id,
                });
            }
            slots.push(Slot {
                slot_id,
                focus_id,
                connection_id: None,
            });
        }

        Ok(Self {
            session_id,
            content_digest,
            server_step,
            slots,
            connections: BTreeMap::new(),
            next_connection_id: 1,
        })
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn content_digest(&self) -> [u8; 32] {
        self.content_digest
    }

    pub fn server_step(&self) -> u64 {
        self.server_step
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    /// Allocate a fresh connection id without consuming a slot.
    ///
    /// Slots are allocated only by a valid `Hello`. An early capacity check
    /// rejects transports when every slot is already attached; a pending
    /// connection can still lose a race to a later `Hello` and receive
    /// `HandshakeError::SessionFull`.
    pub fn connect(&mut self) -> Result<ConnectionId, ConnectError> {
        if self.slots.iter().all(|slot| slot.connection_id.is_some()) {
            return Err(ConnectError::SessionFull);
        }
        let connection_id = self.next_connection_id;
        let next_connection_id = connection_id
            .checked_add(1)
            .ok_or(ConnectError::ConnectionIdExhausted)?;

        let connection = Connection {
            connection_id,
            slot_id: None,
            focus_id: None,
            state: ConnectionState::AwaitingHello,
        };
        let previous = self.connections.insert(connection_id, connection);
        debug_assert!(previous.is_none(), "connection ids must never be reused");
        self.next_connection_id = next_connection_id;
        Ok(connection_id)
    }

    /// Remove a connection and release its slot. The returned connection is a
    /// snapshot; its id remains reserved against future reuse.
    pub fn disconnect(&mut self, connection_id: ConnectionId) -> Option<Connection> {
        let connection = self.connections.remove(&connection_id)?;
        if let Some(slot_id) = connection.slot_id {
            let slot_index = usize::try_from(slot_id).expect("connection slot invariant");
            let slot = self
                .slots
                .get_mut(slot_index)
                .expect("connection slot invariant");
            debug_assert_eq!(slot.connection_id, Some(connection_id));
            slot.connection_id = None;
        }
        Some(connection)
    }

    pub fn connection(&self, connection_id: ConnectionId) -> Option<&Connection> {
        self.connections.get(&connection_id)
    }

    /// Connections in ascending connection-id order.
    pub fn connections(&self) -> impl Iterator<Item = &Connection> {
        self.connections.values()
    }

    pub fn slot(&self, slot_id: SlotId) -> Option<SlotInfo> {
        let index = usize::try_from(slot_id).ok()?;
        self.slots.get(index).map(Slot::info)
    }

    /// Slots in ascending slot-id order.
    pub fn slots(&self) -> impl Iterator<Item = SlotInfo> + '_ {
        self.slots.iter().map(Slot::info)
    }

    pub fn connection_for_slot(&self, slot_id: SlotId) -> Option<ConnectionId> {
        self.slot(slot_id).and_then(|slot| slot.connection_id)
    }

    /// Update the clock only from the authoritative simulation runner.
    /// Existing welcomes are immutable snapshots and are not modified.
    pub fn set_server_step(&mut self, server_step: u64) -> Result<(), ServerStepError> {
        if server_step < self.server_step {
            return Err(ServerStepError::Regression {
                current: self.server_step,
                attempted: server_step,
            });
        }
        self.server_step = server_step;
        Ok(())
    }

    /// Validate one `Hello` and atomically transition the connection to
    /// `Welcomed`. Validation failures leave the connection awaiting a valid
    /// hello; transport adapters should close the connection on refusal.
    pub fn handle_hello(
        &mut self,
        connection_id: ConnectionId,
        hello: &Hello,
    ) -> Result<Welcome, HandshakeError> {
        let (slot_index, slot_id, focus_id) = {
            let connection = self
                .connections
                .get(&connection_id)
                .ok_or(HandshakeError::UnknownConnection { connection_id })?;
            if matches!(&connection.state, ConnectionState::Welcomed(_)) {
                return Err(HandshakeError::AlreadyWelcomed { connection_id });
            }
            if hello.protocol_version != PROTOCOL_VERSION {
                return Err(HandshakeError::ProtocolMismatch {
                    connection_id,
                    found: hello.protocol_version,
                    expected: PROTOCOL_VERSION,
                });
            }
            if hello.content_digest != self.content_digest {
                return Err(HandshakeError::ContentDigestMismatch { connection_id });
            }

            let slot_index = self
                .slots
                .iter()
                .position(|slot| slot.connection_id.is_none())
                .ok_or(HandshakeError::SessionFull)?;
            let slot = &self.slots[slot_index];
            (slot_index, slot.slot_id, slot.focus_id)
        };

        let welcome = Welcome {
            session_id: self.session_id,
            slot_id,
            focus_id,
            server_step: self.server_step,
        };
        let connection = self
            .connections
            .get_mut(&connection_id)
            .expect("connection disappeared during handshake");
        connection.slot_id = Some(slot_id);
        connection.focus_id = Some(focus_id);
        connection.state = ConnectionState::Welcomed(welcome.clone());
        self.slots[slot_index].connection_id = Some(connection_id);
        Ok(welcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION_ID: u64 = 0x5E55;
    const DIGEST: [u8; 32] = [0xA5; 32];

    fn config(focus_ids: &[u64]) -> SessionConfig {
        SessionConfig {
            session_id: SESSION_ID,
            content_digest: DIGEST,
            server_step: 12,
            slot_focus_ids: focus_ids.to_vec(),
        }
    }

    fn manager(focus_ids: &[u64]) -> SessionManager {
        SessionManager::new(config(focus_ids)).expect("valid test config")
    }

    fn hello() -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            content_digest: DIGEST,
            build_info: "session-test".to_string(),
        }
    }

    #[test]
    fn hello_allocates_lowest_slots_and_returns_welcome() {
        let mut manager = manager(&[10, 20, 30]);
        let first = manager.connect().unwrap();
        let second = manager.connect().unwrap();
        assert_eq!((first, second), (1, 2));
        assert_eq!(manager.connection(first).unwrap().slot_id(), None);
        assert_eq!(manager.connection(second).unwrap().slot_id(), None);
        assert_eq!(manager.connection(first).unwrap().focus_id(), None);
        assert_eq!(manager.connection_for_slot(0), None);
        assert_eq!(
            manager.connection(first).unwrap().state(),
            &ConnectionState::AwaitingHello
        );

        let first_welcome = manager.handle_hello(first, &hello()).unwrap();
        assert_eq!(
            first_welcome,
            Welcome {
                session_id: SESSION_ID,
                slot_id: 0,
                focus_id: 10,
                server_step: 12,
            }
        );
        assert_eq!(
            manager.connection(first).unwrap().welcome(),
            Some(&first_welcome)
        );
        assert_eq!(manager.connection(first).unwrap().slot_id(), Some(0));
        assert_eq!(manager.connection(first).unwrap().focus_id(), Some(10));
        assert_eq!(manager.connection(second).unwrap().slot_id(), None);
        assert!(matches!(
            manager.connection(second).unwrap().state(),
            ConnectionState::AwaitingHello
        ));
        assert_eq!(
            manager
                .slots()
                .map(|slot| slot.connection_id)
                .collect::<Vec<_>>(),
            vec![Some(first), None, None]
        );

        let second_welcome = manager.handle_hello(second, &hello()).unwrap();
        assert_eq!(second_welcome.slot_id, 1);
        assert_eq!(second_welcome.focus_id, 20);
        assert_eq!(
            manager
                .slots()
                .map(|slot| slot.connection_id)
                .collect::<Vec<_>>(),
            vec![Some(first), Some(second), None]
        );
        assert_eq!(
            manager
                .connections()
                .map(Connection::connection_id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
    }

    #[test]
    fn hello_rejects_version_and_digest_mismatches_without_mutation() {
        let mut manager = manager(&[10]);
        let connection_id = manager.connect().unwrap();

        let mut wrong_version = hello();
        wrong_version.protocol_version = PROTOCOL_VERSION + 1;
        assert_eq!(
            manager.handle_hello(connection_id, &wrong_version),
            Err(HandshakeError::ProtocolMismatch {
                connection_id,
                found: PROTOCOL_VERSION + 1,
                expected: PROTOCOL_VERSION,
            })
        );
        assert_eq!(
            manager.connection(connection_id).unwrap().state(),
            &ConnectionState::AwaitingHello
        );

        let mut wrong_digest = hello();
        wrong_digest.content_digest[0] ^= 0xFF;
        assert_eq!(
            manager.handle_hello(connection_id, &wrong_digest),
            Err(HandshakeError::ContentDigestMismatch { connection_id })
        );
        assert!(
            manager
                .connection(connection_id)
                .unwrap()
                .welcome()
                .is_none()
        );
        assert_eq!(manager.connection_for_slot(0), None);

        assert!(manager.handle_hello(connection_id, &hello()).is_ok());
        assert_eq!(manager.connection_for_slot(0), Some(connection_id));
    }

    #[test]
    fn duplicate_or_unknown_hello_cannot_replace_state() {
        let mut manager = manager(&[10]);
        let connection_id = manager.connect().unwrap();
        let original = manager.handle_hello(connection_id, &hello()).unwrap();

        let mut changed = hello();
        changed.build_info = "different build".to_string();
        changed.content_digest = [0; 32];
        assert_eq!(
            manager.handle_hello(connection_id, &changed),
            Err(HandshakeError::AlreadyWelcomed { connection_id })
        );
        assert_eq!(
            manager.connection(connection_id).unwrap().welcome(),
            Some(&original)
        );
        assert_eq!(
            manager.handle_hello(999, &hello()),
            Err(HandshakeError::UnknownConnection { connection_id: 999 })
        );
    }

    #[test]
    fn disconnect_releases_slot_but_never_reuses_connection_id() {
        let mut manager = manager(&[10, 20]);
        let first = manager.connect().unwrap();
        let second = manager.connect().unwrap();
        manager.handle_hello(first, &hello()).unwrap();
        manager.handle_hello(second, &hello()).unwrap();

        let removed = manager.disconnect(first).unwrap();
        assert_eq!(removed.connection_id(), first);
        assert!(manager.disconnect(first).is_none());
        assert!(manager.connection(first).is_none());
        assert_eq!(manager.connection_for_slot(0), None);
        assert_eq!(manager.connection_for_slot(1), Some(second));
        assert_eq!(
            manager.handle_hello(first, &hello()),
            Err(HandshakeError::UnknownConnection {
                connection_id: first
            })
        );

        let third = manager.connect().unwrap();
        assert_eq!(third, 3);
        assert_ne!(third, first);
        assert_eq!(manager.connection(third).unwrap().slot_id(), None);
        let welcome = manager.handle_hello(third, &hello()).unwrap();
        assert_eq!(welcome.slot_id, 0);
        assert_eq!(welcome.focus_id, 10);
    }

    #[test]
    fn capacity_and_invalid_focus_configuration_are_rejected() {
        let duplicate = SessionManager::new(config(&[10, 20, 10])).unwrap_err();
        assert_eq!(
            duplicate,
            ConfigError::DuplicateFocusId {
                focus_id: 10,
                first_slot: 0,
                duplicate_slot: 2,
            }
        );

        let mut empty = manager(&[]);
        assert_eq!(empty.connect(), Err(ConnectError::SessionFull));

        let mut manager = manager(&[10]);
        let first = manager.connect().unwrap();
        let second = manager.connect().unwrap();
        manager.handle_hello(first, &hello()).unwrap();
        assert_eq!(manager.connect(), Err(ConnectError::SessionFull));
        assert_eq!(manager.connection_count(), 2);
        assert_eq!(
            manager.handle_hello(second, &hello()),
            Err(HandshakeError::SessionFull)
        );
        assert_eq!(manager.connection(second).unwrap().slot_id(), None);
        assert_eq!(manager.connection_for_slot(0), Some(first));

        manager.disconnect(first);
        let welcome = manager.handle_hello(second, &hello()).unwrap();
        assert_eq!(welcome.slot_id, 0);
        assert_eq!(manager.connection_for_slot(0), Some(second));
    }

    #[test]
    fn server_step_is_monotonic_and_welcome_is_a_snapshot() {
        let mut manager = manager(&[10, 20]);
        let first = manager.connect().unwrap();
        let first_welcome = manager.handle_hello(first, &hello()).unwrap();
        assert_eq!(first_welcome.server_step, 12);

        manager.set_server_step(13).unwrap();
        manager.set_server_step(13).unwrap();
        assert_eq!(
            manager.set_server_step(12),
            Err(ServerStepError::Regression {
                current: 13,
                attempted: 12,
            })
        );
        assert_eq!(manager.server_step(), 13);

        let second = manager.connect().unwrap();
        let second_welcome = manager.handle_hello(second, &hello()).unwrap();
        assert_eq!(second_welcome.server_step, 13);
        assert_eq!(
            manager.connection(first).unwrap().welcome(),
            Some(&first_welcome)
        );
    }

    #[test]
    fn identical_operation_sequences_produce_identical_state() {
        fn scripted_manager() -> SessionManager {
            let mut manager = manager(&[10, 20, 30]);
            let first = manager.connect().unwrap();
            let second = manager.connect().unwrap();
            let third = manager.connect().unwrap();
            manager.handle_hello(first, &hello()).unwrap();
            manager.handle_hello(third, &hello()).unwrap();
            assert_eq!(manager.connection(second).unwrap().slot_id(), None);
            manager.disconnect(second).unwrap();
            assert_eq!(manager.connection_for_slot(0), Some(first));
            assert_eq!(manager.connection_for_slot(1), Some(third));
            manager.disconnect(third).unwrap();
            manager.set_server_step(20).unwrap();
            let replacement = manager.connect().unwrap();
            manager.handle_hello(replacement, &hello()).unwrap();
            assert_eq!(manager.connection(replacement).unwrap().slot_id(), Some(1));
            manager
        }

        assert_eq!(scripted_manager(), scripted_manager());
    }

    #[test]
    fn connection_id_exhaustion_does_not_consume_a_slot() {
        let mut manager = manager(&[10]);
        manager.next_connection_id = u64::MAX;
        assert_eq!(manager.connect(), Err(ConnectError::ConnectionIdExhausted));
        assert_eq!(manager.connection_count(), 0);
        assert_eq!(manager.connection_for_slot(0), None);
    }
}
