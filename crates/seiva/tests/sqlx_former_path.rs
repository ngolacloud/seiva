//! `seiva::sqlx`, the path of 0.6, still names the same items (ADR 0062). It goes with the
//! deprecated module.
#![cfg(feature = "sqlx")]
#![allow(deprecated)]

#[test]
fn the_former_path_names_the_same_types() {
    fn same<T>(_: fn(T), _: fn(T)) {}
    same(
        |_: seiva::sqlx::SqlxUnitOfWork| (),
        |_: seiva::persistence::sqlx::SqlxUnitOfWork| (),
    );
    same(
        |_: seiva::sqlx::rls::RlsConfig| (),
        |_: seiva::persistence::sqlx::rls::RlsConfig| (),
    );
}
