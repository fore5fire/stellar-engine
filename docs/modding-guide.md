# Stellar Engine modding guide

> **Implementation status:** this repository contains a working scripting
> scaffold, but the full binding surface is not finished. The current
> demo runs scripts from `crates/stellar-demo/assets/scripts/`; the
> examples marked **target API** below come from
> `docs/research/script-bindings.md` and are proposals, not a promise
> that the demo already supports them. Combat and quests are explicitly
> prospective in that research brief. Check the signature and status
> labels before using an example.

## 1. Where content lives

```text
crates/stellar-demo/
  assets/
    scripts/                 # live demo .rhai content
      hello.rhai
      your_scene.rhai
    ...                      # other game assets

crates/stellar-scripting/
  examples/                  # headless test fixtures, not demo content
    hello.rhai
    spawn_marker.rhai
  src/
    asset.rs                 # UTF-8 .rhai asset loader
    bindings.rs              # current core Rhai registrations
    registry.rs              # API-header checks and validate-then-swap
    lib.rs                   # ScriptingPlugin and asset watching
```

The demo's `AssetPlugin` root is `crates/stellar-demo/assets`, so the
asset-server path is `scripts/hello.rhai`, while the repository path is
`crates/stellar-demo/assets/scripts/hello.rhai`. The skill shorthand
`crates/stellar-demo/scripts/` is not the current demo content path.

Every script must contain an API header comment, conventionally on the
first line:

```rhai
// stellar-script api=1

log("My scene script");
set_thrust_scale(1.25);
```

The registry scans comment lines for `stellar-script` and `api=`; a
missing, malformed, or newer-than-supported header rejects the candidate
reload. The current registry supports up to API version 1; scripts should
declare `api=1`, and versions above 1 are rejected.

There is not yet an implemented declarative content-data format or a
separate data-directory convention. Quest definitions, scenario data,
and dialogue trees are planned to be data files; scripts supply logic
and event hooks. When those formats land, keep their assets under the
game asset root rather than putting content Rust in the physics crate.
Do not treat the files in `crates/stellar-scripting/examples/` as
shipped content.

## 2. Rhai language and simulation rules

Rhai 1.x syntax is JavaScript-like: `let`, `fn`, `if`, `for`, arrays
`[]`, and maps `#{}`. There is no `null`; use `()` for unit/absence or a
documented sentinel. String interpolation uses `"value is ${x}"`.

The current engine is configured with strict variables, a maximum of
1,000,000 operations, 64 call levels, and 65,536-character string and
65,536-element array/map limits. Safety is structural: no module resolver
is installed, and no filesystem, network, or process functions are registered. Do not try
to import modules or read files from a content script.

Use SI units in the barycentric simulation frame: positions in metres,
velocities in m/s, acceleration in m/s², and masses in kg. Vectors are
three-element arrays of floats; body ids are integers. Write numeric
parameters as `1.0`, not `1`, when a float is expected. Kind names include
`"star"`, `"planet"`, `"moon"`, `"asteroid"`, and `"ship"`; shield
facings in the proposed API are `"fore"`, `"aft"`, `"port"`, and
`"starboard"`.

Gameplay scripts must not use wall-clock time, frame count, `rand()`, or
ambient randomness. The current binding is `script_random()`, which
returns a deterministic float in `[0.0, 1.0)` from host-owned RNG state.
The research API instead discusses `rng_next()`, `rng_f64()`, and
`rng_range()`; those names are not registered by the current scaffold.

The design rule is that authoritative scripts run only at fixed-step
substep boundaries. Physics mutations are queued and drained in order;
staged tuning is applied before the next substep. The current demo still
runs newly compiled scripts from `Update` and applies only its thrust
scale in `step_physics`, so the full fixed-step/event contract is a
migration goal described in ADR-0013 and `docs/research/script-determinism.md`.

## 3. Hot reload: edit, validate, swap

On native development builds, save a `.rhai` file and the Bevy
`AssetServer` file watcher reloads it. No Rust rebuild or game restart is
needed. The current flow is:

