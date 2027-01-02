# Interest management for 254-body snapshots

- **Status:** Research and proposed specification; no implementation.
- **Scope:** A dedicated authoritative server replicating a 254-body shared
  `PhysicsWorld` to a small co-op session (initially two to four clients).
- **Baseline:** `docs/research/coop.md` and ADR-0016. ADR-0016's absolute,
  focus-relative quantized `StateFrame` is the base format. The delta/keyframe
  proposal in `net-quantization.md` is an alternative, not an adopted wire
  format; adopting it requires a separate ADR and protocol version bump.
- **Inputs read:** `docs/research/coop.md`, `docs/adr/0009-networking.md`,
  `docs/adr/0016-net-protocol.md`, and `docs/research/net-quantization.md`.

## 0. Decision summary

Interest management is **per recipient**, not a session-wide “near any ship”
filter. For each client `i`, the server computes an interest set `I_i` and
optionally different update rates for its members. The server still simulates
all 254 bodies and validates every command; culling replication never culls
physics.

The initial policy is:

1. Give each recipient its own focus body and encode that recipient's snapshot
   relative to that focus.
2. Always replicate the recipient's own ship, current focus, active hail
   target, and other crew ships (as a summary or full body, according to
   priority). Replicate spatially relevant bodies near the focus every
   snapshot and distant bodies at a lower rate or through bounded reliable
   overflow.
3. Use separate enter/exit distances and dwell times so bodies do not flap
   between interest sets.
4. Send static identity on the reliable stream, but send a complete current
   keyframe on interest entry. Send an explicit reliable exit/remove/hide
   notification on interest exit; snapshot absence is not a removal signal.
5. Keep every datagram self-contained and within the negotiated safe size
   (1150 B pre-MTU unless the path negotiation says otherwise). Never fragment
   a QUIC datagram. Drop lower-priority dynamic records or use the bounded
   `ServerStateStream` fallback instead.

These are replication rules only. They do not authorize clients to modify the
world, predict the full N-body system, or use quantized state as a save or
physics input.

## 1. Per-client focus and interest state

For each recipient, the server maintains replication-only state equivalent to:

```text
ClientInterestState {
    focus_body: BodyId,
    active_frame: FrameId,
    near: Set<BodyId>,
    far: Set<BodyId>,
    last_interest_step: u64,
    last_sent_step: u64,
    priority/queue state
}
```

The fields are server bookkeeping unless a particular field is deliberately
added to the wire protocol.

- The default focus is the recipient's own ship. Docking, EVA, a selected
  station, or another validated presentation target may replace it with the
  current focus body/active frame.
- A client may request a presentation focus, but the server validates the
  request and owns the `StateFrame.focus_body`. A client-supplied focus never
  changes authoritative physics or grants access to an unowned body.
- All bodies in one `StateFrame` must use the same focus frame and the same
  `server_step` basis. On a focus change, emit a complete current keyframe,
  reset the client's interpolation basis, and do not interpolate between
  coordinates expressed in different focus frames.
- Interest sets are recomputed independently for each recipient. A body near
  one player must not cause the whole system to be sent to another player.
  Encoding cost is consequently `O(sum_i |I_i|)`, not one shared encoding for
  all recipients; benchmark this cost rather than assuming the old shared-body
  serialization trick still applies.

## 2. Body filtering and priorities

| Class | Recipient-specific rule | Update/transition rule |
|---|---|---|
| Own ship and current focus | Always interested, regardless of distance | Full dynamic state every snapshot; focus is always present in the frame |
| Active hail target | Always interested while the validated hail is active | Keep alive until the hail ends or is authoritatively interrupted |
| Other crew ships | Always interested as a compact summary or body; never culled merely because they are far away | Full near-tier state when relevant; summary/lower rate is permitted only if the gameplay UI does not need full state |
| Spatial near set | Bodies in the focus-relative area of interest, active-frame neighborhood, and mission-relevant area | Every snapshot; high priority for projectiles and combat objects |
| Spatial far set | Bodies inside the outer replication radius but outside the near set | Lower rate, bounded batches, or reliable overflow; presentation interpolation only |
| Outside interest | Bodies outside both radii with no always/mission override | No dynamic updates; explicit exit when previously replicated |
| Owner-only gameplay | That player's quest, reputation, wallet, dialogue, cargo, and private market panels | Only to that player; never include a complete per-player `GameState` in a broadcast snapshot |
| Reliable lifecycle | Spawn, removal, dock/undock, merge, wreck, and other state-corrupting events | Reliable ordered events to recipients that currently need them; never infer lifecycle from snapshot absence |

