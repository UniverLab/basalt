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

use std::path::Path;

use basalt_rag::chunk::Passage;
use basalt_rag::embed::{self, fetch::HttpFetcher, Embedder};
use basalt_rag::query::verify_model;
use basalt_rag::{
    collection_root, config, error_json, init, query, refresh, sync, to_json, Error, Freshness,
    Hit, InitOutcome, Mode, Progress, Result, SyncReport,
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
    /// Read the Markdown, text and PDF files of the collection and bring the index up to date
    Sync,
    /// Read one PDF and print its text as JSON; `sync` runs this in a child process
    #[command(name = "internal-pdf-extract", hide = true)]
    InternalPdfExtract {
        /// The PDF to read
        path: PathBuf,
    },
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
        /// Answer from the index as it is, without checking for changed files first
        #[arg(long)]
        no_sync: bool,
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
        Command::InternalPdfExtract { path } => {
            basalt_rag::pdf::child::run_child(&path).map_err(Error::Internal)
        }
        Command::Query {
            words,
            json,
            limit,
            mode,
            no_sync,
        } => cmd_query(&words.join(" "), json, limit, mode, no_sync),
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

fn cmd_query(text: &str, json: bool, limit: usize, mode: Mode, no_sync: bool) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    let mut printer = ProgressPrinter::default();
    let fresh = refresh(
        &root,
        &mut |event| printer.print(&event),
        no_sync,
        |progress| load_embedder(&root, progress),
    )?;
    print_freshness(&fresh);
    let hits = if mode == Mode::Words {
        query(&root, text, mode, limit, None)?
    } else {
        verify_model(&root)?;
        let mut embedder = load_embedder(&root, &mut |event| printer.print(&event))?;
        query(&root, text, mode, limit, Some(embedder.as_mut()))?
    };
    if json {
        println!("{}", to_json(text, mode, &hits, fresh.pending));
    } else {
        print_hits(&hits, text);
    }
    Ok(())
}

/// The embedding model that `basalt.toml` names, loaded from the Basalt home folder.
fn load_embedder(root: &Path, progress: &mut dyn FnMut(Progress)) -> Result<Box<dyn Embedder>> {
    let model = config::load(root)?.model;
    let embedder = embed::load(
        &embed::default_home()?,
        &root.join(config::CONFIG_FILE),
        &model,
        &HttpFetcher,
        progress,
    )?;
    Ok(Box::new(embedder))
}

/// Tells on stderr what the freshness check did, so the answer on stdout stays clean.
fn print_freshness(fresh: &Freshness) {
    if fresh.synced > 0 {
        eprintln!(
            "Synced {} changed {} before answering.",
            fresh.synced,
            if fresh.synced == 1 { "file" } else { "files" }
        );
    } else if fresh.busy {
        eprintln!("Another sync is running in this collection, so the answer comes from the index as it is.");
    } else if fresh.pending > 0 {
        eprintln!(
            "{} changed {} not in the index yet; the answer comes from the index as it is. Run `basalt-rag sync` to update them.",
            fresh.pending,
            if fresh.pending == 1 { "file is" } else { "files are" }
        );
    }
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

/// One line: what changed, what was embedded, what the index holds, and what was skipped.
fn sync_summary(report: &SyncReport) -> String {
    let mut line = if report.changed == 0 && report.removed == 0 {
        format!(
            "No file changed since the last sync, so nothing was embedded. The index holds {} in .basalt/index.db.",
            plural(report.passages, "passage")
        )
    } else {
        format!(
            "{} changed, {} removed; embedded {}. The index holds {} from {} in .basalt/index.db.",
            plural(report.changed, "file"),
            report.removed,
            plural(report.embedded, "passage"),
            plural(report.passages, "passage"),
            plural(report.files_read, "file")
        )
    };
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

/// Where a passage is in its file: pages for a PDF, lines for Markdown and text.
fn location(passage: &Passage) -> String {
    match (passage.page_start, passage.page_end) {
        (Some(first), Some(last)) if first == last => format!("page {first}"),
        (Some(first), Some(last)) => format!("pages {first}-{last}"),
        _ => format!("lines {}-{}", passage.start_line, passage.end_line),
    }
}

fn print_hits(hits: &[Hit], text: &str) {
    if hits.is_empty() {
        println!("No passage contains {text:?}. Try other words, or run `basalt-rag sync` if you changed the notes.");
        return;
    }
    for (n, hit) in hits.iter().enumerate() {
        println!(
            "{}. {}, {}",
            n + 1,
            hit.entry.file,
            location(&hit.entry.passage)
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
            embedded: 3,
            changed: 2,
            removed: 0,
            skipped: vec![
                ("pic.png".to_owned(), "unsupported type".to_owned()),
                ("empty.txt".to_owned(), "empty".to_owned()),
            ],
        };
        let line = sync_summary(&report);
        assert_eq!(line.lines().count(), 1, "summary: {line}");
        assert!(
            line.contains("2 files changed, 0 removed; embedded 3 passages."),
            "{line}"
        );
        assert!(
            line.contains("The index holds 3 passages from 2 files"),
            "{line}"
        );
        assert!(line.contains("pic.png (unsupported type)"), "{line}");
        assert!(line.contains("empty.txt (empty)"), "{line}");
    }

    #[test]
    fn summary_without_skips_is_one_short_line() {
        let report = SyncReport {
            files_read: 1,
            passages: 1,
            changed: 1,
            embedded: 1,
            skipped: Vec::new(),
            ..SyncReport::default()
        };
        assert_eq!(
            sync_summary(&report),
            "1 file changed, 0 removed; embedded 1 passage. The index holds 1 passage from 1 file in .basalt/index.db."
        );
    }

    #[test]
    fn a_sync_with_no_changes_says_it_embedded_nothing() {
        let report = SyncReport {
            files_read: 4,
            passages: 12,
            ..SyncReport::default()
        };
        assert_eq!(
            sync_summary(&report),
            "No file changed since the last sync, so nothing was embedded. The index holds 12 passages in .basalt/index.db."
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
            changed: 1,
            skipped: vec![("a.md".to_owned(), "empty".to_owned())],
            ..SyncReport::default()
        };
        assert!(sync_summary(&report).ends_with("Skipped 1 file: a.md (empty)."));
    }
}
