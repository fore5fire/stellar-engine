// stellar-script api=1
// spawn_marker.rhai — `on_contact` handler registration example.
//
// The v1 binding API has no `on_contact(...)` *registration* binding
// (only `log`, `get_time`, `set_thrust`, `spawn_marker`), so the
// handler is a script-defined `fn on_contact(other_id, impact_speed)`
// that the game layer dispatches by name. The demonstration call at
// the bottom exercises it on load; editing the coordinates / values
// and saving reloads this script in place.
fn on_contact(other_id, impact_speed) {
    spawn_marker(10.0, 0.0, 0.0);
    set_thrust(1.5);
    log("contact with " + other_id + " at " + impact_speed);
}

on_contact("station.trading_post", 12.5);