A camera/frustum test may refine presentation priority, but it must not be the
only source of authority: the server cannot trust an arbitrary client camera
or visibility claim for gameplay. Always, crew, hail, and mission relevance
override spatial culling. Interest filtering is information hiding where
appropriate, **not anti-cheat**; the server validates every command even when
the target is not replicated to a particular client.

Static identity is sent once on the reliable stream only to recipients
authorized to know it. Re-entry may use the cached static identity, but must
still send a fresh complete dynamic keyframe. Private static/gameplay data must
not be leaked by sending an unfiltered session specification.

## 3. Hysteresis and transitions

Hysteresis is maintained separately for each `(recipient, body)` pair. Let `d`
be the authoritative distance from that recipient's focus to the body, with
body radius included where appropriate. `R_near < R_far` are replication
radii chosen from the measured snapshot budget and content, not physics
constants.

Initial proposed defaults, to be tuned by the budget tests:

| Transition | Rule |
|---|---|
| Enter near | `d <= R_near`; high-priority/new objects may enter immediately, otherwise require two consecutive qualifying snapshots |
| Near to far | `d > 1.25 * R_near` continuously for four emitted snapshots |
| Enter far | `d <= R_far`, or the near-to-far transition above |
| Far to none | `d > 1.25 * R_far` continuously for eight emitted snapshots |

Dwell is counted in emitted snapshot intervals and evaluated at authoritative
substep boundaries, never from UDP arrival time or render frame time. Record
`server_step` for diagnostics. New spawns, always-interested objects, active
hail targets, and explicit lifecycle events bypass dwell so they do not become
invisible while a hysteresis timer runs.

A focus change invalidates distance classifications based on the old focus:
recompute the sets, send the required keyframe, and start fresh transition
state. An exit is not a request to delete the authoritative body. It is a
request to stop replicating and explicitly hide/remove only that recipient's
presentation object.

## 4. Bandwidth savings and limits

ADR-0016 measures a naive 254-body quantized snapshot at approximately **5.3
KB** (about 20–21 B per dynamic body, plus attitudes/header). Before transport
overhead, reliable events, chat, saves, and retransmissions:

| Case | Per-client payload | Four-client aggregate |
|---|---:|---:|
| Full 254 at 15 Hz | about 0.64 Mbit/s | about 2.54 Mbit/s |
| Full 254 at 10 Hz | about 0.42 Mbit/s | about 1.70 Mbit/s |
| Illustrative 50-body interest set at 15 Hz | about 0.12 Mbit/s | about 0.48 Mbit/s |

The 50-body row is an arithmetic illustration, not a measured guarantee: at
about 1.0 KB before header/attitude overhead it must still be checked against
the actual datagram limit. It corresponds to roughly an 81% reduction from
full replication.

For actual sets and rates, account for every recipient separately:

```text
egress_bits_per_second =
    8 * sum_over_clients_i(
        sum_over_near_bodies_b(q_b * r_near)
        + sum_over_far_bodies_b(q_b * r_far_b)
        + other_records_and_events
    )

savings_fraction = 1 - measured_egress / full_replication_egress
```

Multi-rate far updates reduce average bandwidth further, but they do not make
an oversized datagram legal. Far updates must be scheduled in bounded,
self-contained datagrams (across snapshots if necessary) or sent through the
reliable overflow path. Reliable overflow is not an unlimited snapshot
firehose: bound its queue and apply backpressure/disconnect policy without
blocking the simulation.

Interest management reduces replication and encoding work, **not** the
server's all-pairs physics cost (approximately `O(B^2)`). Tests must include
worst-case content beyond the original 254 bodies: 4 ships x 24 modules, 32
torpedoes, and 8 markets, plus attitudes, cosmetics, headers, and reliable
events.

## 5. Correctness requirements

1. **Authority is unchanged.** All bodies remain in the server
   `PhysicsWorld`; interest filtering does not change stepping, contacts,
   attachments, destruction, gameplay events, or command validation.
