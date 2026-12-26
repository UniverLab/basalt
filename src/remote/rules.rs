//! The exclusion rules of a folder, applied to the objects of a remote source: `.ragignore` at
//! the root, the build folders `node_modules` and `target` at any depth, and, with
//! `respect_gitignore`, each `.gitignore` above a file. The same rules as `scan`.

use std::collections::HashMap;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// The rules of one listing. Built once from the rule objects it found.
#[derive(Debug, Default)]
pub struct Rules {
    ragignore: Option<Gitignore>,
    /// The `.gitignore` matchers, by the folder they sit in (`""` for the root). Empty unless
    /// `respect_gitignore` is set.
    gitignores: HashMap<String, Gitignore>,
}

impl Rules {
    /// Builds the rules from the text of `.ragignore` (if the root has one) and of each
    /// `.gitignore`, given with the folder it sits in. A line that does not parse is left out.
    #[must_use]
    pub fn new(ragignore: Option<&[u8]>, gitignores: &[(String, Vec<u8>)]) -> Self {
        Self {
            ragignore: ragignore.map(|text| matcher("", text)),
            gitignores: gitignores
                .iter()
                .map(|(folder, text)| (folder.clone(), matcher(folder, text)))
                .collect(),
        }
    }

    /// Whether the object at `rel` (with `/` separators) is left out of the collection.
    #[must_use]
    pub fn excludes(&self, rel: &str) -> bool {
        if in_build_folder(rel) {
            return true;
        }
        if self
            .ragignore
            .as_ref()
            .is_some_and(|rules| rules.matched_path_or_any_parents(rel, false).is_ignore())
        {
            return true;
        }
        ancestors(rel).any(|folder| {
            self.gitignores
                .get(folder)
                .is_some_and(|rules| rules.matched_path_or_any_parents(rel, false).is_ignore())
        })
    }
}

/// A matcher of the lines in `text`, anchored at `folder`.
fn matcher(folder: &str, text: &[u8]) -> Gitignore {
    let mut builder = GitignoreBuilder::new(folder);
    for line in String::from_utf8_lossy(text).lines() {
        // A rule that does not parse is left out; the other rules still apply.
        let _ = builder.add_line(None, line);
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Whether a folder on the way to `rel` is a build folder, which the folder source never visits.
fn in_build_folder(rel: &str) -> bool {
    let mut parts: Vec<&str> = rel.split('/').collect();
    parts.pop();
    parts
        .iter()
        .any(|part| matches!(*part, "node_modules" | "target"))
}

/// The folders that contain `rel`, from the root (`""`) down.
fn ancestors(rel: &str) -> impl Iterator<Item = &str> {
    let mut ends: Vec<usize> = vec![0];
    ends.extend(rel.match_indices('/').map(|(index, _)| index));
    ends.into_iter()
        .map(move |end| rel.get(..end).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(ragignore: Option<&str>, gitignores: &[(&str, &str)]) -> Rules {
        let owned: Vec<(String, Vec<u8>)> = gitignores
            .iter()
            .map(|(folder, text)| ((*folder).to_owned(), text.as_bytes().to_vec()))
            .collect();
        Rules::new(ragignore.map(str::as_bytes), &owned)
    }

    #[test]
    fn ragignore_excludes_what_it_names_at_any_depth_below_it() {
        let rules = rules(Some("drafts/\n*.tmp\n"), &[]);
        assert!(rules.excludes("drafts/a.md"));
        assert!(rules.excludes("x.tmp"));
        assert!(!rules.excludes("keep/a.md"));
    }

    #[test]
    fn build_folders_are_left_out_wherever_they_sit() {
        let rules = rules(None, &[]);
        assert!(rules.excludes("node_modules/pkg/readme.md"));
        assert!(rules.excludes("app/target/notes.md"));
        assert!(!rules.excludes("app/targets.md"));
    }

    #[test]
    fn a_gitignore_applies_only_below_its_folder() {
        let with = rules(None, &[("sub", "*.log\n")]);
        assert!(with.excludes("sub/x.log"));
        assert!(!with.excludes("other/x.log"));
        assert!(!with.excludes("sub/x.md"));
    }

    #[test]
    fn no_rules_excludes_nothing_else() {
        let rules = rules(None, &[]);
        assert!(!rules.excludes("a/b.md"));
    }
}