1. `Added`, `Modified`, and `Removed` asset events are collected in a
   frame-coalescing queue.
2. Changed source is compiled into a candidate `ScriptRegistry` with
   strict variables enabled. All changed scripts must pass; one failure
   rejects the whole candidate, leaving the previous live registry
   untouched.
3. A successful candidate replaces `CompiledScripts` as one swap. The
   demo's `run_scripts` then runs the changed registry and logs
   `script reloaded: <asset-path>` after successful execution.
4. A parse/header failure logs `stellar-scripting: rejecting script
   reload: ...`; a runtime failure logs `stellar-scripting: failed to
   run script ...` and does not crash the game.

A web build has no filesystem watcher; scripts are bundled or supplied
as assets and still use the same loader and compile path. Release/watch
policy is an application choice. The intended ADR-0013 behaviour is to
install a validated script set at a fixed-step boundary, preserve
host-owned quest/script state, and never replay `on_load` merely because
a file changed. The current scaffold does not yet implement all of those
state and scheduling guarantees.

Script-local globals and closures are not durable save state. Store any
state that must survive reload through host bindings when that
persistence API is implemented; do not assume a Rhai global will survive.

Validate the scripting crate headlessly with:

```sh
cargo test -p stellar-scripting
```

The hot-reload integration test also exercises a real Bevy file watcher:

```sh
cargo test -p stellar-scripting --test hot_reload
```

## 4. Binding API

### 4.1 What is registered now

The current core registrations in `crates/stellar-scripting/src/bindings.rs`
are scaffolding. They record requests in `ScriptState`; they do not all
have finished host/UI/physics wiring.

| Binding | Current result and meaning |
|---|---|
| `log(text)` | Records a log message. |
| `script_random()` | Deterministic float in `[0.0, 1.0)`. |
| `get_time()` | Simulation time supplied by the host, not wall clock. |
| `get_body(name)` | A map with `id`, `name`, `kind`, `mass`, `radius`, `position`, and `velocity`, or `()` if the host lookup cannot find the body. The default plugin does not install a real lookup yet. |
| `set_thrust_scale(f)` / `set_thrust(f)` | Stages a thrust multiplier; both names are registered. |
| `set_boost_multiplier(f)` | Stages a boost multiplier; finite values must be at least `1.0`. |
| `set_damping(k)` | Stages linear damping; the value must be finite and non-negative. |
| `hud_message(text)` / `hud_message(text, seconds)` | Records a HUD request; the two-argument duration must be finite and positive. |
| `set_objective(text)` / `objective()` | Sets and reads the recorded objective. |
| `on_contact(name_or_fn)` / `on_dock(name_or_fn)` | Records a handler; last registration wins. |
| `on_enter_radius(body, distance, handler)` | Records a trigger by body name or integer id and returns a 1-based handle, or `0` for an invalid distance. |
| `spawn_marker(x, y, z)` | Records a marker request; the demo does not yet render markers. |
| `last_error()` | Returns the most recent binding rejection, or `""` when none. |

Only thrust scale is presently applied by the demo's physics system.
Boost, damping, markers, HUD requests, body lookup, and event dispatch
still need their host integration. In particular, do not interpret a
successful registration call as proof that an event will fire.

### 4.2 Flight

The following uses the bindings that are registered now:

```rhai
// stellar-script api=1

log("Tuning the hauler");
set_thrust_scale(1.25);       // multiplier on base thrust
set_boost_multiplier(4.0);    // recorded; host application is pending
set_damping(0.002);           // recorded; host application is pending

let veyra = get_body("Veyra");
if veyra != () {
    log("Veyra found");
}
```

The proposed research API also defines `base_thrust()`,
`set_base_thrust(a)`, `ship_id()`, and `set_ship_thrust(v, boost)`. These
are target signatures, not additional current registrations. The target
uses `find_body(name) -> int` and id-based body getters, so do not confuse
those with the scaffold's `get_body(name) -> map | ()` convention.