2. **Recipient isolation.** No global near-any-ship union, no cross-recipient
   focus mixing, and no owner-only quest/reputation/wallet/dialogue/cargo/
   private-market data in another client's stream.
3. **Complete entry.** Before relying on later updates, an interested body
   has its authorized static identity and a complete current keyframe. A
   late join or resync uses the exact server-owned `SaveTransfer` path for the
   full f64 state, not a quantized wire snapshot.
4. **Explicit exit.** Interest exit produces an explicit reliable
   remove/hide notification (a proposed `InterestExit` event on the reliable
   control stream, or an equivalent versioned protocol event). A missing body
   in a lossy datagram never causes despawn. Re-entry requires a fresh
   keyframe.
5. **Lifecycle ordering.** Spawn/removal/dock/undock/merge/wreck events are
   reliable and ordered within the control stream. Clients must use event
   ids/`server_step` and stale-frame rules so an old snapshot cannot resurrect
   a removed body. Cross-stream ordering is not assumed.
6. **Datagram safety.** Include tag, header, quantized bodies, attitudes, and
   cosmetics in the size measurement. Every datagram is at most the negotiated
   safe size; no QUIC datagram fragmentation. Overflow drops low-priority
   dynamic records or uses bounded `ServerStateStream` fallback.
7. **Loss and queues.** Unreliable state is latest-wins with bounded per-client
   coalescing. Reliable events cannot be coalesced or dropped. A slow consumer
   must not create an unbounded queue or block the authoritative simulation.
8. **Render-only quantization.** Wire state is never written back to physics,
   saves, replay, or full-world prediction. Far-rate interpolation and any
   later prediction remain presentation-only and subordinate to server
   authority.
9. **Protocol discipline.** New interest lifecycle messages, delta baselines,
   acknowledgements, or changed layouts require an ADR and the appropriate
   `PROTOCOL_VERSION`/ALPN bump; do not accidentally mix ADR-0016 absolute
   snapshots with the alternative delta proposal.

## 6. Required tests

| Test | Required assertion |
|---|---|
| `full_254_budget_baseline` | Measure the pessimistic 254-body encoded size and prove the fallback is exercised when it exceeds the datagram budget; include the worst-case module/torpedo/market records. |
| `per_client_interest_isolation` | Two clients with different foci and distant ships receive different spatial sets; no global union and no owner-only data leakage. |
| `focus_change_keyframe` | Changing `focus_body` produces a complete keyframe in one consistent frame, resets interpolation, and preserves the ADR-0016 quantization error bound. |
| `hysteresis_no_churn` | A body oscillating around an enter/exit threshold does not repeatedly enter/exit during dwell; sustained crossings transition exactly once, while always-interested objects bypass dwell. |
| `interest_entry_exit_lifecycle` | Entry sends static identity plus a complete keyframe before dynamic updates; exit explicitly hides/removes presentation state; absence alone does not despawn; re-entry gets a fresh keyframe. |
| `removed_body_cannot_resurrect` | Reliable removal followed by delayed/duplicate/reordered snapshots cannot recreate the body; event ids and `server_step` are handled correctly. |
| `datagram_size_and_overflow` | Worst-case near/far batches, attitudes, and cosmetics never exceed the negotiated size; no fragmentation occurs, and overflow uses priority dropping or bounded reliable fallback. |
| `bandwidth_accounting` | Synthetic interest sets and rates match the egress formula; measured four-client savings are reported separately from physics cost and encoding cost. |
| `loss_duplicate_reorder_and_slow_consumer` | State coalesces latest-wins, reliable events are preserved exactly once, queues remain bounded, and simulation continues under backpressure. |
| `late_join_and_resync` | Late join receives only authorized static/current state; full resync is the exact server-owned f64 transfer and never decodes wire state into a save. |
| `filtering_does_not_change_authority` | Run the same 254-body world with different recipient interest sets and assert identical authoritative stepping/events and rejection of unowned or unseen commands. |

## 7. Open measurements

The exact `R_near`, `R_far`, far rate, batch size, and dwell values remain
measurement outputs, not claims about the current implementation. Record
snapshot bytes, per-client egress, encoding time, queue high-water marks, and
server tick p95 for the 254-body and worst-case-content scenarios before
freezing the policy. The initial two-to-four-client ceiling is a test/product
limit, not a server capacity guarantee.
