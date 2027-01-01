//! The compiled-script registry.
//!
//! [`ScriptRegistry`] is a plain, Bevy-free `BTreeMap<String, Arc<AST>>`
//! keyed by asset path (e.g. `scripts/hello.rhai`). Reloads are
//! *validate-then-swap*: a candidate registry is built by compiling every
//! changed script first, and only installed if all of them parse. A bad
//! edit therefore keeps the previous, working version — the game never
//! runs a half-updated set and never panics on a parse error.

use std::collections::BTreeMap;
use std::sync::Arc;

use bevy::prelude::Resource;
use rhai::{AST, Engine, EvalAltResult, ParseError};
use thiserror::Error;

/// Highest script API version this crate accepts (ADR-0013 D3).
/// Scripts declare it in a header comment: `// stellar-script api=1`.
pub const SCRIPT_API_VERSION: u32 = 1;

/// Why a script could not be compiled or run.
#[derive(Debug, Error)]
pub enum ScriptCompileError {
    #[error(
        "script {name:?} is missing the required `// stellar-script api={SCRIPT_API_VERSION}` header"
    )]
    MissingApiHeader { name: String },
    #[error(
        "script {name:?} declares unsupported api={version} (this build supports up to {SCRIPT_API_VERSION})"
    )]
    UnsupportedApiVersion { name: String, version: u32 },
    #[error("failed to parse script {name:?}: {source}")]
    Parse {
        name: String,
        #[source]
        source: ParseError,
    },
    #[error("failed to run script {name:?}: {source}")]
    Runtime {
        name: String,
        #[source]
        source: Box<EvalAltResult>,
    },
    #[error("no compiled script named {0:?}")]
    NotFound(String),
}

/// Name -> compiled AST. Cheap to clone (the ASTs are `Arc`s), which is
/// what makes the validate-then-swap reload pattern practical.
#[derive(Debug, Default, Clone)]
pub struct ScriptRegistry {
    scripts: BTreeMap<String, Arc<AST>>,
}

impl ScriptRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Compile `source` and, only on success, replace the entry for
    /// `name`. On a parse error the previous entry (if any) is kept.
    pub fn load(
        &mut self,
        engine: &Engine,
        name: impl Into<String>,
        source: &str,
    ) -> Result<(), ScriptCompileError> {
        let name = name.into();
        check_api_header(&name, source)?;
        let ast = engine
            .compile(source)
            .map_err(|source| ScriptCompileError::Parse {
                name: name.clone(),
                source,
            })?;
        self.scripts.insert(name, Arc::new(ast));
        Ok(())
    }

    /// Build a candidate registry with `updates` applied. Returns the
    /// candidate only if *every* update compiles; on the first failure
    /// `self` is left untouched and the error is returned. Callers
    /// install the returned candidate with a single assignment, which
    /// is the atomic swap.
    pub fn try_reload_all(
        &self,
        engine: &Engine,
        updates: &[(String, String)],
    ) -> Result<Self, ScriptCompileError> {
        let mut candidate = self.clone();
        for (name, source) in updates {
            candidate.load(engine, name.clone(), source)?;
        }
        Ok(candidate)
    }

    /// Run a compiled script by name. Runtime errors are returned, never
    /// panicked on.
    pub fn run(&self, engine: &Engine, name: &str) -> Result<(), ScriptCompileError> {
        let ast = self
            .scripts
            .get(name)
            .ok_or_else(|| ScriptCompileError::NotFound(name.to_string()))?;
        engine
            .run_ast(ast)
            .map_err(|source| ScriptCompileError::Runtime {
                name: name.to_string(),
                source,
            })?;
        Ok(())
    }
}

/// Validate the `// stellar-script api=N` header every script must
/// carry (ADR-0013 D3): present, well-formed, and no newer than
/// [`SCRIPT_API_VERSION`].
fn check_api_header(name: &str, source: &str) -> Result<(), ScriptCompileError> {
    let header = source.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with("//") && line.contains("stellar-script") && line.contains("api=") {
            Some(line)
        } else {
            None
        }
    });
    let Some(header) = header else {
        return Err(ScriptCompileError::MissingApiHeader {
            name: name.to_string(),
        });
    };
    let version: u32 = header
        .split("api=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| ScriptCompileError::MissingApiHeader {
            name: name.to_string(),
        })?;
    if version > SCRIPT_API_VERSION {
        return Err(ScriptCompileError::UnsupportedApiVersion {
            name: name.to_string(),
            version,
        });
    }
    Ok(())
}

