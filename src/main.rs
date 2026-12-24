//! The `basalt-rag` command: parses arguments and prints. All behaviour is in the library.
//!
//! Exit codes: 0 success, 1 error (under `--json`, the error is printed as JSON on
//! stdout), 2 wrong usage.

use std::path::PathBuf;
use std::process::ExitCode;

use basalt_rag::{
    collection_root, error_json, init, query, sync, to_json, Error, Hit, InitOutcome, Result,
    SyncReport,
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
        Command::Query { words, json, limit } => cmd_query(&words.join(" "), json, limit),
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
    let report = sync(&root)?;
    println!("{}", sync_summary(&report));
    Ok(())
}

fn cmd_query(text: &str, json: bool, limit: usize) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    let hits = query(&root, text, limit)?;
    if json {
        println!("{}", to_json(text, &hits));
    } else {
        print_hits(&hits, text);
    }
    Ok(())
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
            hit.file,
            hit.passage.start_line,
            hit.passage.end_line
        );
        if !hit.passage.heading_path.is_empty() {
            println!("   {}", hit.passage.heading_path);
        }
        for line in hit.passage.text.lines() {
            println!("   {line}");
        }
        println!();
    }
}
