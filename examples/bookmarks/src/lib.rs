//! The `bookmarks` module, in the **lite** shape (ADR 0058): one crate, the
//! five layers as modules. The layers and their dependency rule are the same
//! as a layered module's — `facade` is the contract (`Bookmarks`), `domain` the
//! rules, `application` the use cases over ports, `infrastructure` the
//! adapters, `interface` the transport — but here the compiler does not refuse
//! a forbidden edge: `seiva lint` does, by reading the paths each layer names.
//! Run it in CI. When the module outgrows one crate, move to the layered shape.

pub mod application;
pub mod domain;
pub mod facade;
pub mod infrastructure;
pub mod interface;
