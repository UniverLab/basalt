//! `init` in a folder the user cannot write to.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

#[cfg(unix)]
#[test]
fn init_in_a_read_only_folder_reports_the_folder_and_writes_nothing() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use basamento_core::{init, Error};
    use tempfile::TempDir;

    let dir = TempDir::new().expect("temp dir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).expect("read only");

    let result = init(dir.path());
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("restored");
    if result.is_ok() {
        // Running as root: permissions do not stop writing, so there is nothing to test.
        return;
    }

    match result.expect_err("init must fail") {
        Error::Io { path, .. } => assert_eq!(path, dir.path().join(".basamento")),
        other => panic!("expected an Io error, got {other:?}"),
    }
    assert!(!dir.path().join("basamento.toml").exists());
    assert!(!dir.path().join(".basamento").exists());
}
