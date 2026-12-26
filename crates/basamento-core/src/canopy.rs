//! Canopy's personal document setup, read only: which folders it indexes and which
//! exclusions its `ragignore` holds. Nothing here writes to or deletes from Canopy's folder.
//! Used by `import canopy`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};

/// Canopy's settings file, inside its data folder.
pub const CONFIG_FILE: &str = "config.toml";

/// Canopy's global exclusion file, inside its data folder.
pub const RAGIGNORE_FILE: &str = "ragignore";

/// The patterns Canopy uses when its `ragignore` file does not exist.
const DEFAULT_PATTERNS: &[&str] = &[r"^\.", r"~$", r"\.tmp$", r"\.swp$"];

/// What Canopy indexes: its folders, and its exclusion patterns as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canopy {
    /// Folders Canopy indexes.
    pub folders: Vec<PathBuf>,
    /// Glob patterns of the files to include.
    pub patterns: Vec<String>,
}

/// The fields of Canopy's `config.toml` that matter here. Other keys are ignored.
#[derive(Debug, Default, Deserialize)]
struct Settings {
    #[serde(default)]
    rag_personal_dirs: Vec<String>,
    #[serde(default)]
    rag_personal_root: Option<String>,
}

/// Canopy's data folder: `~/.canopy`. `None` when the home folder is unknown.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".canopy"))
}

/// Reads Canopy's configuration in `canopy_dir`. `None` when there is no `config.toml`.
pub fn read(canopy_dir: &Path) -> Result<Option<Canopy>> {
    let config_path = canopy_dir.join(CONFIG_FILE);
    let text = match fs::read_to_string(&config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(Error::Io {
                path: config_path,
                source,
            })
        }
    };
    let settings: Settings = toml::from_str(&text).map_err(|err| Error::Config {
        path: config_path.clone(),
        message: err.message().to_owned(),
    })?;
    Ok(Some(Canopy {
        folders: folders(&settings),
        patterns: patterns(canopy_dir)?,
    }))
}

/// The folders Canopy indexes. The list `rag_personal_dirs` wins; the old single
/// `rag_personal_root` is used only when that list is empty.
fn folders(settings: &Settings) -> Vec<PathBuf> {
    let listed: Vec<String> = if settings.rag_personal_dirs.is_empty() {
        settings.rag_personal_root.iter().cloned().collect()
    } else {
        settings.rag_personal_dirs.clone()
    };
    listed
        .iter()
        .filter(|dir| !dir.trim().is_empty())
        .map(|dir| expand_home(dir.trim()))
        .collect()
}

/// `~/x` becomes `x` under the home folder; any other path is taken as it is.
fn expand_home(text: &str) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().map_or_else(|| PathBuf::from(text), |home| home.join(rest)),
        None => PathBuf::from(text),
    }
}

/// The lines of Canopy's `ragignore`: trimmed, blank lines and `#` comments left out.
/// The defaults apply when the file does not exist.
fn patterns(canopy_dir: &Path) -> Result<Vec<String>> {
    let path = canopy_dir.join(RAGIGNORE_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(DEFAULT_PATTERNS
            .iter()
            .map(|pattern| (*pattern).to_owned())
            .collect()),
        Err(source) => Err(Error::Io { path, source }),
    }
}

/// Basamento's exclusions after translation: the lines for a folder's `.ragignore`, and the
/// patterns that could not be carried over, each with the reason.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Translated {
    /// Translated lines.
    pub lines: Vec<String>,
    /// Lines that could not be translated, each with the reason.
    pub untranslated: Vec<(String, String)>,
}

/// Translates every Canopy pattern with [`translate`]. Duplicate lines appear once.
#[must_use]
pub fn translate_all(patterns: &[String]) -> Translated {
    let mut translated = Translated::default();
    for pattern in patterns {
        match translate(pattern) {
            Ok(Some(line)) => {
                if !translated.lines.contains(&line) {
                    translated.lines.push(line);
                }
            }
            Ok(None) => {}
            Err(reason) => translated.untranslated.push((pattern.clone(), reason)),
        }
    }
    translated
}

