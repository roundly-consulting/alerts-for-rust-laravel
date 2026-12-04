//! The package's events, with the PHP twin's names and payloads. They are dispatched at once,
//! like the PHP events (which don't wait for a commit).

use laravel::event::Event;

use crate::models::Alert;

/// An alert opened, or an open alert failed again past the flap gate (not dispatched while a
/// silence covers the row).
#[derive(Debug, Clone, Event)]
#[event(at_dispatch)]
pub struct HealthCheckFailed {
    /// The open alert.
    pub alert: Alert,
}

/// An open alert recovered after the confirmed healthy runs (not dispatched while muted).
#[derive(Debug, Clone, Event)]
#[event(at_dispatch)]
pub struct HealthCheckRecovered {
    /// The recovered alert.
    pub alert: Alert,
}

/// An open alert moved up the escalation policy.
#[derive(Debug, Clone, Event)]
#[event(at_dispatch)]
pub struct HealthCheckEscalated {
    /// The alert.
    pub alert: Alert,
    /// The level it left.
    pub from_level: i64,
    /// The level it reached.
    pub to_level: i64,
}
