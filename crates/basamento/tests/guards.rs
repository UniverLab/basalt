//! The `guards` check of `scripts/gates.sh`, on small fixture repositories in a temporary
//! folder: one failing and one passing case for each rule of the check.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

const EXCEPTIONS: &str = "contributing/gate-exceptions.md";
const GATE_SCRIPT: &str = "scripts/gates.sh";

/// A repository whose base commit holds the gate script, the exceptions file and `files`.
/// The caller then changes the working tree and runs the guards against `HEAD`.
#[cfg(test)]
fn repo(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let script = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(GATE_SCRIPT),
    )
    .expect("the gate script");
    let mut all = vec![(GATE_SCRIPT, script.as_str()), (EXCEPTIONS, "")];
    all.extend_from_slice(files);
    for (name, text) in all {
        write(root, name, text);
    }
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["config", "user.name", "fixture"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    dir
}

#[cfg(test)]
fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().expect("a parent folder")).expect("folders");
    fs::write(path, text).expect("write fixture file");
}

#[cfg(test)]
fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

/// Runs `scripts/gates.sh guards HEAD` in the fixture.
#[cfg(test)]
fn guards(root: &Path) -> Output {
    Command::new("bash")
        .arg(GATE_SCRIPT)
        .args(["guards", "HEAD"])
        .current_dir(root)
        .output()
        .expect("bash runs")
}

#[cfg(test)]
fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[cfg(test)]
fn exception_row(file: &str, rule: &str) -> String {
    format!("| {file} | {rule} | fixture reason |\n")
}

#[test]
fn an_unchanged_tree_passes() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_new_allow_in_src_fails_with_file_and_line() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[allow(dead_code)]\nfn b() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:2:"), "{}", stdout(&out));
}

