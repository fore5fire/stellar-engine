//! Deterministic fixed-step scheduling for the authoritative server.
//!
//! This module is intentionally transport-free and synchronous. A caller
//! supplies a server-authorized warp value for each scheduling opportunity;
//! the value only selects how many fixed steps may run. It never supplies a
//! simulation `dt` and never reads a wall clock.
//!
//! Inputs are queued by connection and drained at the start of a scheduling
//! opportunity. Per connection, sequence numbers are latest-wins and edge
//! counters are monotonic. A pending level is applied at a step boundary and
//! remains active for the rest of that opportunity's granted step budget. At
//! the end of the opportunity the active level is cleared, so a lost input
//! cannot cause an unbounded control response in later opportunities.
//!
//! Snapshot hooks run after completed steps; edge hooks run at deterministic
//! step boundaries. The snapshot hook receives the authoritative [`Server`]
//! plus per-recipient prefixes; it is the integration point for the wire
//! quantizer/replication code, not a second simulation or save path.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use stellar_physics::{BodyId, Kind};

use crate::{Server, ShipInput};

/// The maximum number of fixed steps granted in one scheduling opportunity.
///
/// Warp is server policy, not a client-supplied simulation time scale. A
/// request larger than this budget is clamped rather than causing an
/// unbounded backlog of physics steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarpBudget {
    max_steps_per_opportunity: u32,
}

impl WarpBudget {
    pub fn new(max_steps_per_opportunity: u32) -> Self {
        Self {
            max_steps_per_opportunity,
        }
    }

    /// Clamp a requested warp to the number of steps authorized for this
    /// scheduling opportunity. Zero requests no work.
    pub fn grant(&self, requested_warp: u32) -> u32 {
        requested_warp.min(self.max_steps_per_opportunity)
    }

    pub fn max_steps_per_opportunity(&self) -> u32 {
        self.max_steps_per_opportunity
    }
}

/// Scheduling and replication cadence policy.
///
/// The fixed `dt` comes from [`Server::config`], so a `TickLoop` always steps
/// the `Server` it owns with the same fixed substep used by its input log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickConfig {
    pub max_steps_per_opportunity: u32,
    /// Emit a snapshot batch when `server_step` is divisible by this value.
    /// Zero disables snapshot production.
    pub snapshot_interval_steps: u32,
    /// Maximum advisory target-step distance ahead of the current step.
    /// Older targets remain valid: target steps are advisory, not a replay
    /// clock.
    pub max_target_step_ahead: u64,
}

impl Default for TickConfig {
    fn default() -> Self {
        Self {
            max_steps_per_opportunity: 8,
            snapshot_interval_steps: 1,
            max_target_step_ahead: 120,
        }
    }
}

/// Monotonic counters for discrete commands.
///
/// A counter value is a high-water mark. Advances are accumulated while
/// inputs wait for a step boundary and are consumed once, in the fixed order
/// dock, undock, fire. If several increments arrive before that boundary,
/// [`EdgeEvent::advance`] records the number consumed by one event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EdgeCounters {
    pub dock: u64,
    pub undock: u64,
    pub fire: u64,
}

impl EdgeCounters {
    fn is_monotonic_since(self, previous: Self) -> bool {
        self.dock >= previous.dock && self.undock >= previous.undock && self.fire >= previous.fire
    }

    /// Return `self - previous`; callers validate monotonicity first.
    fn delta_since(self, previous: Self) -> Self {
        Self {
            dock: self.dock - previous.dock,
            undock: self.undock - previous.undock,
            fire: self.fire - previous.fire,
        }
    }

    fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            dock: self.dock.checked_add(other.dock)?,
            undock: self.undock.checked_add(other.undock)?,
            fire: self.fire.checked_add(other.fire)?,
        })
    }
}

/// One sequenced input datagram after transport decoding.
#[derive(Clone, Debug, PartialEq)]
pub struct InputFrame {
    pub seq: u64,
    /// Advisory server step at which this level should take effect.
    pub target_step: u64,
    pub inputs: Vec<ShipInput>,
    pub edges: EdgeCounters,
}

impl InputFrame {
    pub fn new(seq: u64, target_step: u64, inputs: Vec<ShipInput>) -> Self {
        Self {
            seq,
            target_step,
            inputs,
            edges: EdgeCounters::default(),
        }
    }

