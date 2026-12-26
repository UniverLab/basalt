//! `import canopy`: plans and applies the import in temporary folders with the fake embedder,
//! and runs the real binary with a temporary HOME. Nothing touches the user's folders or
//! home, and nothing needs the network.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::import::{apply, describe, estimate, plan, Item, Outcome, HEADER, NEXT_STEP};
use basamento_core::registry::Registry;
use basamento_core::{sync_with, Error, Result, SyncReport};
use tempfile::TempDir;

/// A Canopy data folder whose config lists `dirs`, with an optional `ragignore`.
#[cfg(test)]
fn canopy_with(dirs: &[&Path], ragignore: Option<&str>) -> TempDir {
    let canopy = TempDir::new().expect("canopy dir");
    let listed: Vec<String> = dirs
        .iter()
        .map(|d| format!("\"{}\"", d.display()))
        .collect();
    fs::write(
        canopy.path().join("config.toml"),
        format!("rag_personal_dirs = [{}]\n", listed.join(", ")),
    )
    .expect("config");
    if let Some(text) = ragignore {
        fs::write(canopy.path().join("ragignore"), text).expect("ragignore");
    }
    canopy
}

/// A folder under `base` with one Markdown note in it.
#[cfg(test)]
fn note_folder(base: &Path, rel: &str) -> PathBuf {
    let folder = base.join(rel);
    fs::create_dir_all(&folder).expect("folder");
    fs::write(
        folder.join("note.md"),
        "# Note\n\nSome words about the folder.\n",
    )
    .expect("note");
    folder
}

#[cfg(test)]
fn registry_in(base: &Path) -> Registry {
    Registry::load(&base.join("collections.toml")).expect("registry")
}

#[cfg(test)]
fn fake_sync(root: &Path) -> Result<SyncReport> {
    sync_with(root, &mut FakeEmbedder::new(), &mut |_| {})
}

/// Every file under `dir` with its bytes, sorted by path.
#[cfg(test)]
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    collect(dir, &mut found);
    found.sort();
    found
}

#[cfg(test)]
fn collect(dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
    for entry in fs::read_dir(dir).expect("directory") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect(&path, found);
        } else {
            let bytes = fs::read(&path).expect("file");
            found.push((path, bytes));
        }
    }
}

#[test]
fn missing_and_registered_folders_are_skipped_and_the_rest_are_planned() {
    let base = TempDir::new().expect("base");
    let missing = base.path().join("gone");
    let registered = note_folder(base.path(), "registered");
    let fresh = note_folder(base.path(), "fresh");
    let configured = note_folder(base.path(), "configured");
    fs::write(configured.join("basamento.toml"), "").expect("basamento.toml");
    let mut registry = registry_in(base.path());
    registry
        .register("mine", &fs::canonicalize(&registered).expect("canonical"))
        .expect("register");
    let canopy = canopy_with(&[&missing, &registered, &fresh, &configured], None);

    let planned = plan(canopy.path(), &registry)
        .expect("plan")
        .expect("config");

    assert_eq!(planned.items.len(), 4);
    assert!(
        matches!(&planned.items[0], Item::Skip { reason, .. } if reason == "the folder is missing")
    );
    assert!(
        matches!(&planned.items[1], Item::Skip { reason, .. } if reason == "already a collection, named mine")
    );
    assert!(matches!(&planned.items[2], Item::Create { name, .. } if name == "fresh"));
    assert!(
        matches!(&planned.items[3], Item::Skip { reason, .. } if reason == "it already has a basamento.toml")
    );
}

#[test]
fn applying_starts_the_collection_carries_exclusions_and_leaves_canopy_alone() {
    let base = TempDir::new().expect("base");
    let fresh = note_folder(base.path(), "Papers");
    fs::create_dir_all(fresh.join("drafts")).expect("drafts");
    fs::write(fresh.join("drafts").join("skip.md"), "# Draft\n").expect("draft");
    let canopy = canopy_with(&[&fresh], Some("# mine\ndrafts\n\\.bak$\n^\\.\n"));
    let before = snapshot(canopy.path());
    let mut registry = registry_in(base.path());

    let planned = plan(canopy.path(), &registry)
        .expect("plan")
        .expect("config");
    assert_eq!(estimate(&planned).collections, 1, "one folder to create");
    let outcomes = apply(&planned, &mut registry, &mut fake_sync);

    assert_eq!(
        before,
        snapshot(canopy.path()),
        "Canopy's folder is only read"
    );
    match &outcomes[0] {
        Outcome::Imported { name, report, .. } => {
            assert_eq!(name, "papers");
            assert_eq!(report.files_read, 1, "drafts/ is excluded, note.md is read");
        }
        other => panic!("expected an import, got {other:?}"),
    }
    assert!(fresh.join("basamento.toml").is_file());
    let ignore = fs::read_to_string(fresh.join(".ragignore")).expect("ragignore");
    assert!(ignore.contains(HEADER));
    assert!(ignore.contains("*drafts*\n"));
    assert!(ignore.contains("*.bak\n"));
    assert_eq!(registry_in(base.path()).names(), vec!["papers".to_owned()]);
}

