//! The `guards` check of `scripts/gates.sh`, on small fixture repositories in a temporary
//! folder: one failing and one passing case for each rule of the check.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

const EXCEPTIONS: &str = "docs/contributing/gate-exceptions.md";
const GATE_SCRIPT: &str = "scripts/gates.sh";

/// A repository whose base commit holds the gate script, the exceptions file and `files`.
/// The caller then changes the working tree and runs the guards against `HEAD`.
#[cfg(test)]
fn repo(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    let script = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(GATE_SCRIPT))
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
    let script = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(GATE_SCRIPT))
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