    pub fn with_edges(mut self, edges: EdgeCounters) -> Self {
        self.edges = edges;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeCommand {
    Dock,
    Undock,
    Fire,
}

/// A discrete command consumed at a deterministic step boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeEvent {
    pub connection_id: u64,
    /// The fixed step for which the command is applied.
    pub server_step: u64,
    pub command: EdgeCommand,
    /// Number of monotonic increments consumed by this event.
    pub advance: u64,
}

/// Per-recipient prefix for a shared snapshot batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotRecipient {
    pub connection_id: u64,
    pub applied_seq: u64,
}

/// Metadata for one snapshot production opportunity.
///
/// The hook also receives `&Server`, allowing it to serialize the shared
/// authoritative body snapshot once and then vary only these prefixes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub server_step: u64,
    pub recipients: Vec<SnapshotRecipient>,
}

/// A rejected input or connection-registration operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputError {
    UnknownConnection {
        connection_id: u64,
    },
    DuplicateConnection {
        connection_id: u64,
    },
    DuplicateOwnership {
        body_id: BodyId,
    },
    InvalidBody {
        connection_id: u64,
        body_id: BodyId,
    },
    UnownedBody {
        connection_id: u64,
        body_id: BodyId,
    },
    InvalidThrust {
        connection_id: u64,
        body_id: BodyId,
    },
    StaleSequence {
        connection_id: u64,
        seq: u64,
        last_seq: u64,
    },
    InvalidTargetStep {
        connection_id: u64,
        target_step: u64,
        server_step: u64,
        max_target_step_ahead: u64,
    },
    NonMonotonicEdges {
        connection_id: u64,
        seq: u64,
    },
    EdgeCounterOverflow {
        connection_id: u64,
        seq: u64,
    },
}

/// Summary of one scheduling opportunity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub steps_run: u32,
    /// Number of snapshot batches due at a completed step. If a snapshot hook
    /// is installed, each due batch is delivered to it.
    pub snapshots_emitted: u32,
    pub rejected_inputs: Vec<InputError>,
}

struct PendingInput {
    seq: u64,
    target_step: u64,
    inputs: Vec<ShipInput>,
}

struct ActiveInput {
    seq: u64,
    inputs: Vec<ShipInput>,
}

struct ConnectionState {
    owned_ships: BTreeSet<BodyId>,
    last_seq: Option<u64>,
    last_received_edges: EdgeCounters,
    /// Advances not yet consumed at a step boundary. Levels are latest-wins,
    /// but edge advances from superseded pending frames are retained.
    pending_edges: EdgeCounters,
    pending: Option<PendingInput>,
    active: Option<ActiveInput>,
    applied_seq: u64,
}

impl ConnectionState {
    fn new(owned_ships: BTreeSet<BodyId>) -> Self {
        Self {
            owned_ships,
            last_seq: None,
            last_received_edges: EdgeCounters::default(),
            pending_edges: EdgeCounters::default(),
            pending: None,
            active: None,
            applied_seq: 0,
        }
    }
}

struct QueuedInput {
    connection_id: u64,
    frame: InputFrame,
}

/// Owns one authoritative server and its deterministic scheduling state.
///
/// There is no async runtime, socket I/O, or wall-clock access in this type.
/// Transport adapters enqueue [`InputFrame`]s; the simulation thread calls
/// [`TickLoop::run_scheduling_opportunity`] to drain and integrate them.
pub struct TickLoop {
    server: Server,
    fixed_dt: f64,
    warp_budget: WarpBudget,
    snapshot_interval_steps: u32,
    max_target_step_ahead: u64,
    connections: BTreeMap<u64, ConnectionState>,
    input_queue: VecDeque<QueuedInput>,
    snapshot_hook: Option<Box<dyn FnMut(&Server, &Snapshot) + Send>>,
    edge_hook: Option<Box<dyn FnMut(&EdgeEvent) + Send>>,
}

impl TickLoop {
    pub fn new(server: Server, config: TickConfig) -> Self {
        let fixed_dt = server.config().dt;
        Self {
            server,
            fixed_dt,
            warp_budget: WarpBudget::new(config.max_steps_per_opportunity),
            snapshot_interval_steps: config.snapshot_interval_steps,
            max_target_step_ahead: config.max_target_step_ahead,
            connections: BTreeMap::new(),
            input_queue: VecDeque::new(),
            snapshot_hook: None,
            edge_hook: None,
        }
    }

    pub fn server(&self) -> &Server {
        &self.server
    }

