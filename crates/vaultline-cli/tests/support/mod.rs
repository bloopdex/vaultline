//! Shared by the integration suites: how a test that cannot run says so.

/// A test whose requirement is missing (a tool, Docker, a platform
/// feature) returns early with a note. The harness still counts that as
/// passed, so where the requirement must exist — CI's Linux job sets
/// `VAULTLINE_TEST_REQUIRE=1` — the skip is a failure instead.
pub fn skip(reason: &str) {
    if std::env::var_os("VAULTLINE_TEST_REQUIRE").is_some() {
        panic!("VAULTLINE_TEST_REQUIRE is set, but this test would skip: {reason}");
    }
    eprintln!("skipping: {reason}");
}