/// Turns one Canopy regular expression into a gitignore line for Basamento.
///
/// `Ok(None)` for `^\.`: Basamento never visits hidden files, so nothing needs writing.
/// Canopy matches a regex anywhere in the relative path, so a plain `X` becomes `*X*` (any
/// name containing X), and `X$` becomes `*X` (any name ending in X). Anything else is `Err`
/// with the reason, so the person sees it instead of losing it.
pub fn translate(pattern: &str) -> std::result::Result<Option<String>, String> {
    if pattern == r"^\." {
        return Ok(None);
    }
    let (body, at_end) = match pattern.strip_suffix('$') {
        Some(body) => (body, true),
        None => (pattern, false),
    };
    let literal = literal(body)?;
    Ok(Some(if at_end {
        format!("*{literal}")
    } else {
        format!("*{literal}*")
    }))
}

/// The text of a plain pattern: letters, digits, `-`, `_`, `~`, and `\.` for a dot.
fn literal(body: &str) -> std::result::Result<String, String> {
    let not_plain = || "not a plain pattern".to_owned();
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('.') => out.push('.'),
                _ => return Err(not_plain()),
            },
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '~') => out.push(c),
            _ => return Err(not_plain()),
        }
    }
    if out.is_empty() {
        Err(not_plain())
    } else {
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_files_need_no_line_and_suffixes_become_globs() {
        assert_eq!(translate(r"^\.").expect("hidden"), None);
        assert_eq!(translate(r"~$").expect("backup"), Some("*~".to_owned()));
        assert_eq!(translate(r"\.tmp$").expect("tmp"), Some("*.tmp".to_owned()));
        assert_eq!(translate(r"\.swp$").expect("swp"), Some("*.swp".to_owned()));
    }

    #[test]
    fn a_plain_name_is_carried_over_as_it_is() {
        assert_eq!(
            translate("drafts").expect("name"),
            Some("*drafts*".to_owned())
        );
        assert_eq!(
            translate(r"notes\.v2").expect("dot"),
            Some("*notes.v2*".to_owned())
        );
    }

    #[test]
    fn other_regular_expressions_are_reported_not_guessed() {
        for pattern in [r"^notes", r"a.b", r"(x|y)", "", "$", r"\d+", "my notes"] {
            assert_eq!(
                translate(pattern),
                Err("not a plain pattern".to_owned()),
                "{pattern}"
            );
        }
    }

    #[test]
    fn translate_all_dedupes_and_lists_what_it_cannot_carry() {
        let patterns: Vec<String> = [r"^\.", r"~$", r"~$", r"^notes"]
            .iter()
            .map(|p| (*p).to_owned())
            .collect();
        let translated = translate_all(&patterns);
        assert_eq!(translated.lines, vec!["*~".to_owned()]);
        assert_eq!(
            translated.untranslated,
            vec![(r"^notes".to_owned(), "not a plain pattern".to_owned())]
        );
    }

    #[test]
    fn a_missing_config_is_none() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        assert_eq!(read(dir.path()).expect("read"), None);
    }

    #[test]
    fn a_root_is_used_when_the_list_is_empty() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        fs::write(
            dir.path().join(CONFIG_FILE),
            "rag_personal_root = \"/srv/notes\"\nother = 1\n",
        )
        .expect("config");
        let canopy = read(dir.path()).expect("read").expect("some");
        assert_eq!(canopy.folders, vec![PathBuf::from("/srv/notes")]);
        assert_eq!(canopy.patterns.len(), DEFAULT_PATTERNS.len());
    }

    #[test]
    fn ragignore_lines_skip_blanks_and_comments() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        fs::write(dir.path().join(CONFIG_FILE), "rag_personal_dirs = []\n").expect("config");
        fs::write(
            dir.path().join(RAGIGNORE_FILE),
            "# mine\n\n  drafts  \n\\.bak$\n",
        )
        .expect("ragignore");
        let canopy = read(dir.path()).expect("read").expect("some");
        assert!(canopy.folders.is_empty());
        assert_eq!(
            canopy.patterns,
            vec!["drafts".to_owned(), r"\.bak$".to_owned()]
        );
    }

    #[test]
    fn a_broken_config_is_a_config_error() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        fs::write(dir.path().join(CONFIG_FILE), "rag_personal_dirs = [").expect("config");
        assert!(matches!(read(dir.path()), Err(Error::Config { .. })));
    }
}