#[test]
fn running_the_import_again_changes_nothing() {
    let base = TempDir::new().expect("base");
    let fresh = note_folder(base.path(), "notes");
    let canopy = canopy_with(&[&fresh], Some("\\.tmp$\n"));
    let mut registry = registry_in(base.path());
    let first = plan(canopy.path(), &registry)
        .expect("plan")
        .expect("config");
    apply(&first, &mut registry, &mut fake_sync);
    let after_first = snapshot(base.path());

    let mut again = registry_in(base.path());
    let second = plan(canopy.path(), &again).expect("plan").expect("config");
    assert!(
        second
            .items
            .iter()
            .all(|item| matches!(item, Item::Skip { .. })),
        "every folder is now a collection"
    );
    let outcomes = apply(&second, &mut again, &mut fake_sync);

    assert!(outcomes
        .iter()
        .all(|o| matches!(o, Outcome::Skipped { .. })));
    assert_eq!(
        after_first,
        snapshot(base.path()),
        "a second run writes nothing"
    );
}

#[test]
fn two_folders_with_the_same_name_get_different_collection_names() {
    let base = TempDir::new().expect("base");
    let first = note_folder(base.path(), "a/papers");
    let second = note_folder(base.path(), "b/papers");
    let canopy = canopy_with(&[&first, &second], None);

    let planned = plan(canopy.path(), &registry_in(base.path()))
        .expect("plan")
        .expect("config");

    let names: Vec<&str> = planned
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Create { name, .. } => Some(name.as_str()),
            Item::Skip { .. } => None,
        })
        .collect();
    assert_eq!(names, vec!["papers", "papers-2"]);
}

#[test]
fn a_pattern_that_cannot_be_carried_over_is_listed_with_its_reason() {
    let base = TempDir::new().expect("base");
    let fresh = note_folder(base.path(), "notes");
    let canopy = canopy_with(&[&fresh], Some("^notes\na.b\n"));

    let planned = plan(canopy.path(), &registry_in(base.path()))
        .expect("plan")
        .expect("config");

    assert!(planned.lines.is_empty());
    assert_eq!(planned.untranslated.len(), 2);
    assert_eq!(planned.untranslated[0].0, "^notes");
    assert!(describe(&planned).contains("^notes: not a plain pattern"));
}

#[test]
fn a_failing_folder_is_recorded_and_the_others_still_import() {
    let base = TempDir::new().expect("base");
    let first = note_folder(base.path(), "one");
    let second = note_folder(base.path(), "two");
    let canopy = canopy_with(&[&first, &second], None);
    let mut registry = registry_in(base.path());
    let planned = plan(canopy.path(), &registry)
        .expect("plan")
        .expect("config");

    let mut calls = 0;
    let outcomes = apply(&planned, &mut registry, &mut |root| {
        calls += 1;
        if calls == 1 {
            Err(Error::Busy)
        } else {
            fake_sync(root)
        }
    });

    assert!(matches!(&outcomes[0], Outcome::Failed { .. }));
    assert!(matches!(&outcomes[1], Outcome::Imported { .. }));
}

#[test]
fn no_canopy_configuration_plans_nothing() {
    let base = TempDir::new().expect("base");
    let empty = TempDir::new().expect("empty canopy folder");

    let planned = plan(empty.path(), &registry_in(base.path())).expect("plan");

    assert_eq!(planned, None);
}

/// Runs the binary with `home` as the user's home and a Basamento home inside it.
#[cfg(test)]
fn import_run(home: &Path, args: &[&str], answer: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_basamento"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("BASAMENTO_HOME", home.join(".basamento-home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("basamento runs");
    let mut input = child.stdin.take().expect("stdin");
    if let Some(text) = answer {
        input.write_all(text.as_bytes()).expect("answer");
    }
    drop(input);
    child.wait_with_output().expect("output")
}

#[cfg(test)]
fn stdout_of(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

#[test]
fn the_command_without_canopy_says_so_and_exits_zero() {
    let home = TempDir::new().expect("home");

    let output = import_run(home.path(), &["import", "canopy"], None);

    assert!(output.status.success());
    let text = stdout_of(&output);
    assert!(text.contains("No Canopy configuration found, so there is nothing to import."));
    assert!(!home.path().join(".basamento-home").exists());
}

#[test]
fn dry_run_shows_the_plan_and_writes_nothing() {
    let home = TempDir::new().expect("home");
    let folder = note_folder(home.path(), "notes");
    write_home_config(home.path(), &[&folder]);

    let output = import_run(home.path(), &["import", "canopy", "--dry-run"], None);

    assert!(output.status.success());
    let text = stdout_of(&output);
    assert!(text.contains("becomes the collection notes"));
    assert_eq!(text.lines().last(), Some(NEXT_STEP));
    assert!(!folder.join("basamento.toml").exists());
    assert!(!home
        .path()
        .join(".basamento-home")
        .join("collections.toml")
        .exists());
}

#[test]
fn declining_the_question_changes_nothing() {
    let home = TempDir::new().expect("home");
    let folder = note_folder(home.path(), "notes");
    write_home_config(home.path(), &[&folder]);

    let output = import_run(home.path(), &["import", "canopy"], Some("n\n"));

    assert!(output.status.success());
    assert!(stdout_of(&output).contains("Nothing was changed."));
    assert!(!folder.join("basamento.toml").exists());
}

/// Writes Canopy's config into `home/.canopy`, listing `dirs`.
#[cfg(test)]
fn write_home_config(home: &Path, dirs: &[&Path]) {
    let canopy = home.join(".canopy");
    fs::create_dir_all(&canopy).expect("canopy folder");
    let listed: Vec<String> = dirs
        .iter()
        .map(|d| format!("\"{}\"", d.display()))
        .collect();
    fs::write(
        canopy.join("config.toml"),
        format!("rag_personal_dirs = [{}]\n", listed.join(", ")),
    )
    .expect("config");
}
