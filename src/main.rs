//! The `basalt-rag` command: parses arguments and prints. All behaviour is in the library.
//!
//! Exit codes: 0 success, 1 error (under `--json`, the error is printed as JSON on
//! stdout), 2 wrong usage.

#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::path::PathBuf;
use std::process::ExitCode;

use basalt_rag::embed::{self, fetch::HttpFetcher};
use basalt_rag::query::verify_model;
use basalt_rag::{
    collection_root, config, error_json, init, query, sync, to_json, Error, Hit, InitOutcome, Mode,
    Progress, Result, SyncReport,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "basalt-rag",
    version,
    about = "Search your own folders by words, from the terminal or from an agent."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start a collection in a folder: writes basalt.toml and .basalt/
    Init {
        /// Folder to start in (default: the current folder)
        path: Option<PathBuf>,
    },
    /// Read the Markdown and text files of the collection and rebuild the index
    Sync,
    /// Print the passages that contain these words
    Query {
        /// Words to look for. Case and accents are ignored.
        #[arg(required = true)]
        words: Vec<String>,
        /// Print one JSON document instead of text
        #[arg(long)]
        json: bool,
        /// Most passages to print
        #[arg(long, default_value_t = 5, value_parser = parse_limit)]
        limit: usize,
        /// words, meaning, or hybrid (both, merged)
        #[arg(long, default_value = "hybrid", value_parser = str::parse::<Mode>)]
        mode: Mode,
    },
}

/// `--limit` must be a whole number of at least 1.
fn parse_limit(text: &str) -> std::result::Result<usize, String> {
    match text.parse::<usize>() {
        Ok(limit) if limit >= 1 => Ok(limit),
        _ => Err(format!("{text} is not a number of 1 or more")),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = matches!(cli.command, Command::Query { json: true, .. });
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                println!("{}", error_json(&err));
            } else {
                eprintln!("basalt-rag: {err}");
            }
            ExitCode::from(1)
        }
    }
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Init { path } => cmd_init(path),
        Command::Sync => cmd_sync(),
        Command::Query {
            words,
            json,
            limit,
            mode,
        } => cmd_query(&words.join(" "), json, limit, mode),
    }
}

fn cwd() -> Result<PathBuf> {
    std::env::current_dir().map_err(|source| Error::Io {
        path: PathBuf::from("."),
        source,
    })
}

fn cmd_init(path: Option<PathBuf>) -> Result<()> {
    let dir = match path {
        Some(path) => cwd()?.join(path),
        None => cwd()?,
    };
    match init(&dir)? {
        InitOutcome::Created { root } => println!(
            "Created basalt.toml and .basalt/ in {}.\nNext: run `basalt-rag sync` to index the Markdown and text files in this folder.",
            root.display()
        ),
        InitOutcome::AlreadyExists { root } => println!(
            "basalt.toml already exists in {}, so nothing was changed.\nRun `basalt-rag sync` to index its files.",
            root.display()
        ),
    }
    Ok(())
}

fn cmd_sync() -> Result<()> {
    let root = collection_root(&cwd()?)?;
    let mut progress = ProgressPrinter::default();
    let report = sync(&root, &mut |event| progress.print(&event))?;
    println!("{}", sync_summary(&report));
    Ok(())
}

fn cmd_query(text: &str, json: bool, limit: usize, mode: Mode) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    let hits = if mode == Mode::Words {
        query(&root, text, mode, limit, None)?
    } else {
        verify_model(&root)?;
        let model = config::load(&root)?.model;
        let mut progress = ProgressPrinter::default();
        let mut embedder = embed::load(
            &embed::default_home()?,
            &root.join(config::CONFIG_FILE),
            &model,
            &HttpFetcher,
            &mut |event| progress.print(&event),
        )?;
        query(&root, text, mode, limit, Some(&mut embedder))?
    };
    if json {
        println!("{}", to_json(text, mode, &hits));
    } else {
        print_hits(&hits, text);
    }
    Ok(())
}

/// Prints progress to stderr: each download once, and embedding every 5 per cent.
#[derive(Default)]
struct ProgressPrinter {
    last_step: Option<usize>,
}