### 4.3 Combat (target API; prospective)

Combat has no completed runtime in the research brief. The following is
the intended future surface, not a currently callable script:

```rhai
// Target API only: combat bindings are not registered yet.
let target = find_body("Target");
set_phaser_damage(30.0);
set_phaser_range(1.0e7);
set_phaser_cooldown(0.2);
fire_phaser(target);
set_shield("fore", 750.0);
launch_torpedo(target);
```

The full proposed surface includes phaser damage/range/cooldown/falloff,
shield capacity/recharge/delay, torpedo speed/burn/launch/damage/lifetime,
and `torpedo_count()`. Setters are staged; firing and launching are
deferred commands. A rejected call returns `false` and records
`last_error()` rather than panicking.

### 4.4 Bodies, scenes, and time (target API)

Scene loading, body spawning, and the id-based body API are proposals in
`docs/research/script-bindings.md`; they are not current demo bindings.
The intended examples are:

```rhai
// Target API only: scene and spawn bindings are not registered yet.
load_scene("pocket");
set_warp(10.0);

let probe = spawn_body(
    "Probe",
    "other",
    100.0,
    1.0,
    [1.0e8, 0.0, 0.0],
    [0.0, 0.0, 0.0]
);
if probe != 0 {
    set_velocity(probe, [0.0, 100.0, 0.0]);
}
```

The proposed scene API also has `current_scene()`, `warp()`,
`warp_step(dir)`, `set_paused(p)`, `sim_time()`, `step_count()`, and
`body_count()`. `load_scene` requests a frame-boundary scene swap; it is
not a filesystem operation. Body spawning returns a pre-allocated id,
but the body materialises only when the deferred queue is drained.

### 4.5 Events

The current scaffold accepts name or function registrations for contact,
docking, and radius triggers:

```rhai
// stellar-script api=1
// Registration syntax exists, but the demo does not dispatch these yet.
fn on_impact(ev) {
    log("Contact received");
}
fn on_docked(ev) {
    hud_message("Docked", 5.0);
}
fn on_near_veyra(ev) {
    log("Near Veyra");
}

on_contact("on_impact");
on_dock("on_docked");
let trigger = on_enter_radius("Veyra", 1.0e6, "on_near_veyra");
```

The research target uses event-map payloads and a four-argument radius
registration (`center_id, radius_m, body_id, handler`). That target API
is different from the current three-argument registration. Its contact
payload contains `a`, `b`, `toi`, `time`, `point`, `normal`,
`relative_speed`, `normal_speed`, `outcome`, `impulse`, `survivor`, and
`absorbed`; docking contains `child`, `carrier`, `port`, and `time`.
The intended target usage is:

```rhai
// Target API only: event dispatch and these payloads are not implemented.
on_contact(|ev| {
    if ev["outcome"] == "impulse" {
        message("Contact", 3.0);
    }
});

on_enter_radius(find_body("Veyra"), 2.0e8, 0, |ev| {
    set_objective("Orbit Veyra");
});
```

Handlers run after a committed substep in the target design. They may
read or queue effects; deferred physics changes affect the following
substep, never the substep that produced the event.

### 4.6 HUD

The current names are `hud_message` and `set_objective`:

```rhai
// stellar-script api=1
hud_message("Welcome to the pocket system");       // default 5 seconds
hud_message("Docking window open", 8.0);
set_objective("Dock with the station");
let current = objective();
```

These calls record presentation requests; final HUD rendering/draining is
still incomplete in the demo. The research API uses `message(text,
duration)` for transient messages, plus `set_objective`, `clear_objective`,
`objective`, and `set_hud_visible`. Do not assume `message` is an alias
for the current `hud_message` until it is registered.

### 4.7 Quests (target API; prospective)

Quest definitions belong in data files, while scripts request transitions.
The proposed state spine is `unavailable -> offered -> active -> complete
| failed`. The target bindings are `quest_offer`, `start_quest`,
`complete_quest`, `fail_quest`, `quest_state`, `is_quest_active`, and
`active_quests`; they are not registered by the current scaffold.