    pub fn fixed_dt(&self) -> f64 {
        self.fixed_dt
    }

    /// The canonical clock is the world's completed-step count.
    pub fn server_step(&self) -> u64 {
        self.server.world().step_count
    }

    pub fn warp_budget(&self) -> WarpBudget {
        self.warp_budget
    }

    pub fn applied_seq(&self, connection_id: u64) -> Option<u64> {
        self.connections
            .get(&connection_id)
            .map(|connection| connection.applied_seq)
    }

    /// Register ownership before submitting inputs. A body can be owned by
    /// only one connection, which keeps cross-connection input order
    /// deterministic and prevents two clients from writing one ship.
    pub fn register_connection(
        &mut self,
        connection_id: u64,
        owned_ships: Vec<BodyId>,
    ) -> Result<(), InputError> {
        if self.connections.contains_key(&connection_id) {
            return Err(InputError::DuplicateConnection { connection_id });
        }

        let mut owned = BTreeSet::new();
        for body_id in owned_ships {
            let body = self
                .server
                .world()
                .get(body_id)
                .ok_or(InputError::InvalidBody {
                    connection_id,
                    body_id,
                })?;
            if body.kind != Kind::Ship {
                return Err(InputError::InvalidBody {
                    connection_id,
                    body_id,
                });
            }
            if !owned.insert(body_id)
                || self
                    .connections
                    .values()
                    .any(|connection| connection.owned_ships.contains(&body_id))
            {
                return Err(InputError::DuplicateOwnership { body_id });
            }
        }

        self.connections
            .insert(connection_id, ConnectionState::new(owned));
        Ok(())
    }

    /// Queue an input for the next scheduling opportunity. Validation is
    /// deliberately deferred until draining, when sequence high-water marks
    /// and the current server step are known.
    pub fn enqueue_input(&mut self, connection_id: u64, frame: InputFrame) {
        self.input_queue.push_back(QueuedInput {
            connection_id,
            frame,
        });
    }

    /// Install the snapshot production hook. The hook is called after a
    /// completed step, with the updated `applied_seq` prefixes.
    pub fn set_snapshot_hook<F>(&mut self, hook: F)
    where
        F: FnMut(&Server, &Snapshot) + Send + 'static,
    {
        self.snapshot_hook = Some(Box::new(hook));
    }

    pub fn clear_snapshot_hook(&mut self) {
        self.snapshot_hook = None;
    }

    /// Install the discrete-edge hook. Events are emitted before the fixed
    /// step they belong to, at the same deterministic boundary as input
    /// application.
    pub fn set_edge_hook<F>(&mut self, hook: F)
    where
        F: FnMut(&EdgeEvent) + Send + 'static,
    {
        self.edge_hook = Some(Box::new(hook));
    }

    pub fn clear_edge_hook(&mut self) {
        self.edge_hook = None;
    }

    /// Drain queued inputs and run at most the authorized fixed-step budget.
    ///
    /// `requested_warp` is a server-authorized integer step multiplier, not a
    /// duration. Every iteration calls [`Server::tick`] exactly once with
    /// `fixed_dt`; no iteration derives its `dt` from wall time or warp.
    pub fn run_scheduling_opportunity(&mut self, requested_warp: u32) -> TickReport {
        let mut report = TickReport::default();
        self.drain_inputs(&mut report.rejected_inputs);

        // Active levels belong to one authorized opportunity only. Pending
        // inputs survive a zero-step opportunity and can become active later.
        for connection in self.connections.values_mut() {
            connection.active = None;
        }

        let steps = self.warp_budget.grant(requested_warp);
        for _ in 0..steps {
            let next_step = self
                .server_step()
                .checked_add(1)
                .expect("authoritative server step overflow");
            let events = self.activate_due_inputs(next_step);
            self.emit_edges(events);

            let inputs = self.inputs_for_step();
            self.server.tick(self.fixed_dt, &inputs);
            self.mark_applied_inputs();
            report.steps_run += 1;

            if self.snapshot_interval_steps != 0
                && self.server_step() % u64::from(self.snapshot_interval_steps) == 0
            {
                self.emit_snapshot();
                report.snapshots_emitted += 1;
            }
        }

        // Do not carry a thrust level into the next wall-clock input tick.
        for connection in self.connections.values_mut() {
            connection.active = None;
        }
        report
    }

