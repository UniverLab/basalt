//! The product's old name is gone from every tracked file: from each file name and from each
//! file's content, in any letter case. Reads the git index of this repository; no network.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The old name, built from two pieces so that this file does not contain it.
#[cfg(test)]
fn old_name() -> String {
    ["bas", "alt"].concat()
}

#[cfg(test)]
fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[cfg(test)]
fn tracked_files() -> Vec<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository_root())
        .args(["ls-files", "-z"])
        .output()
        .expect("run git ls-files");
    assert!(output.status.success(), "git ls-files failed");
    String::from_utf8(output.stdout)
        .expect("tracked file names are UTF-8")
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
fn contains_ignoring_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// One line per place the old name is found: a file name or a file's content.
#[cfg(test)]
fn offenders() -> Vec<String> {
    let name = old_name();
    let needle = name.as_bytes();
    let root = repository_root();
    let mut found = Vec::new();
    for path in tracked_files() {
        if contains_ignoring_case(path.as_bytes(), needle) {
            found.push(format!("{path}: in the file name"));
        }
        let bytes = fs::read(root.join(&path)).unwrap_or_else(|err| panic!("read {path}: {err}"));
        if contains_ignoring_case(&bytes, needle) {
            found.push(format!("{path}: in the content"));
        }
    }
    found
}

#[test]
fn the_old_name_is_in_no_tracked_file_name_or_content() {
    let found = offenders();
    for line in &found {
        println!("{line}");
    }
    assert!(
        found.is_empty(),
        "the old name is still in {} place(s) listed above",
        found.len()
    );
}
