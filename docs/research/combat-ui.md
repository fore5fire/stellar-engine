# Combat UI: module/shield status and damage feedback

**Status:** Research specification / implementation contract proposal. No engine
code or test results are claimed by this document.
**Authority:** `docs/research/combat-runtime.md`, with
`docs/adr/0010-ship-modules.md` and the content numbers in
`docs/research/combat-balance.md`. Snapshot and network behavior follows
ADR-0007, ADR-0009, and ADR-0016.
**Scope:** v0.3 ship HUD, module and shield status, hit feedback, destruction,
and the replication seams needed to display authoritative combat state.

## 1. Data flow and ownership

`PhysicsWorld.combat` remains the only authoritative source for module HP,
`online`, shield charge, weapon deadlines, and destruction. The engine combat
adapter is read-only; demo content and renderer code may supply labels,
geometry, and effects, but must not maintain a second combat state or mutate
the world.

At each completed substep, the adapter builds a `ShipCombatView` from the
current `CombatState`, `sim_time_s`, and the returned `DamageResult`s. A useful
view shape is:

```text
ShipCombatView {
    target: BodyId,
    sim_time_s: f64,
    hull: ModuleStatus,
    modules: Vec<ModuleStatus>,       // deterministic display order
    shield_bank_online: bool,
    facings: [ShieldFacingStatus; 4],
    weapons: Vec<WeaponStatus>,       // optional supporting readout
}
ModuleStatus { id, kind, hp, hp_max, online, destroyed }
ShieldFacingStatus {
    facing, charge, max_charge, regen_rate, recharge_delay_s, last_hit_s
}
```

These are presentation view models, not serialized physics records. Damage
numbers and destruction state update at the damage commit. Transient beam,
flash, and impact effects are not snapshot state and must not feed back into
combat.

On an authoritative network client, HUD numbers come from replicated
snapshots and gameplay-consequential events. Cosmetic beam/flash messages may
be lossy; wire data is render-only and never becomes authoritative physics
state.

## 2. Module status

The target panel shows hull HP/max HP and a row for every module record,
including destroyed records while the `ShipRecord` still exists. Each row shows
the stable `ModuleId`, content label/kind, numeric HP/max HP, and one explicit
state:

| State | Authoritative condition | Meaning |
|---|---|---|
| Online | `hp > 0 && online` | Available, subject to its normal role. |
| Offline | `hp > 0 && !online` | Undamaged but gated off; it still contributes mass/volume. |
| Destroyed | `hp == 0` | Clamped to zero HP and offline; retain the record for HUD identity. |

Use `(ModuleRecord.order, ModuleId)` for display order, not render-node or hash
order. Content labels must distinguish repeated module kinds by stable ID or
hardpoint/facing metadata. Internal modules (`radius == 0`) still appear in the
list but get no fabricated targetable hit sphere or world-space hit marker.

Destroyed engines, weapons, reactors, and emitters must be reflected through
their resulting authoritative state: available engine capacity, weapon
availability, power/online state, and shield regeneration. The HUD must not
infer those effects with a separate rules implementation. Weapon rows may also
show cooldown and tube ammo from `WeaponState`.

## 3. Shield status

Show four independent facings in the fixed order **Fore, Aft, Port,
Starboard**. Each facing shows numeric `charge / max_charge`, a bar, effective
`regen_rate`, and recharge state. Any countdown is derived from authoritative
`sim_time_s`, `last_hit_s`, and `recharge_delay_s`; it never uses wall-clock or
render-frame time.

Two different offline conditions must be legible:

- **Shield bank offline:** `ShieldBank.online == false` disables new absorption
  and regeneration while retaining existing charge. Show the bank as offline,
  not as four destroyed emitters.
- **Facing emitter offline/destroyed:** effective regeneration is zero for that
  facing, but absorption still works while the master bank is online. Show
  “recharge suspended,” not “shield offline.”

`last_hit_s` is updated for every positive-damage hit on a facing, including a
fully absorbed hit and a zero-charge overflow hit. The recharge delay therefore
means “since the last incoming hit,” and visual effects do not restart or
otherwise alter it. Existing charge is retained when regeneration stops; the
HUD must not display a decay or bleed effect that the runtime does not have.

## 4. Damage feedback contract

HUD and world feedback consume the resolved `DamageResult`, not a raw
`ContactEvent`, `WeaponHit`, or visual timer. Process results in their
authoritative order and key transient effects by `source_key` so duplicate
snapshot delivery cannot replay an effect.

| Result | Required feedback |
|---|---|
| `shield_absorbed > 0` | Update the facing charge and show shield-absorbed feedback/flash. |
| `overflow > 0` | Also show the **resulting** module/hull damage and update the affected HP rows. |
| No shield absorption, damage remains | Show only the resulting module/hull damage; no shield flash. |
| Destroyed module IDs | Mark the module destroyed and play one module-loss effect. |
| Ship destroyed | Show one destruction/wreck transition; do not keep presenting the old ship as an active combat target. |

