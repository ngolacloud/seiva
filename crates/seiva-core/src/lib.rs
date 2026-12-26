//! The core of the Delonix Seiva framework: what a module's `facade` and
//! `application` are written against (ADR 0061).
//!
//! | module | holds |
//! | --- | --- |
//! | [`ports`] | the capabilities a use case asks for: `UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator` |
//! | [`wire`] | what travels on the wire: `Validate`, `Problem`, the request context `Ctx` |
//! | [`contract`], [`schema`], [`event`], [`id`] | the descriptors [`facade`] and [`WireSchema`] generate |
//! | [`cqrs`] | commands, queries and the mediator |
//! | [`password`] | the policy for a new password |
//! | [`git`] | git as a port |
//! | `testing` | in-memory doubles, behind the feature of the same name |
//!
//! It performs no I/O, and no runtime, transport or driver is in its dependency
//! tree (ADR 0056 D2).

#![forbid(unsafe_code)]

// The macros emit `::seiva_core::…`, which has to resolve in here too.
extern crate self as seiva_core;

pub mod contract;
pub mod cqrs;
pub mod event;
pub mod git;
pub mod id;
pub mod password;
pub mod ports;
pub mod schema;
pub mod wire;

#[cfg(feature = "testing")]
pub mod testing;

pub use id::WireId;
pub use seiva_macros::{facade, WireSchema};

/// Re-exported for the code the macros generate.
#[doc(hidden)]
pub use inventory;
/// Re-exported for the code the macros generate.
#[doc(hidden)]
pub use serde_json;
