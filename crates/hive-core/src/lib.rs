//! Vendor-neutral core of hivectl.
//!
//! Everything in this crate is independent of any access-point vendor and of
//! the SSH library: drivers depend on it, the transport implements its
//! [`Session`] trait, and the CLI glues them together.
//!
//! * [`model`] – neutral model (`DeviceConfig`, `Radio`, `Ssid`, `Channel`, …)
//! * [`capabilities`] – what a given model/firmware can do
//! * [`driver`] – the [`Driver`] trait every vendor implements
//! * [`session`] – the [`Session`] trait implemented by transports
//! * [`diff`] / [`plan`] – neutral diff and step-based plans
//! * [`executor`] – applies a plan (verify, rollback, session drop, commit)
//! * [`layers`] – `global → group → device` desired-state merge
//! * [`inventory`] – devices, groups, tags and target selectors
//! * [`channels`] – automatic non-overlapping channel plan
//! * [`registry`] – compile-time driver registry and auto-detection
//! * [`alerts`] – monitoring alerts computed from collected metrics

pub mod alerts;
pub mod capabilities;
pub mod channels;
pub mod diff;
pub mod driver;
pub mod executor;
pub mod inventory;
pub mod layers;
pub mod model;
pub mod plan;
pub mod registry;
pub mod secret;
pub mod session;

#[cfg(feature = "mock")]
pub mod mock;

pub use capabilities::{BandCapabilities, Capabilities, Feature};
pub use driver::{Driver, DriverError};
pub use model::*;
pub use plan::{Command, Effect, Phase, Plan, Rollback, Step, Unsupported, Verify};
pub use registry::Registry;
pub use session::{CliProfile, Session, SessionError, SshAlgorithms};
