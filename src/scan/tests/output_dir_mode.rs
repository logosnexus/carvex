use super::*;
use std::os::unix::fs::PermissionsExt;

fn warns(mode: u32) -> bool {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
    insecure_output_dir_warning(dir.path()).is_some()
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn a_group_or_world_writable_output_directory_is_reported() {
    for mode in [0o700, 0o750, 0o755, 0o555] {
        assert!(!warns(mode), "mode {mode:04o} must not warn");
    }
    // Another user (group member or anyone) can create entries: warn,
    // sticky or setgid or not.
    for mode in [0o770, 0o775, 0o707, 0o757, 0o777, 0o1777, 0o2775] {
        assert!(warns(mode), "mode {mode:04o} must warn");
    }
}

#[test]
fn a_directory_created_for_the_run_is_never_group_or_world_writable() {
    // Whatever umask this test process runs under: the requested mode is
    // 0o700 (D-196) and a umask only removes bits.
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a").join("b");
    prepare_output_dir(&nested, false).unwrap();
    for created in [dir.path().join("a"), nested.clone()] {
        let mode = mode_of(&created);
        assert_eq!(mode & 0o022, 0, "{created:?} is {mode:04o}");
        assert_eq!(mode & !0o700, 0, "{created:?} is wider than 0700");
    }
    assert!(insecure_output_dir_warning(&nested).is_none());
}

#[test]
fn an_existing_output_directory_keeps_its_mode() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o775)).unwrap();
    prepare_output_dir(dir.path(), false).unwrap();
    assert_eq!(mode_of(dir.path()), 0o775);
}

#[test]
fn a_missing_or_non_directory_output_path_is_not_reported() {
    let dir = tempfile::tempdir().unwrap();
    assert!(insecure_output_dir_warning(&dir.path().join("absent")).is_none());
    let file = dir.path().join("plain");
    fs::write(&file, b"x").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(insecure_output_dir_warning(&file).is_none());
}