impl ScriptRegistry {
    pub fn get(&self, name: &str) -> Option<&AST> {
        self.scripts.get(name).map(Arc::as_ref)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.scripts.contains_key(name)
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.scripts.remove(name).is_some()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.scripts.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.scripts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }
}

/// Bevy resource holding the currently live [`ScriptRegistry`].
#[derive(Debug, Default, Resource)]
pub struct CompiledScripts(pub ScriptRegistry);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{ScriptStateInner, new_engine};
    use std::sync::{Arc, Mutex};

    fn test_engine() -> Engine {
        let state = Arc::new(Mutex::new(ScriptStateInner::default()));
        new_engine(&state)
    }

    /// Source with the mandatory API header, as a real script file has.
    fn src(body: &str) -> String {
        format!("// stellar-script api=1\n{body}")
    }

    #[test]
    fn valid_script_parses_and_runs() {
        let engine = test_engine();
        let mut registry = ScriptRegistry::new();
        registry
            .load(&engine, "scripts/hello.rhai", &src("log(\"hello\");"))
            .unwrap();
        assert!(registry.contains("scripts/hello.rhai"));
        registry.run(&engine, "scripts/hello.rhai").unwrap();
    }

    #[test]
    fn invalid_script_is_rejected_without_panic_and_keeps_previous() {
        let engine = test_engine();
        let mut registry = ScriptRegistry::new();
        registry
            .load(&engine, "s.rhai", &src("log(\"v1\");"))
            .unwrap();

        // Broken edit: must error, not panic, and must not clobber v1.
        let result = registry.load(&engine, "s.rhai", &src("let x = ;"));
        assert!(result.is_err());
        assert!(registry.contains("s.rhai"));
        registry.run(&engine, "s.rhai").unwrap(); // still the v1 AST
    }

    #[test]
    fn reload_replaces_behaviour() {
        let engine = test_engine();
        let mut registry = ScriptRegistry::new();
        registry
            .load(&engine, "s.rhai", &src("set_thrust(1.0);"))
            .unwrap();
        registry
            .load(&engine, "s.rhai", &src("set_thrust(3.5);"))
            .unwrap();

        // The new AST is what runs now.
        let state = Arc::new(Mutex::new(ScriptStateInner::default()));
        let engine = new_engine(&state);
        registry.run(&engine, "s.rhai").unwrap();
        assert_eq!(state.lock().unwrap().thrust_scale, 3.5);
    }

    #[test]
    fn try_reload_all_is_all_or_nothing() {
        let engine = test_engine();
        let mut registry = ScriptRegistry::new();
        registry
            .load(&engine, "a.rhai", &src("log(\"a1\");"))
            .unwrap();
        registry
            .load(&engine, "b.rhai", &src("log(\"b1\");"))
            .unwrap();

        // One good, one bad: candidate must be rejected wholesale.
        let updates = vec![
            ("a.rhai".to_string(), src("log(\"a2\");")),
            ("b.rhai".to_string(), src("let broken = ;")),
        ];
        let candidate = registry.try_reload_all(&engine, &updates);
        assert!(candidate.is_err());
        // Original registry untouched.
        assert_eq!(registry.len(), 2);

        // All good: candidate carries both updates.
        let updates = vec![
            ("a.rhai".to_string(), src("log(\"a2\");")),
            ("b.rhai".to_string(), src("log(\"b2\");")),
        ];
        let candidate = registry.try_reload_all(&engine, &updates).unwrap();
        assert_eq!(candidate.len(), 2);
        candidate.run(&engine, "a.rhai").unwrap();
        candidate.run(&engine, "b.rhai").unwrap();
    }

    #[test]
    fn missing_or_unsupported_api_header_is_rejected() {
        let engine = test_engine();
        let mut registry = ScriptRegistry::new();

        assert!(matches!(
            registry.load(&engine, "s.rhai", "log(\"x\");"),
            Err(ScriptCompileError::MissingApiHeader { .. })
        ));
        assert!(matches!(
            registry.load(&engine, "s.rhai", "// stellar-script api=99\nlog(\"x\");"),
            Err(ScriptCompileError::UnsupportedApiVersion { .. })
        ));
        assert!(
            registry.is_empty(),
            "rejected scripts must not enter the registry"
        );
    }

    #[test]
    fn running_unknown_script_is_an_error() {
        let engine = test_engine();
        let registry = ScriptRegistry::new();
        assert!(matches!(
            registry.run(&engine, "nope.rhai"),
            Err(ScriptCompileError::NotFound(_))
        ));
    }
}