`overflow` is damage remaining after shield absorption, not automatically hull
damage: it may damage the selected module first, with only the excess beyond
that module's last HP routed to `Hull`. Display actual module and hull damage
components separately, and never label the original `raw_damage` as hull
damage. A fully absorbed torpedo produces shield feedback only—no hull spark—
even though its ordinary contact impulse still occurred. A raw contact event
without a corresponding `DamageResult` produces no combat damage feedback.

Shield flashes are drawn on the content shield envelope along the
hull → impact → outward ray, using presentation geometry and the authoritative
hull frame/impact data. The envelope is not a collider and causes no
pre-contact interception, reflection, or impulse. Module/hull markers use
content anchors; internal modules must not acquire a visual collision sphere.

Phaser beam travel and impact-flash delay use `range / c` only in the renderer.
A shield flash may share that visual delay, but HP, shield, module, and
destruction readouts update at the authoritative damage commit. No visual
timer may delay, repeat, or change combat state.

## 5. Destruction and replication

Hull death removes the old hull and drops its `ShipRecord`, then creates one
wreck with a fresh `BodyId`. The UI must clear or replace the old active-ship
panel using the transient destruction result and authoritative wreck/body
replacement; it must not resurrect a `ShipRecord` or continue showing combat
modules/shields on the wreck. A wreck has no modules, weapons, shields, or
damageable ship status.

For networking, dynamic module/shield/weapon HUD state belongs in replicated
snapshots, while reliable ordered messages carry gameplay-consequential
removal/destruction events. Body absence alone is not a destruction event.
Cosmetic effects may be lossy, but duplicate effects are suppressed by stable
source identity and HUD corrections arrive from later authoritative snapshots.

## 6. Proposed source seams

```text
crates/stellar-engine/src/combat.rs
               read-only ShipCombatView/DamageResult adapter; no mutation
crates/stellar-demo/
               content labels, HUD widgets, shield envelope, hit/wreck effects
crates/stellar-engine/tests/
               combat UI adapter and replay tests
```

Pure view/feedback functions may have unit tests beside them. Demo scenarios
and network integration tests remain separate from the Bevy-free physics
kernel.

## 7. Acceptance tests

These are proposed tests to add with implementation, not tests already run:

| Test | Required assertion |
|---|---|
| `module_status_preserves_ids_order_and_states` | Online, undamaged-offline, and destroyed rows are distinct; destroyed records remain identifiable; order is `(order, ModuleId)`. |
| `shield_status_separates_bank_and_emitter_offline` | Master-offline retains charge and disables absorption/regeneration; emitter-offline stops only that facing's regeneration. |
| `shield_recharge_readout_uses_simulation_time` | Countdown and recharge state use `sim_time_s`, not wall clock or render frames, and match warp-invariant state. |
| `hud_uses_damage_result_not_raw_contact` | A raw contact alone gives no damage feedback; a resolved full absorption gives shield feedback only; overflow gives the correct module/hull feedback. |
| `fully_absorbed_torpedo_has_no_hull_spark` | Zero module/hull damage and zero overflow produce a shield flash but no hull spark, despite the preserved contact impulse. |
| `overflow_feedback_reports_actual_damage` | Charge 1000 against raw 1200 reports 1000 absorbed and 200 routed onward, not 1200 hull damage. |
| `module_overflow_feedback_is_split_once` | Module HP loss and subsequent Hull overflow are shown with their actual amounts; destruction is emitted once and later dead-module hits route to Hull. |
| `damage_effect_source_key_deduplicates_replay` | Repeated snapshots or duplicate cosmetic delivery do not replay the same transient effect. |
| `renderer_delay_does_not_change_hud_or_replay` | Changing `range / c` visual delay changes no HP, charge, destruction state, or replay result. |
| `shield_flash_geometry_is_presentation_only` | The flash lands on the content envelope for rotated frames; no collider, impulse, or combat state changes are introduced. |
| `ship_destruction_feedback_is_single_and_wreck_inert` | One destruction transition is shown; the old ship is no longer targetable and the wreck exposes no combat module/shield status. |
| `network_cosmetic_loss_does_not_change_hud` | Lost beam/flash messages do not lose authoritative HP/charge state; reliable destruction/removal still arrives. |
| `wire_snapshot_has_combat_hud_state_but_not_save_state` | Dynamic HUD combat state is replicated and budget-tested, while quantized wire data cannot be loaded as authoritative state. |

With implementation, run `cargo test -p stellar-physics` and
`cargo test -p stellar-engine`, the demo `combat`, `shield-hit`, and `wreck`
scenarios, and network loss/duplicate integration tests.