    fn drain_inputs(&mut self, rejections: &mut Vec<InputError>) {
        while let Some(queued) = self.input_queue.pop_front() {
            if let Err(error) = self.accept_input(queued.connection_id, queued.frame) {
                rejections.push(error);
            }
        }
    }

    fn accept_input(&mut self, connection_id: u64, frame: InputFrame) -> Result<(), InputError> {
        Self::validate_input(
            &self.server,
            &self.connections,
            connection_id,
            &frame,
            self.max_target_step_ahead,
        )?;

        let connection = self
            .connections
            .get_mut(&connection_id)
            .expect("validated connection must exist");
        let delta = frame.edges.delta_since(connection.last_received_edges);
        let pending_edges =
            connection
                .pending_edges
                .checked_add(delta)
                .ok_or(InputError::EdgeCounterOverflow {
                    connection_id,
                    seq: frame.seq,
                })?;
        let pending = PendingInput {
            seq: frame.seq,
            target_step: frame.target_step,
            inputs: frame.inputs,
        };

        // All validation and checked arithmetic happen before this mutation,
        // so a rejected frame cannot roll back levels or edge state.
        connection.last_seq = Some(frame.seq);
        connection.last_received_edges = frame.edges;
        connection.pending_edges = pending_edges;
        connection.pending = Some(pending);
        Ok(())
    }

    fn validate_input(
        server: &Server,
        connections: &BTreeMap<u64, ConnectionState>,
        connection_id: u64,
        frame: &InputFrame,
        max_target_step_ahead: u64,
    ) -> Result<(), InputError> {
        let connection = connections
            .get(&connection_id)
            .ok_or(InputError::UnknownConnection { connection_id })?;
        if let Some(last_seq) = connection.last_seq {
            if frame.seq <= last_seq {
                return Err(InputError::StaleSequence {
                    connection_id,
                    seq: frame.seq,
                    last_seq,
                });
            }
        }

        let server_step = server.world().step_count;
        if frame.target_step > server_step.saturating_add(max_target_step_ahead) {
            return Err(InputError::InvalidTargetStep {
                connection_id,
                target_step: frame.target_step,
                server_step,
                max_target_step_ahead,
            });
        }
        if !frame
            .edges
            .is_monotonic_since(connection.last_received_edges)
        {
            return Err(InputError::NonMonotonicEdges {
                connection_id,
                seq: frame.seq,
            });
        }

        let max_thrust = server.config().max_thrust_accel;
        for input in &frame.inputs {
            let Some(body) = server.world().get(input.body_id) else {
                return Err(InputError::InvalidBody {
                    connection_id,
                    body_id: input.body_id,
                });
            };
            if body.kind != Kind::Ship {
                return Err(InputError::InvalidBody {
                    connection_id,
                    body_id: input.body_id,
                });
            }
            if !connection.owned_ships.contains(&input.body_id) {
                return Err(InputError::UnownedBody {
                    connection_id,
                    body_id: input.body_id,
                });
            }
            let thrust = input.thrust;
            let magnitude = thrust.length();
            if !thrust.x.is_finite()
                || !thrust.y.is_finite()
                || !thrust.z.is_finite()
                || !magnitude.is_finite()
                || magnitude > max_thrust
            {
                return Err(InputError::InvalidThrust {
                    connection_id,
                    body_id: input.body_id,
                });
            }
        }
        Ok(())
    }

    /// Activate the newest due pending level for each connection. BTreeMap
    /// iteration makes cross-connection input application order stable.
    fn activate_due_inputs(&mut self, next_step: u64) -> Vec<EdgeEvent> {
        let mut events = Vec::new();
        for (&connection_id, connection) in &mut self.connections {
            let due = connection
                .pending
                .as_ref()
                .is_some_and(|pending| pending.target_step <= next_step);
            if !due {
                continue;
            }
            let pending = connection
                .pending
                .take()
                .expect("due pending input must exist");
            connection.active = Some(ActiveInput {
                seq: pending.seq,
                inputs: pending.inputs,
            });
            events.extend(take_edge_events(connection_id, next_step, connection));
        }
        events
    }

    fn inputs_for_step(&self) -> Vec<ShipInput> {
        let mut inputs = Vec::new();
        for connection in self.connections.values() {
            if let Some(active) = &connection.active {
                inputs.extend(active.inputs.iter().copied());
            }
        }
        inputs
    }

