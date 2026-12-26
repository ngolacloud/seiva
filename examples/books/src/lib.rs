//! A module on `seiva::orm` (ADR 0063), in the lite shape (ADR 0058): a library that lends
//! its books. Only `infrastructure` names the ORM.

pub mod application;
pub mod domain;
pub mod facade;
pub mod infrastructure;
pub mod interface;
