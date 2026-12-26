//! The reference documents and the program agree: every command, option and configuration key
//! the program has is documented, and the documents name nothing the program does not have.
//! Runs the real binary in temporary folders; no network, and nothing is read from the home.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_basamento");

/// Options every command has from clap, which the reference does not list one by one.
const IMPLICIT: &[&str] = &["help", "version"];

#[cfg(test)]
fn reference(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// The text inside each backtick pair, and each fenced block: the odd pieces of a split on
/// backticks. A fence is three backticks, so its body falls on the inside pieces too.
fn inside_backticks(text: &str) -> impl Iterator<Item = &str> {
    text.split('`').skip(1).step_by(2)
}

/// True when `flag` occurs in `text` and is not the start of a longer word such as `--names`.
fn mentions(text: &str, flag: &str) -> bool {
    text.match_indices(flag).any(|(at, _)| {
        let next = text
            .get(at + flag.len()..)
            .and_then(|rest| rest.chars().next());
        !matches!(next, Some(c) if c.is_ascii_alphanumeric() || c == '-')
    })
}

/// The word that follows each `basamento ` in `segment`.
fn words_after_program(segment: &str) -> Vec<String> {
    segment
        .match_indices("basamento ")
        .map(|(at, prefix)| {
            segment
                .get(at + prefix.len()..)
                .unwrap_or_default()
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect()
        })
        .filter(|word: &String| !word.is_empty())
        .collect()
}

/// The long options written in `segment`, without the dashes.
fn long_flags_in(segment: &str) -> Vec<String> {
    segment
        .match_indices("--")
        .filter(|(at, _)| {
            !segment
                .get(..*at)
                .and_then(|before| before.chars().last())
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        .map(|(at, _)| {
            segment
                .get(at + 2..)
                .unwrap_or_default()
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                .collect::<String>()
        })
        .filter(|flag| flag.starts_with(|c: char| c.is_ascii_lowercase()))
        .collect()
}

/// The output of `basamento <path> --help`.
#[cfg(test)]
fn help(path: &[String]) -> String {
    let output = Command::new(BIN)
        .args(path)
        .arg("--help")
        .output()
        .expect("basamento runs");
    String::from_utf8(output.stdout).expect("help is UTF-8")
}

/// The lines under a clap heading such as `Commands:`, up to the next blank line.
fn section<'a>(text: &'a str, heading: &str) -> Vec<&'a str> {
    text.lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .collect()
}

/// The subcommand names of a help text, without clap's own `help`.
fn subcommands(text: &str) -> Vec<String> {
    section(text, "Commands:")
        .into_iter()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_owned)
        .collect()
}

/// The long options of a help text, without the dashes and clap's own ones.
fn options(text: &str) -> Vec<String> {
    section(text, "Options:")
        .into_iter()
        .filter_map(|line| {
            let line = line.trim_start();
            line.starts_with('-').then(|| {
                line.split(", ")
                    .find(|part| part.starts_with("--"))
                    .and_then(|part| part.split_whitespace().next())
                    .map(|flag| flag.trim_start_matches("--").to_owned())
            })?
        })
        .filter(|flag| !IMPLICIT.contains(&flag.as_str()))
        .collect()
}

/// Every subcommand path (`cache prune`) and every long option of the program, found by
/// asking each command for its help.
fn program(path: &[String], paths: &mut Vec<String>, flags: &mut BTreeSet<String>) {
    let text = help(path);
    flags.extend(options(&text));
    for name in subcommands(&text) {
        let mut next = path.to_vec();
        next.push(name);
        paths.push(next.join(" "));
        program(&next, paths, flags);
    }
}

#[test]
fn every_command_and_option_is_in_the_command_reference_and_the_reverse() {
    let mut paths = Vec::new();
    let mut flags = BTreeSet::new();
    program(&[], &mut paths, &mut flags);
    assert!(paths.contains(&"cache prune".to_owned()), "found {paths:?}");
    assert!(flags.contains("json"), "found {flags:?}");

    let doc = reference("commands.md");
    // Only code counts as documented: inline code and fenced blocks, never plain prose.
    let code: Vec<&str> = inside_backticks(&doc).collect();
    for path in &paths {
        let phrase = format!("basamento {path}");
        assert!(
            code.iter().any(|segment| mentions(segment, &phrase)),
            "`{phrase}` is not in commands.md as code"
        );
    }
    for flag in &flags {
        let spelled = format!("--{flag}");
        assert!(
            code.iter().any(|segment| mentions(segment, &spelled)),
            "`{spelled}` is not in commands.md as code"
        );
    }

    let top: BTreeSet<&str> = paths
        .iter()
        .filter_map(|path| path.split(' ').next())
        .collect();
    for segment in inside_backticks(&doc) {
        for word in words_after_program(segment) {
            assert!(
                top.contains(word.as_str()),
                "commands.md names `basamento {word}`, which the program does not have"
            );
        }
        for flag in long_flags_in(segment) {
            assert!(
                flags.contains(&flag) || IMPLICIT.contains(&flag.as_str()),
                "commands.md names `--{flag}`, which no command of the program has"
            );
        }
    }
}

