//! The timezone set in Settings, for code that cannot ask Redis when it needs it (log rotation runs
//! before Redis is reachable and on every write). The API publishes it at startup and on each save;
//! until then, and for an unknown name, it is UTC.

use std::sync::RwLock;

static NAME: RwLock<String> = RwLock::new(String::new());

/// Records the IANA name now in effect (`Asia/Tokyo`).
pub fn set(name: &str) {
    *NAME.write().unwrap_or_else(|e| e.into_inner()) = name.trim().to_string();
}

/// The IANA name last published, or `None` before any.
pub fn get() -> Option<String> {
    let name = NAME.read().unwrap_or_else(|e| e.into_inner()).clone();
    (!name.is_empty()).then_some(name)
}