    fn mark_applied_inputs(&mut self) {
        for connection in self.connections.values_mut() {
            let seq = connection.active.as_ref().map(|active| active.seq);
            if let Some(seq) = seq {
                // This is deliberately after Server::tick: arrival alone never
                // changes applied_seq.
                connection.applied_seq = seq;
            }
        }
    }

    fn emit_edges(&mut self, events: Vec<EdgeEvent>) {
        if events.is_empty() || self.edge_hook.is_none() {
            return;
        }
        // Taking the hook avoids holding a mutable borrow of self while the
        // callback runs. The callback cannot re-enter this TickLoop.
        let mut hook = self.edge_hook.take();
        if let Some(hook) = hook.as_mut() {
            for event in &events {
                hook(event);
            }
        }
        self.edge_hook = hook;
    }

    fn emit_snapshot(&mut self) {
        let snapshot = Snapshot {
            server_step: self.server_step(),
            recipients: self
                .connections
                .iter()
                .map(|(&connection_id, connection)| SnapshotRecipient {
                    connection_id,
                    applied_seq: connection.applied_seq,
                })
                .collect(),
        };
        if self.snapshot_hook.is_none() {
            return;
        }
        let mut hook = self.snapshot_hook.take();
        if let Some(hook) = hook.as_mut() {
            hook(&self.server, &snapshot);
        }
        self.snapshot_hook = hook;
    }
}