/// The keys `init` writes: a `key =` at the start of a line, commented or not.
fn template_keys(toml: &str) -> BTreeSet<String> {
    toml.lines()
        .filter_map(|line| {
            let body = line.trim_start().trim_start_matches('#').trim_start();
            let key: String = body
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let rest = body.get(key.len()..)?.trim_start();
            (!key.is_empty() && rest.starts_with('=')).then_some(key)
        })
        .collect()
}

/// The key of each table row of the reference: the first backticked word of `| \`key\` |`.
fn table_keys(doc: &str) -> BTreeSet<String> {
    doc.lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|row| row.split('`').next())
        .map(str::to_owned)
        .collect()
}

/// The sections to probe, each with the lines that select a variant of it (a source type, a
/// store type, a provider). Every variant has its own accepted keys.
const PROBES: &[(&str, &[&str])] = &[
    ("[source]", &[]),
    ("[source]", &["type = \"s3\""]),
    ("[source]", &["type = \"azblob\""]),
    ("[source]", &["type = \"gdrive\""]),
    ("[parse]", &[]),
    ("[chunk]", &[]),
    ("[embed]", &[]),
    ("[embed]", &["provider = \"openai\""]),
    ("[embed]", &["provider = \"ollama\""]),
    ("[store]", &[]),
    ("[store]", &["type = \"pgvector\""]),
    ("[store]", &["type = \"qdrant\""]),
    ("[retrieve]", &[]),
    ("[eval]", &[]),
];

/// The keys the program accepts in one section, read from its own refusal: an unknown key
/// stops `config` with a message that lists the accepted keys.
#[cfg(test)]
fn accepted_keys(header: &str, lines: &[&str]) -> BTreeSet<String> {
    let dir = TempDir::new().expect("temp dir");
    let home = dir.path().join(".home");
    let mut toml = format!("{header}\n");
    for line in lines {
        toml.push_str(line);
        toml.push('\n');
    }
    toml.push_str("zzz_probe = 1\n");
    fs::write(dir.path().join("basamento.toml"), toml).expect("write the probe");
    let output = Command::new(BIN)
        .arg("config")
        .current_dir(dir.path())
        .env("BASAMENTO_HOME", &home)
        .env("HOME", &home)
        .output()
        .expect("basamento runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let list = stderr
        .split("accepted keys: ")
        .nth(1)
        .unwrap_or_else(|| panic!("no accepted keys listed for {header}: {stderr}"));
    // The list ends at the first full stop; the rest of the message is advice.
    list.split(". ")
        .next()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .split(", ")
        .map(|key| key.trim().to_owned())
        .collect()
}

/// Every key the program accepts, in any section and variant.
#[cfg(test)]
fn program_keys() -> BTreeSet<String> {
    PROBES
        .iter()
        .flat_map(|(header, lines)| accepted_keys(header, lines))
        .collect()
}

#[test]
fn every_configuration_key_the_program_accepts_is_in_the_config_reference_and_the_reverse() {
    let program = program_keys();
    assert!(program.contains("rerank_candidates"), "found {program:?}");
    assert!(program.contains("bucket"), "found {program:?}");
    assert_eq!(table_keys(&reference("config.md")), program);
}

#[test]
fn every_key_of_the_init_template_is_one_the_program_accepts() {
    let dir = TempDir::new().expect("temp dir");
    let home = dir.path().join(".home");
    let output = Command::new(BIN)
        .arg("init")
        .current_dir(dir.path())
        .env("BASAMENTO_HOME", &home)
        .env("HOME", &home)
        .output()
        .expect("basamento runs");
    assert!(output.status.success(), "init failed: {output:?}");
    let toml = fs::read_to_string(dir.path().join("basamento.toml")).expect("init writes the file");

    // `docx` is an example extension under `[parse.commands]`, which takes any extension, so it
    // is not a key of `[parse]`.
    let keys: BTreeSet<String> = template_keys(&toml)
        .into_iter()
        .filter(|key| key != "docx")
        .collect();
    assert!(keys.contains("max_passage_chars"), "found {keys:?}");
    let program = program_keys();
    assert!(
        keys.is_subset(&program),
        "not accepted: {:?}",
        keys.difference(&program)
    );
}
