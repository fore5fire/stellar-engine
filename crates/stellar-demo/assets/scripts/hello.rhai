// stellar-script api=1
// Starter script: loaded from assets/scripts/ by ScriptingPlugin and
// hot-reloaded on edit. The v1 binding is `set_thrust` (the skill's
// `set_thrust_scale` alias does not exist in the crate yet); the demo
// stages the value in ScriptState and applies it at the substep
// boundary in step_physics.
log("hello from stellar-demo scripts/hello.rhai");
set_thrust(1.0);