impl ProgressPrinter {
    fn print(&mut self, event: &Progress) {
        match event {
            Progress::Download { name, url, bytes } => eprintln!(
                "Downloading {name} from {url} ({:.0} MB), once per user.",
                *bytes as f64 / 1e6
            ),
            Progress::Embed {
                done,
                total,
                eta_secs,
            } => {
                let step = done * 20 / (*total).max(1);
                if self.last_step == Some(step) && done != total {
                    return;
                }
                self.last_step = Some(step);
                let left = eta_secs.map_or(String::new(), |secs| format!(", about {secs} s left"));
                eprintln!("Embedded {done} of {total} passages{left}.");
            }
        }
    }
}

/// One line: what was read, stored and skipped.
fn sync_summary(report: &SyncReport) -> String {
    let mut line = format!(
        "Read {}, stored {} in .basalt/index.db.",
        plural(report.files_read, "file"),
        plural(report.passages, "passage")
    );
    if !report.skipped.is_empty() {
        let list = report
            .skipped
            .iter()
            .map(|(file, reason)| format!("{file} ({reason})"))
            .collect::<Vec<_>>()
            .join("; ");
        line.push_str(&format!(
            " Skipped {}: {list}.",
            plural(report.skipped.len(), "file")
        ));
    }
    line
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn print_hits(hits: &[Hit], text: &str) {
    if hits.is_empty() {
        println!("No passage contains {text:?}. Try other words, or run `basalt-rag sync` if you changed the notes.");
        return;
    }
    for (n, hit) in hits.iter().enumerate() {
        println!(
            "{}. {}, lines {}-{}",
            n + 1,
            hit.entry.file,
            hit.entry.passage.start_line,
            hit.entry.passage.end_line
        );
        if !hit.entry.passage.heading_path.is_empty() {
            println!("   {}", hit.entry.passage.heading_path);
        }
        for line in hit.entry.passage.text.lines() {
            println!("   {line}");
        }
        println!();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_and_lists_skipped_files_on_one_line() {
        let report = SyncReport {
            files_read: 2,
            passages: 3,
            skipped: vec![
                ("pic.png".to_owned(), "unsupported type".to_owned()),
                ("empty.txt".to_owned(), "empty".to_owned()),
            ],
        };
        let line = sync_summary(&report);
        assert_eq!(line.lines().count(), 1, "summary: {line}");
        assert!(line.contains("Read 2 files, stored 3 passages"), "{line}");
        assert!(line.contains("pic.png (unsupported type)"), "{line}");
        assert!(line.contains("empty.txt (empty)"), "{line}");
    }

    #[test]
    fn summary_without_skips_is_one_short_line() {
        let report = SyncReport {
            files_read: 1,
            passages: 1,
            skipped: Vec::new(),
        };
        assert_eq!(
            sync_summary(&report),
            "Read 1 file, stored 1 passage in .basalt/index.db."
        );
    }

    #[test]
    fn limit_must_be_a_whole_number_of_at_least_one() {
        assert_eq!(parse_limit("3"), Ok(3));
        assert!(parse_limit("0")
            .unwrap_err()
            .contains("0 is not a number of 1 or more"));
        assert!(parse_limit("many").is_err());
        assert!(parse_limit("-2").is_err());
    }

    #[test]
    fn download_and_embedding_progress_are_printed_without_panics() {
        let mut printer = ProgressPrinter::default();
        printer.print(&Progress::Download {
            name: "model.onnx",
            url: "https://example.invalid/model.onnx",
            bytes: 470_268_510,
        });
        printer.print(&Progress::Embed {
            done: 0,
            total: 0,
            eta_secs: None,
        });
        printer.print(&Progress::Embed {
            done: 1,
            total: 40,
            eta_secs: Some(12),
        });
        // Done 2 and 3 of 40 share the step 1 (of 20): only the first of them prints.
        printer.print(&Progress::Embed {
            done: 2,
            total: 40,
            eta_secs: Some(11),
        });
        printer.print(&Progress::Embed {
            done: 3,
            total: 40,
            eta_secs: Some(11),
        });
        printer.print(&Progress::Embed {
            done: 40,
            total: 40,
            eta_secs: None,
        });
        assert_eq!(printer.last_step, Some(20));
    }

    #[test]
    fn plural_counts_with_and_without_an_s() {
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(0, "file"), "0 files");
        assert_eq!(plural(7, "passage"), "7 passages");
    }

    #[test]
    fn summary_lists_skips_with_a_plural_count() {
        let report = SyncReport {
            files_read: 0,
            passages: 0,
            skipped: vec![("a.md".to_owned(), "empty".to_owned())],
        };
        assert!(sync_summary(&report).ends_with("Skipped 1 file: a.md (empty)."));
    }
}
