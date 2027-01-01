// stellar-script api=1
// hello.rhai — minimal script for the Stellar scripting layer.
//
// Copy into `<asset-root>/scripts/hello.rhai` and it hot-reloads with
// the game running. `log` records into ScriptState; the game layer
// decides how to surface it (console, HUD, ...). `set_thrust` is the
// v1 binding name for the thrust-scale knob (the skill's
// `set_thrust_scale` alias does not exist yet).
log("hello from stellar-scripting");
set_thrust(1.5);
let t = get_time();
log("hello: thrust set to 1.5 at t=" + t);