fn take_edge_events(
    connection_id: u64,
    server_step: u64,
    connection: &mut ConnectionState,
) -> Vec<EdgeEvent> {
    let advances = connection.pending_edges;
    connection.pending_edges = EdgeCounters::default();
    let mut events = Vec::new();
    for (command, advance) in [
        (EdgeCommand::Dock, advances.dock),
        (EdgeCommand::Undock, advances.undock),
        (EdgeCommand::Fire, advances.fire),
    ] {
        if advance != 0 {
            events.push(EdgeEvent {
                connection_id,
                server_step,
                command,
                advance,
            });
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use stellar_physics::Vec3d;

    use super::*;

    fn test_config(max_steps: u32) -> TickConfig {
        TickConfig {
            max_steps_per_opportunity: max_steps,
            snapshot_interval_steps: 0,
            max_target_step_ahead: 100,
        }
    }

    fn make_loop(seed: u64, max_steps: u32) -> TickLoop {
        let server = Server::new(seed);
        let ship = server.ship_id().expect("pocket world has a ship");
        let mut tick_loop = TickLoop::new(server, test_config(max_steps));
        tick_loop
            .register_connection(1, vec![ship])
            .expect("register ship ownership");
        tick_loop
    }

    fn thrust_frame(seq: u64, target_step: u64, body_id: BodyId, x: f64) -> InputFrame {
        InputFrame::new(
            seq,
            target_step,
            vec![ShipInput {
                body_id,
                thrust: Vec3d::new(x, 0.0, 0.0),
            }],
        )
    }

    fn assert_worlds_bitwise_equal(a: &Server, b: &Server) {
        assert_eq!(a.world().step_count, b.world().step_count);
        assert_eq!(
            a.world().sim_time_s.to_bits(),
            b.world().sim_time_s.to_bits()
        );
        assert_eq!(a.world().bodies.len(), b.world().bodies.len());
        for (left, right) in a.world().bodies.iter().zip(&b.world().bodies) {
            assert_eq!(left.id, right.id);
            for (left, right) in [
                (left.position, right.position),
                (left.velocity, right.velocity),
                (left.external_accel, right.external_accel),
            ] {
                assert_eq!(left.x.to_bits(), right.x.to_bits());
                assert_eq!(left.y.to_bits(), right.y.to_bits());
                assert_eq!(left.z.to_bits(), right.z.to_bits());
            }
        }
    }

    fn run_deterministic_script() -> TickLoop {
        let mut tick_loop = make_loop(42, 4);
        let ship = tick_loop.server().ship_id().unwrap();
        for (seq, target_step, x) in [(1, 1, 10.0), (2, 2, -5.0), (3, 3, 20.0)] {
            tick_loop.enqueue_input(1, thrust_frame(seq, target_step, ship, x));
            let report = tick_loop.run_scheduling_opportunity(1);
            assert_eq!(report.steps_run, 1);
            assert!(report.rejected_inputs.is_empty());
        }
        tick_loop
    }

    #[test]
    fn fixed_step_ticks_are_deterministic_and_replayable() {
        let original = run_deterministic_script();
        let independent = run_deterministic_script();

        assert_eq!(original.server_step(), 3);
        assert_eq!(original.server().world().step_count, 3);
        assert_eq!(original.server().input_log().len(), 3);
        assert!(
            original
                .server()
                .input_log()
                .iter()
                .all(|record| record.dt == original.fixed_dt())
        );
        assert_worlds_bitwise_equal(original.server(), independent.server());
        assert_eq!(
            original.server().input_log(),
            independent.server().input_log()
        );

        let replayed = Server::replay_with_config(
            42,
            original.server().config(),
            original.server().input_log(),
        );
        assert_worlds_bitwise_equal(original.server(), &replayed);
    }

    #[test]
    fn warp_is_clamped_to_the_fixed_step_budget() {
        let mut tick_loop = make_loop(7, 3);
        let fixed_dt = tick_loop.fixed_dt();

        let report = tick_loop.run_scheduling_opportunity(u32::MAX);
        assert_eq!(report.steps_run, 3);
        assert_eq!(tick_loop.server_step(), 3);
        assert_eq!(tick_loop.server().input_log().len(), 3);
        assert_eq!(
            tick_loop.server().world().sim_time_s.to_bits(),
            (3.0 * fixed_dt).to_bits()
        );

        let report = tick_loop.run_scheduling_opportunity(2);
        assert_eq!(report.steps_run, 2);
        assert_eq!(tick_loop.server_step(), 5);

        let report = tick_loop.run_scheduling_opportunity(0);
        assert_eq!(report.steps_run, 0);
        assert_eq!(tick_loop.server_step(), 5);
    }

    #[test]
    fn stale_inputs_do_not_roll_back_or_change_applied_seq_on_arrival() {
        let mut tick_loop = make_loop(9, 2);
        let ship = tick_loop.server().ship_id().unwrap();

        tick_loop.enqueue_input(1, thrust_frame(2, 1, ship, 20.0));
        tick_loop.enqueue_input(1, thrust_frame(1, 1, ship, 10.0));
        assert_eq!(tick_loop.applied_seq(1), Some(0));

        let report = tick_loop.run_scheduling_opportunity(1);
        assert_eq!(report.rejected_inputs.len(), 1);
        assert!(matches!(
            report.rejected_inputs[0],
            InputError::StaleSequence { seq: 1, .. }
        ));
        assert_eq!(tick_loop.applied_seq(1), Some(2));
        assert_eq!(tick_loop.server().input_log()[0].inputs[0].thrust.x, 20.0);
    }

    #[test]
    fn snapshot_hook_runs_on_server_step_cadence() {
        let mut config = test_config(5);
        config.snapshot_interval_steps = 2;
        let server = Server::new(11);
        let ship = server.ship_id().unwrap();
        let mut tick_loop = TickLoop::new(server, config);
        tick_loop.register_connection(1, vec![ship]).unwrap();

        let snapshots = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&snapshots);
        tick_loop.set_snapshot_hook(move |server, snapshot| {
            captured.lock().unwrap().push((
                snapshot.server_step,
                server.world().step_count,
                snapshot.recipients.clone(),
            ));
        });

        let report = tick_loop.run_scheduling_opportunity(5);
        assert_eq!(report.steps_run, 5);
        assert_eq!(report.snapshots_emitted, 2);
        let snapshots = snapshots.lock().unwrap();
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].0, 2);
        assert_eq!(snapshots[0].1, 2);
        assert_eq!(snapshots[1].0, 4);
        assert_eq!(snapshots[1].1, 4);
        assert_eq!(snapshots[0].2[0].connection_id, 1);
    }

    #[test]
    fn duplicate_edge_counters_are_consumed_once() {
        let mut tick_loop = make_loop(13, 2);
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        tick_loop.set_edge_hook(move |event| {
            captured.lock().unwrap().push(*event);
        });

        let frame = InputFrame::new(1, 1, vec![]).with_edges(EdgeCounters {
            dock: 1,
            undock: 0,
            fire: 0,
        });
        tick_loop.enqueue_input(1, frame.clone());
        tick_loop.enqueue_input(1, frame);
        let report = tick_loop.run_scheduling_opportunity(1);
        assert_eq!(report.rejected_inputs.len(), 1);
        assert_eq!(
            events.lock().unwrap().as_slice(),
            &[EdgeEvent {
                connection_id: 1,
                server_step: 1,
                command: EdgeCommand::Dock,
                advance: 1,
            }]
        );
    }
}