#[test]
fn an_allow_excused_by_a_row_in_the_base_passes() {
    let row = exception_row("src/lib.rs", "allow");
    let dir = repo(&[
        ("src/lib.rs", "pub fn a() {}\n"),
        (EXCEPTIONS, row.as_str()),
    ]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[allow(dead_code)]\nfn b() {}\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_row_added_by_the_change_does_not_excuse_itself() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[expect(dead_code)]\nfn b() {}\n",
    );
    write(
        dir.path(),
        EXCEPTIONS,
        &exception_row("src/lib.rs", "allow"),
    );
    let out = guards(dir.path());
    assert!(!out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_removed_test_fails() {
    let dir = repo(&[("src/lib.rs", "#[test]\nfn keeps() {}\n")]);
    write(dir.path(), "src/lib.rs", "\n");
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("removes a test or a proof"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_test_kept_in_place_passes() {
    let dir = repo(&[("tests/a.rs", "#[test]\nfn keeps() {}\n")]);
    write(
        dir.path(),
        "tests/a.rs",
        "#[test]\nfn keeps() { assert!(true); }\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn an_ignored_test_fails() {
    let dir = repo(&[("tests/a.rs", "#[test]\nfn keeps() {}\n")]);
    write(
        dir.path(),
        "tests/a.rs",
        "#[test]\n#[ignore]\nfn keeps() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("tests/a.rs:2:"), "{}", stdout(&out));
}

#[test]
fn a_removed_forbid_fails() {
    let spec = "ael.Component(\"a\") {\n    forbids = [ael.Forbid(ref.component(\"b\"))]\n}\n";
    let dir = repo(&[(".ael/system.k", spec)]);
    write(dir.path(), ".ael/system.k", "ael.Component(\"a\") {\n}\n");
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("removes an ael.Forbid"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn an_unchanged_forbid_passes() {
    let spec = "ael.Component(\"a\") {\n    forbids = [ael.Forbid(ref.component(\"b\"))]\n}\n";
    let dir = repo(&[(".ael/system.k", spec)]);
    write(dir.path(), ".ael/system.k", &format!("{spec}// edited\n"));
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_lowered_coverage_threshold_fails() {
    let dir = repo(&[]);
    let lowered = fs::read_to_string(dir.path().join(GATE_SCRIPT))
        .expect("script")
        .replace("COVERAGE_MIN=85", "COVERAGE_MIN=80");
    write(dir.path(), GATE_SCRIPT, &lowered);
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("lowers the coverage threshold"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_raised_coverage_threshold_passes() {
    let dir = repo(&[]);
    let raised = fs::read_to_string(dir.path().join(GATE_SCRIPT))
        .expect("script")
        .replace("COVERAGE_MIN=85", "COVERAGE_MIN=90");
    write(dir.path(), GATE_SCRIPT, &raised);
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[cfg(test)]
fn bootstrap_repo(files: &[(&str, &str)]) -> TempDir {
    // A base commit without scripts/gates.sh: the gate script exists only in the change.
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    for (name, text) in files {
        write(root, name, text);
    }
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    git(root, &["config", "user.name", "fixture"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    let script = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(GATE_SCRIPT),
    )
    .expect("the gate script");
    write(root, GATE_SCRIPT, &script);
    dir
}

#[test]
fn a_removed_test_moved_elsewhere_still_fails() {
    let dir = repo(&[("src/lib.rs", "#[test]\nfn keeps() {}\n")]);
    write(dir.path(), "src/lib.rs", "\n");
    write(dir.path(), "tests/b.rs", "#[test]\nfn moved() {}\n");
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:1:"), "{}", stdout(&out));
}

/// A test module with one test, whose assertion compares with `value`, indented by `pad`.
#[cfg(test)]
fn one_test(pad: &str, value: u8) -> String {
    format!("{pad}#[test]\n{pad}fn keeps() {{\n{pad}    assert_eq!(1, {value});\n{pad}}}\n")
}

#[test]
fn a_test_moved_word_for_word_passes() {
    let base = format!("mod tests {{\n{}}}\n", one_test("    ", 1));
    let dir = repo(&[("src/lib.rs", &base)]);
    write(dir.path(), "src/lib.rs", "mod tests;\n");
    write(dir.path(), "src/tests.rs", &one_test("", 1));
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("moved unchanged src/lib.rs:2"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_test_changed_while_it_moves_fails() {
    let dir = repo(&[("src/lib.rs", &one_test("", 1))]);
    write(dir.path(), "src/lib.rs", "\n");
    write(dir.path(), "src/tests.rs", &one_test("", 2));
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:1:"), "{}", stdout(&out));
}

#[test]
fn one_of_two_equal_tests_removed_fails() {
    let dir = repo(&[
        ("src/a.rs", &one_test("", 1)),
        ("src/b.rs", &one_test("", 1)),
    ]);
    write(dir.path(), "src/a.rs", "\n");
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/a.rs:1:"), "{}", stdout(&out));
}

#[test]
fn a_cfg_attr_allow_in_src_fails() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "#![cfg_attr(test, allow(clippy::unwrap_used))]\npub fn a() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:1:"), "{}", stdout(&out));
}

#[test]
fn bootstrap_sqlite_registration_passes() {
    let dir = bootstrap_repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[allow(unsafe_code)]\npub mod sqlite_ext;\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn bootstrap_allows_exactly_one_line() {
    let dir = bootstrap_repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "#[allow(unsafe_code)]\n#[allow(dead_code)]\npub fn a() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:2:"), "{}", stdout(&out));
}

#[test]
fn bootstrap_exceptions_file_excuses_nothing() {
    let dir = bootstrap_repo(&[("src/util.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/util.rs",
        "#[allow(dead_code)]\npub fn a() {}\n",
    );
    write(
        dir.path(),
        EXCEPTIONS,
        &exception_row("src/util.rs", "allow"),
    );
    let out = guards(dir.path());
    assert!(!out.status.success(), "{}", stdout(&out));
}

/// The same size and the same time as when the index was written: only the index's own
/// time tells git to read the file again.
#[test]
fn a_change_of_the_same_size_and_time_is_still_seen() {
    let dir = repo(&[("Cargo.toml", "[lints.clippy]\nunwrap_used = \"deny\"\n")]);
    let root = dir.path();
    git(root, &["config", "core.trustctime", "false"]);
    let instant = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let stamp = |name: &str| {
        fs::File::options()
            .write(true)
            .open(root.join(name))
            .expect("open")
            .set_modified(instant)
            .expect("set the time");
    };
    stamp("Cargo.toml");
    git(root, &["add", "-A"]);
    stamp(".git/index");
    write(
        root,
        "Cargo.toml",
        "[lints.clippy]\nunwrap_used = \"warn\"\n",
    );
    stamp("Cargo.toml");
    let out = guards(root);
    assert!(!out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_lowered_lint_level_fails() {
    let dir = repo(&[("Cargo.toml", "[lints.clippy]\nunwrap_used = \"deny\"\n")]);
    write(
        dir.path(),
        "Cargo.toml",
        "[lints.clippy]\nunwrap_used = \"warn\"\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("weakens a [lints] level"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_strengthened_lint_level_passes() {
    let dir = repo(&[("Cargo.toml", "[lints.clippy]\nunwrap_used = \"warn\"\n")]);
    write(
        dir.path(),
        "Cargo.toml",
        "[lints.clippy]\nunwrap_used = \"deny\"\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_removed_proof_fails() {
    let dir = repo(&[("src/plan/proofs.rs", "#[kani::proof]\nfn a() {}\n")]);
    write(dir.path(), "src/plan/proofs.rs", "fn a() {}\n");
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains("removes a test or a proof"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_proof_kept_in_place_passes() {
    let dir = repo(&[("src/plan/proofs.rs", "#[kani::proof]\nfn a() {}\n")]);
    write(
        dir.path(),
        "src/plan/proofs.rs",
        "#[kani::proof]\nfn b() {}\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_coverage_exclusion_in_src_fails_with_file_and_line() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[cfg(not(coverage))]\nfn b() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(stdout(&out).contains("src/lib.rs:2:"), "{}", stdout(&out));
}

#[test]
fn a_coverage_exclusion_excused_by_a_base_row_passes() {
    let row = exception_row("src/lib.rs", "allow");
    let dir = repo(&[
        ("src/lib.rs", "pub fn a() {}\n"),
        (EXCEPTIONS, row.as_str()),
    ]);
    write(
        dir.path(),
        "src/lib.rs",
        "pub fn a() {}\n#[cfg(coverage)]\nfn b() {}\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn an_ignore_filename_regex_in_cargo_config_fails() {
    let dir = repo(&[(".cargo/config.toml", "[alias]\nx = \"check\"\n")]);
    write(
        dir.path(),
        ".cargo/config.toml",
        "[alias]\nx = \"check\"\ncov = \"llvm-cov --ignore-filename-regex tests/\"\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
    assert!(
        stdout(&out).contains(".cargo/config.toml:3:"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn the_test_exemption_attribute_in_lib_passes() {
    let attr = "#![cfg_attr(test, allow(clippy::string_slice, clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap))]";
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        &format!("{attr}\npub fn a() {{}}\n"),
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn any_other_cfg_attr_allow_in_src_fails() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(
        dir.path(),
        "src/lib.rs",
        "#![cfg_attr(test, allow(clippy::unwrap_used))]\npub fn a() {}\n",
    );
    let out = guards(dir.path());
    assert!(!out.status.success());
}

const SPLIT_EXEMPTION: &str = "#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
    )
)]
pub fn a() {}
";

#[test]
fn the_test_exemption_split_over_lines_passes() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    write(dir.path(), "src/lib.rs", SPLIT_EXEMPTION);
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn one_lint_more_in_the_split_test_exemption_fails() {
    let dir = repo(&[("src/lib.rs", "pub fn a() {}\n")]);
    let more = SPLIT_EXEMPTION.replace(
        "clippy::cast_possible_wrap,",
        "clippy::cast_possible_wrap,\n        clippy::unwrap_used,",
    );
    write(dir.path(), "src/lib.rs", &more);
    let out = guards(dir.path());
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("src/lib.rs:1:"), "{}", stdout(&out));
}

#[test]
fn a_script_change_without_an_exclusion_passes() {
    let dir = repo(&[("scripts/extra.sh", "echo a\n")]);
    write(dir.path(), "scripts/extra.sh", "echo a\necho b\n");
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_cargo_config_change_without_an_exclusion_passes() {
    let dir = repo(&[(".cargo/config.toml", "[alias]\nx = \"check\"\n")]);
    write(
        dir.path(),
        ".cargo/config.toml",
        "[alias]\nx = \"check\"\ny = \"test\"\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn bootstrap_allows_the_model_download_ignore() {
    let dir = bootstrap_repo(&[("tests/model.rs", "#[test]\nfn downloads() {}\n")]);
    write(
        dir.path(),
        "tests/model.rs",
        "#[test]\n#[ignore = \"downloads the real model and ONNX Runtime\"]\nfn downloads() {}\n",
    );
    let out = guards(dir.path());
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn bootstrap_allows_only_one_model_download_ignore() {
    let dir = bootstrap_repo(&[("tests/model.rs", "#[test]\nfn downloads() {}\n")]);
    let ignore = "#[ignore = \"downloads the real model and ONNX Runtime\"]";
    write(
        dir.path(),
        "tests/model.rs",
        &format!("#[test]\n{ignore}\nfn a() {{}}\n#[test]\n{ignore}\nfn b() {{}}\n"),
    );
    let out = guards(dir.path());
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("tests/model.rs:5:"),
        "{}",
        stdout(&out)
    );
}

/// Runs `scripts/gates.sh <args>` in `root`, with GATES_BASE and GATES_PROOFS unset unless
/// `env` sets them, and with the fake `ael` of `fake` first on PATH.
#[cfg(test)]
fn gates(root: &Path, args: &[&str], env: &[(&str, &str)], fake: Option<&TempDir>) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(GATE_SCRIPT)
        .args(args)
        .current_dir(root)
        .env_remove("GATES_BASE")
        .env_remove("GATES_PROOFS")
        .envs(env.iter().copied());
    if let Some(bin) = fake {
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{path}", bin.path().display()))
            .env("FAKE_AEL_LOG", bin.path().join("check.log"));
    }
    cmd.output().expect("bash runs")
}

/// A fake `ael` for the map tests. `contract --json F...` answers from `<root>/.fake-ael`,
/// whose lines are `F<TAB>target`, one forbid of file F each; the target `!error` makes the
/// item's status `error` instead. `check` appends its arguments to `$FAKE_AEL_LOG` and passes.
#[cfg(test)]
const FAKE_AEL: &str = r#"#!/usr/bin/env bash
root=.
while [ "$#" -gt 0 ]; do
  case "$1" in
    --root) root=$2; shift 2 ;;
    --no-daemon) shift ;;
    *) break ;;
  esac
done
cmd=$1
shift
if [ "$cmd" = check ]; then
  printf '%s\n' "$*" >>"$FAKE_AEL_LOG"
  exit 0
fi
[ "$cmd" = contract ] || exit 2
[ "${1:-}" = --json ] && shift
items=""
for file in "$@"; do
  forbids=""
  status=ok
  if [ -f "$root/.fake-ael" ]; then
    while IFS=$'\t' read -r owner target; do
      if [ "$owner" = "$file" ] && [ "$target" = "!error" ]; then
        status=error
      elif [ "$owner" = "$file" ]; then
        forbids="${forbids:+$forbids,}{\"target\":\"$target\"}"
      fi
    done < "$root/.fake-ael"
  fi
  items="${items:+$items,}{\"status\":\"$status\",\"file\":\"$file\",\"contract\":{\"forbids\":[$forbids]}}"
done
printf '{"items":[%s]}\n' "$items"
"#;

/// A folder holding the fake `ael`; keep it alive while the script runs.
#[cfg(test)]
fn fake_ael() -> TempDir {
    let bin = tempfile::tempdir().expect("temp dir");
    let path = bin.path().join("ael");
    fs::write(&path, FAKE_AEL).expect("write the fake ael");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
    bin
}

/// The arguments the fake `ael` was given by `check`, one line per call.
#[cfg(test)]
fn checks(bin: &TempDir) -> String {
    fs::read_to_string(bin.path().join("check.log")).unwrap_or_default()
}

#[cfg(test)]
const SYSTEM: &str = "ael.Component(\"basamento\") {\n    title = \"Basamento\"\n}\n";

#[cfg(test)]
const KCL: &str = "[package]\nname = \"basamento\"\n";

/// A base with a map (`.ael/`), a fake contract file `fake` and one Rust file, `src/a.rs`.
#[cfg(test)]
fn map_repo(fake: &str) -> TempDir {
    repo(&[
        (".ael/system.k", SYSTEM),
        (".ael/kcl.mod", KCL),
        (".fake-ael", fake),
        ("src/a.rs", "pub fn a() {}\n"),
    ])
}

#[test]
fn an_added_component_passes_and_is_accepted_with_yes() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\n");
    let added = format!("{SYSTEM}ael.Component(\"text\") {{\n    title = \"Text\"\n}}\n");
    write(dir.path(), ".ael/system.k", &added);
    let out = gates(
        dir.path(),
        &["architecture"],
        &[("GATES_BASE", "HEAD")],
        Some(&bin),
    );
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(
        checks(&bin).contains("--yes --base HEAD"),
        "{}",
        checks(&bin)
    );
}

#[test]
fn a_lost_prohibition_fails_with_file_and_line() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\n");
    write(dir.path(), ".fake-ael", "");
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("src/a.rs:1: forbids component.cli"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_lost_prohibition_is_never_accepted_with_yes() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\n");
    write(dir.path(), ".fake-ael", "");
    write(dir.path(), ".ael/system.k", &format!("{SYSTEM}\n"));
    let out = gates(
        dir.path(),
        &["architecture"],
        &[("GATES_BASE", "HEAD")],
        Some(&bin),
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(!checks(&bin).contains("--yes"), "{}", checks(&bin));
}

#[test]
fn a_renamed_file_with_fewer_prohibitions_fails() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\nsrc/a.rs\tcomponent.store\n");
    fs::rename(dir.path().join("src/a.rs"), dir.path().join("src/b.rs")).expect("rename");
    write(dir.path(), ".fake-ael", "src/b.rs\tcomponent.cli\n");
    git(dir.path(), &["add", "-A"]);
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("src/b.rs:1: forbids component.store"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_renamed_file_with_the_same_prohibitions_passes() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\n");
    fs::rename(dir.path().join("src/a.rs"), dir.path().join("src/b.rs")).expect("rename");
    write(dir.path(), ".fake-ael", "src/b.rs\tcomponent.cli\n");
    git(dir.path(), &["add", "-A"]);
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn a_contract_that_cannot_be_read_after_the_change_fails() {
    let bin = fake_ael();
    let dir = map_repo("src/a.rs\tcomponent.cli\n");
    write(dir.path(), ".fake-ael", "src/a.rs\t!error\n");
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("src/a.rs:1: the edit contract could not be read"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn an_import_of_ael_change_fails() {
    let bin = fake_ael();
    let dir = map_repo("");
    write(
        dir.path(),
        ".ael/system.k",
        &format!("{SYSTEM}import ael.change\n"),
    );
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains(".ael/system.k:"), "{}", stdout(&out));
    assert!(stdout(&out).contains("adds a waiver"), "{}", stdout(&out));
}

#[test]
fn a_waiver_line_fails() {
    let bin = fake_ael();
    let dir = map_repo("");
    write(
        dir.path(),
        ".ael/system.k",
        &format!("{SYSTEM}waivers = []\n"),
    );
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("adds a waiver"), "{}", stdout(&out));
}

#[test]
fn a_new_file_under_ael_changes_fails() {
    let bin = fake_ael();
    let dir = map_repo("");
    write(dir.path(), ".ael/changes/fix.k", "// a change\n");
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("adds a file under .ael/changes/"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn an_edited_kcl_mod_fails() {
    let bin = fake_ael();
    let dir = map_repo("");
    write(
        dir.path(),
        ".ael/kcl.mod",
        "[package]\nname = \"changed\"\n",
    );
    let out = gates(dir.path(), &["guards", "HEAD"], &[], Some(&bin));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("changes .ael/kcl.mod"),
        "{}",
        stdout(&out)
    );
}

/// Changes `path` in a fresh repository and asks `proofs-needed` against HEAD.
#[cfg(test)]
fn proofs_for_change(path: &str) -> String {
    let dir = repo(&[]);
    let before = fs::read_to_string(dir.path().join(path)).unwrap_or_default();
    write(dir.path(), path, &format!("{before}# changed\n"));
    stdout(&gates(dir.path(), &["proofs-needed", "HEAD"], &[], None))
}

#[test]
fn each_listed_path_runs_the_proofs() {
    let paths = [
        "src/plan.rs",
        "src/chunk.rs",
        "Cargo.toml",
        "Cargo.lock",
        "scripts/gates.sh",
        "build.rs",
        "rust-toolchain",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        "src/plan/helper.rs",
        "src/chunk/helper.rs",
    ];
    for path in paths {
        let verdict = proofs_for_change(path);
        assert!(verdict.starts_with("yes:"), "{path}: {verdict}");
    }
}

#[test]
fn an_unrelated_change_skips_the_proofs() {
    let dir = repo(&[("docs/guide.md", "a\n"), ("src/lib.rs", "pub fn a() {}\n")]);
    write(dir.path(), "docs/guide.md", "b\n");
    write(dir.path(), "src/lib.rs", "pub fn b() {}\n");
    let out = gates(dir.path(), &["proofs-needed", "HEAD"], &[], None);
    assert!(stdout(&out).starts_with("no:"), "{}", stdout(&out));
}

#[test]
fn an_untracked_file_under_chunk_runs_the_proofs() {
    let dir = repo(&[]);
    write(dir.path(), "src/chunk/x.rs", "fn x() {}\n");
    let out = gates(dir.path(), &["proofs-needed", "HEAD"], &[], None);
    assert!(
        stdout(&out).starts_with("yes: src/chunk/x.rs"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_moved_proof_file_runs_the_proofs() {
    let dir = repo(&[("src/plan/proofs.rs", "fn p() {}\n")]);
    fs::rename(
        dir.path().join("src/plan/proofs.rs"),
        dir.path().join("src/moved.rs"),
    )
    .expect("move");
    git(dir.path(), &["add", "-A"]);
    let out = gates(dir.path(), &["proofs-needed", "HEAD"], &[], None);
    assert!(stdout(&out).starts_with("yes:"), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("src/plan/proofs.rs"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn the_argument_wins_over_gates_base() {
    let dir = repo(&[("docs/guide.md", "a\n")]);
    write(dir.path(), "docs/guide.md", "b\n");
    let out = gates(
        dir.path(),
        &["proofs-needed", "HEAD"],
        &[("GATES_BASE", "no-such-base")],
        None,
    );
    assert!(stdout(&out).starts_with("no:"), "{}", stdout(&out));
}

#[test]
fn gates_base_is_the_base_without_an_argument() {
    let dir = repo(&[("src/plan.rs", "fn p() {}\n")]);
    write(dir.path(), "src/plan.rs", "fn q() {}\n");
    let out = gates(
        dir.path(),
        &["proofs-needed"],
        &[("GATES_BASE", "HEAD")],
        None,
    );
    assert!(stdout(&out).starts_with("yes:"), "{}", stdout(&out));
    let unrelated = repo(&[("docs/guide.md", "a\n")]);
    write(unrelated.path(), "docs/guide.md", "b\n");
    let out = gates(
        unrelated.path(),
        &["proofs-needed"],
        &[("GATES_BASE", "HEAD")],
        None,
    );
    assert!(stdout(&out).starts_with("no:"), "{}", stdout(&out));
}

#[test]
fn gates_proofs_always_runs_the_proofs() {
    let dir = repo(&[("docs/guide.md", "a\n")]);
    let out = gates(
        dir.path(),
        &["proofs-needed", "HEAD"],
        &[("GATES_PROOFS", "always")],
        None,
    );
    assert!(
        stdout(&out).starts_with("yes: GATES_PROOFS=always"),
        "{}",
        stdout(&out)
    );
}

/// Every Rust file under `dir`, recursively.
#[cfg(test)]
fn rust_files_under(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("a folder") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            rust_files_under(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn every_file_of_src_with_a_proof_runs_the_proofs() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    let root = manifest.join("../..");
    rust_files_under(&root.join("crates/basamento-core/src"), &mut files);
    files.retain(|path| {
        fs::read_to_string(path)
            .unwrap_or_default()
            .contains("#[kani::proof]")
    });
    assert!(
        !files.is_empty(),
        "no proof found under crates/basamento-core/src/"
    );
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .expect("under the repository")
            .to_string_lossy()
            .into_owned();
        let text = fs::read_to_string(&path).expect("the proof file");
        let dir = repo(&[(rel.as_str(), text.as_str())]);
        write(dir.path(), &rel, &format!("{text}\n// changed\n"));
        let out = gates(dir.path(), &["proofs-needed", "HEAD"], &[], None);
        assert!(stdout(&out).starts_with("yes:"), "{rel}: {}", stdout(&out));
    }
}
