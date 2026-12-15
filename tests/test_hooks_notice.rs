//! D-144 (LZ-11 residual): `panic_containment` needs the `test-hooks`
//! feature, so plain `cargo test` leaves it out. This placeholder makes that
//! visible as an ignored test instead of a silent omission.

#[cfg(not(feature = "test-hooks"))]
#[test]
#[ignore = "panic_containment needs the test-hooks feature: run cargo test --all-features"]
fn panic_containment_needs_test_hooks() {}