## 5. Errors and diagnostics

There are two different error surfaces in the repository.

### Current scaffold messages

The registry reports errors in forms such as:

```text
script "scripts/hello.rhai" is missing the required `// stellar-script api=1` header
script "scripts/hello.rhai" declares unsupported api=99 (this build supports up to 1)
failed to parse script "scripts/hello.rhai": <Rhai parse error>
failed to run script "scripts/hello.rhai": <Rhai runtime error>
```

Binding validation also records messages such as:

```text
set_thrust_scale: invalid value -1
set_boost_multiplier: invalid value 0.5
set_damping: invalid value -0.1
hud_message: invalid duration 0
on_enter_radius: invalid distance -1
```

Use `last_error()` to read the most recent binding rejection. Compile
errors (including strict-mode undefined variables) block the reload swap;
runtime errors (unknown functions, wrong argument types, bad indices, or
`throw`) are returned and logged without stopping the simulation. The
current formatter logs Rhai's error text rather than a fully implemented
friendly console.

The research error contract proposes designer-facing output in this form:

```text
scripts/combat.rhai:14:9  Unknown function: set_thrust
    14 |   set_thrust(ship, "fast");
         |   ^^^^^^^^^
    hint: did you mean `set_thrust_scale`?
```

That file:line:column, source excerpt, caret, and hint format is the
target presentation in `docs/research/script-errors.md`, not a claim that
the current log already renders it. A successful compile means the file
compiled, not that every runtime path is correct.

## 6. Rhai skill reference

The Rhai authoring reference is:

- `.pi/skills/rhai/SKILL.md`
- mirrored at `.claude/skills/rhai/SKILL.md`

It covers Rhai syntax, sandboxing, fixed-step/determinism rules, binding
conventions, hot-reload workflow, and anti-patterns. The non-negotiable
rules are: use the seeded script RNG rather than ambient randomness;
never mutate physics directly from a script; keep scripts in the content
layer; and treat a binding panic as an engine bug. Where the skill's
older path or shorthand signatures differ from the checked-in code, use
the concrete paths and registrations above and the research document's
explicit status labels.

Related design documents are `docs/adr/0013-scripting-hot-reload.md`,
`docs/research/script-bindings.md`, `docs/research/script-errors.md`, and
`docs/research/script-determinism.md`.

## 7. How to extend bindings

The intended layering is:

- `stellar-engine`: typed, VM-agnostic game operations and binding
  descriptors; it must not depend on Rhai.
- `stellar-scripting`: the Rhai VM, asset loader, registry, reload, and
  generic registration helpers.
- `stellar-demo`: game-specific operations and content under `assets/`.

To add a binding:

1. Define a typed engine operation and a descriptor with its name,
   arity, argument/return types, units, and effect tier (`READ`, `STAGED`,
   `DEFER`, `IMMEDIATE`, or registration). Do not expose `PhysicsWorld`,
   `Body`, Bevy `Entity`, `Transform`, `FrameOrigin`, file I/O, or
   wall-clock access.
2. Validate every argument at the boundary. Return the documented
   sentinel (`false`, `0`, or `""`) and set `last_error()` on rejection;
   never panic because a script supplied bad input.
3. Put physics writes on the deferred FIFO command path and apply them
   at a fixed-substep boundary. Keep staged tuning separate from direct
   world mutation. Presentation requests must never feed physics.
4. Register the Rhai function in the appropriate core or game-specific
   registration path, then add headless tests for valid calls, invalid
   calls, ordering, and reload behaviour. Update the examples and this
   guide when the API lands.
5. Treat additive bindings as compatible. Renaming, removing, or
   changing a binding's meaning or units requires an API-version bump,
   migration note, and a compatibility plan.

If a needed capability is missing, extend the typed binding API rather
than teaching designers to work around the sandbox or mutate engine
internals.
