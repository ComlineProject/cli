//! Following what a running process records of its connections (`comline trace`).
//!
//! The process only writes records to memory it shares. All else is done here:
//!
//! - [`watch`] reads the records and puts calls and their replies together.
//! - [`names`] finds what a call's numbers are called, in a package's schemas.
//! - [`latency`] adds up how often each call happens and how long it takes.
//! - [`view`] writes it all out, and [`metrics`] adds it up for Prometheus.

pub mod latency;
pub mod metrics;
pub mod names;
pub mod view;
pub mod watch;
