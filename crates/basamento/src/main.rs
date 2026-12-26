//! The `basamento` command: parses arguments and prints. All behaviour is in the library.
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

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

use basamento::mcp::config::{config_text, Client};
use basamento::mcp::{serve_stdio, CachedLoader};
use basamento::progress::ProgressPrinter;
use basamento::prompt::ask;
use basamento_core::canopy;
use basamento_core::chunk::Passage;
use basamento_core::embed::{load_for_collection, FreshLoader};
use basamento_core::eval;
use basamento_core::import;
use basamento_core::registry::{self, Registry};
use basamento_core::rerank;
use basamento_core::summary::{plural, sync_summary};
use basamento_core::{
    collection_root, collections, error_json, multi, problem_error_json, to_json, CollectionHit,
    Error, Freshness, InitOutcome, Mode, Result,
};
mod compare_cmd;
mod matrix_cmd;
mod skill;
mod watch_cmd;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "basamento",
    version,
    about = "Search your own folders by words, from the terminal or from an agent."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum CacheAction {
    /// Remove the cache entries that no index of the collection uses, and say how much it freed
    Prune,
}

#[derive(Subcommand)]
enum Command {
    /// Start a collection in a folder: writes basamento.toml and .basamento/, and registers it
    Init {
        /// Folder to start in (default: the current folder)
        path: Option<PathBuf>,
        /// Name of the collection (default: the folder's name)
        #[arg(long)]
        name: Option<String>,
    },
    /// Keep the collections up to date while their files change, printing each update
    Watch {
        /// Collections to watch (default: every registered one)
        names: Vec<String>,
        /// Environment whose [env.NAME] source and store replace the base ones
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Install a service of the user that runs `watch` at logon (systemd, launchd or a
        /// logon task); nothing is installed without this flag
        #[arg(long, conflicts_with_all = ["names", "env", "uninstall"])]
        install: bool,
        /// Stop and remove the service installed with --install
        #[arg(long, conflicts_with_all = ["names", "env"])]
        uninstall: bool,
    },
    /// Read the Markdown, text and PDF files of the collection and bring the index up to date
    Sync {
        /// Environment whose [env.NAME] source and store replace the base ones
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Say what a sync would reuse and compute, and the tokens it would embed; write
        /// nothing and call no model
        #[arg(long)]
        dry_run: bool,
        /// Print the dry run as one JSON document (with --dry-run)
        #[arg(long, requires = "dry_run")]
        json: bool,
        /// Confirm sending the text to a remote embedding service without asking
        #[arg(long)]
        yes: bool,
        /// Let a remote source that lists no files remove the files the index holds
        #[arg(long)]
        allow_empty: bool,
    },
    /// Show what the cache holds per stage; `cache prune` removes the entries no index uses
    Cache {
        #[command(subcommand)]
        action: Option<CacheAction>,
    },
    /// Start a collection in each folder Canopy indexes, carry its exclusions over and sync
    /// them. Reads Canopy's folder only and asks before doing anything. Safe to run again.
    Import {
        /// What to import from
        #[arg(value_enum)]
        source: Source,
        /// Do not ask; start the import at once
        #[arg(long)]
        yes: bool,
        /// Only show the plan; change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Print the settings the collection resolves to, with every default filled in
    Config {
        /// Print one JSON document instead of the TOML text
        #[arg(long)]
        json: bool,
        /// Environment whose [env.NAME] sections replace the base ones
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
    },
    /// Say whether the collection is ready, out of date or broken, and what to do about it.
    /// Changes nothing and downloads nothing; exits 1 only when it is broken.
    Status {
        /// Environment to check: its own source settings and index
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Print one JSON document instead of text
        #[arg(long)]
        json: bool,
    },
    /// Read one PDF and print its text as JSON; `sync` runs this in a child process
    #[command(name = "internal-pdf-extract", hide = true)]
    InternalPdfExtract {
        /// Read with lopdf alone, as `[parse] pdf = "lopdf"` asks
        #[arg(long)]
        lopdf: bool,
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
        /// Most passages to print (default: [retrieve] top_k of basamento.toml, 5 without a file)
        #[arg(long, value_parser = parse_limit)]
        limit: Option<usize>,
        /// words, meaning, or hybrid, merged (default: [retrieve] mode of basamento.toml)
        #[arg(long, value_parser = str::parse::<Mode>)]
        mode: Option<Mode>,
        /// Environment whose [env.NAME] source and store replace the base ones
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Answer from the index as it is, without checking for changed files first
        #[arg(long)]
        no_sync: bool,
        /// Leave the second pass out for this search, even when `[retrieve] rerank` is set
        #[arg(long)]
        no_rerank: bool,
        /// Only passages that meet these conditions, joined by `and`: path = or ~ a glob,
        /// ext =, modified >= or <= a date, or a field of the document (=, !=, >=, <=, has)
        #[arg(long = "where", value_name = "CONDITIONS")]
        filter: Option<String>,
        /// Collections to search, by name, separated by commas (for example papers,notes)
        #[arg(
            long = "in",
            value_name = "NAMES",
            value_delimiter = ',',
            conflicts_with = "all"
        )]
        names: Vec<String>,
        /// Search every registered collection
        #[arg(long, conflicts_with = "names")]
        all: bool,
    },
    /// List the registered collections, or forget one with `collections forget NAME`
    Collections {
        #[command(subcommand)]
        action: Option<CollectionsAction>,
    },
    /// Measure how well the collection answers known questions: recall, MRR and nDCG per
    /// search mode. Reads `eval/qa.jsonl` and changes nothing.
    Eval {
        /// Questions file, one JSON object per line (default: eval/qa.jsonl of the collection)
        #[arg(long, value_name = "FILE")]
        set: Option<PathBuf>,
        /// Cutoff: how many results count
        #[arg(long, default_value_t = 5, value_parser = parse_limit)]
        k: usize,
        /// List the questions whose expected source hybrid search did not find in the top k
        #[arg(long)]
        failures: bool,
        /// Print one JSON document instead of text
        #[arg(long)]
        json: bool,
        /// Fail (exit 1) when hybrid recall is below this value, for use in CI
        #[arg(long, value_name = "RECALL")]
        min_recall: Option<f64>,
        /// Environment whose index is measured
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Measure every combination of [eval.matrix] and name the winner
        #[arg(long, conflicts_with_all = ["failures", "min_recall", "compare"])]
        matrix: bool,
        /// With --matrix: run more than 64 combinations, up to this number
        #[arg(long, value_name = "N", requires = "matrix", value_parser = parse_limit)]
        max_combinations: Option<usize>,
        /// With --matrix: save the winner's settings into basamento.toml
        #[arg(long, requires = "matrix")]
        write: bool,
        /// Run the questions over two environments and report the difference: `local` is the
        /// settings outside any environment. Changes neither index.
        #[arg(
            long,
            value_names = ["A", "B"],
            num_args = 2,
            conflicts_with_all = ["failures", "min_recall", "matrix", "env", "max_combinations", "write"]
        )]
        compare: Option<Vec<String>>,
        /// With --compare: compare indexes that were not built alike, and say what differs
        #[arg(long, requires = "compare", conflicts_with = "max_drop")]
        allow_different: bool,
        /// With --compare: fail (exit 1) when nDCG@k of the second is lower than the first by more
        /// than this value
        #[arg(long, value_name = "DROP", requires = "compare")]
        max_drop: Option<f64>,
    },
    /// Serve the collections to an agent over MCP (standard input and output), or print the
    /// configuration to paste for a client with `--config`
    Mcp {
        /// Print the configuration for this client and exit: claude, codex, gemini or generic
        #[arg(long, value_name = "CLIENT", value_parser = str::parse::<Client>)]
        config: Option<Client>,
        /// Environment whose indexes the tools search and sync
        #[arg(long, value_name = "NAME")]
        env: Option<String>,
        /// Do not watch the collections while the server runs
        #[arg(long)]
        no_watch: bool,
    },
    /// Print the agent skill: when to search, how to write a question and how to cite
    Skill,
}

/// Where `import` reads from.
#[derive(Clone, Copy, ValueEnum)]
enum Source {
    /// Canopy's personal document folders, in `~/.canopy`
    Canopy,
}

#[derive(Subcommand)]
enum CollectionsAction {
    /// Remove a collection's registration. Its folder and its index are kept.
    Forget {
        /// Name of the collection
        name: String,
    },
}

/// The arguments of one `query`. A `None` limit or mode is read from `basamento.toml`.
struct Search {
    text: String,
    json: bool,
    limit: Option<usize>,
    mode: Option<Mode>,
    no_sync: bool,
    no_rerank: bool,
    filter: Option<String>,
    names: Vec<String>,
    all: bool,
    env: Option<String>,
}

/// `--limit` must be a whole number of at least 1.
fn parse_limit(text: &str) -> std::result::Result<usize, String> {
    match text.parse::<usize>() {
        Ok(limit) if limit >= 1 => Ok(limit),
        _ => Err(format!("{text} is not a number of 1 or more")),
    }
}

fn main() -> ExitCode {
    if let Err(err) = basamento::install_pdf_reader() {
        // Without a reader each PDF is reported as not read; the rest still works.
        eprintln!("warning: cannot find the program that reads PDFs: {err}");
    }
    let cli = Cli::parse();
    let json = matches!(
        cli.command,
        Command::Query { json: true, .. }
            | Command::Eval { json: true, .. }
            | Command::Status { json: true, .. }
    );
    match run(cli.command) {
        Ok(code) => code,
        Err(err) => {
            if json {
                println!("{}", error_json(&err));
            } else {
                eprintln!("basamento: {err}");
            }
            ExitCode::from(1)
        }
    }
}

/// Prints the settings that paste into a client's configuration, for `mcp --config`.
fn print_mcp_config(client: Client) -> ExitCode {
    println!("{}", config_text(client));
    ExitCode::SUCCESS
}

fn run(command: Command) -> Result<ExitCode> {
    match command {
        Command::Init { path, name } => cmd_init(path, name.as_deref()).map(|()| ExitCode::SUCCESS),
        Command::Sync {
            env,
            dry_run,
            json,
            yes,
            allow_empty,
        } => cmd_sync(env.as_deref(), dry_run, json, yes, allow_empty).map(|()| ExitCode::SUCCESS),
        Command::Watch { install: true, .. } => {
            watch_cmd::cmd_install().map(|()| ExitCode::SUCCESS)
        }
        Command::Watch {
            uninstall: true, ..
        } => watch_cmd::cmd_uninstall().map(|()| ExitCode::SUCCESS),
        Command::Watch { names, env, .. } => {
            watch_cmd::cmd_watch(&names, env.as_deref()).map(|()| ExitCode::SUCCESS)
        }
        Command::Cache { action } => cmd_cache(action).map(|()| ExitCode::SUCCESS),
        Command::Import {
            source: Source::Canopy,
            yes,
            dry_run,
        } => cmd_import(yes, dry_run).map(|()| ExitCode::SUCCESS),
        Command::Status { json, env } => cmd_status(json, env.as_deref()),
        Command::Config { json, env } => {
            cmd_config(json, env.as_deref()).map(|()| ExitCode::SUCCESS)
        }
        Command::InternalPdfExtract { lopdf, path } => {
            basamento_core::pdf::child::run_child(&path, lopdf)
                .map_err(Error::Internal)
                .map(|()| ExitCode::SUCCESS)
        }
        Command::Query {
            words,
            json,
            limit,
            mode,
            no_sync,
            no_rerank,
            filter,
            names,
            all,
            env,
        } => cmd_query(&Search {
            text: words.join(" "),
            json,
            limit,
            mode,
            no_sync,
            no_rerank,
            filter,
            names,
            all,
            env,
        }),
        Command::Collections { action } => cmd_collections(action).map(|()| ExitCode::SUCCESS),
        Command::Eval {
            set,
            k,
            failures,
            json,
            min_recall,
            env,
            matrix,
            max_combinations,
            write,
            compare,
            allow_different,
            max_drop,
        } => {
            if let Some(names) = compare {
                compare_cmd::cmd_compare(names, set, k, json, max_drop, allow_different)
            } else if matrix {
                let options = matrix_cmd::MatrixOptions {
                    set,
                    k,
                    json,
                    max_combinations,
                    write,
                };
                matrix_cmd::cmd_matrix(options, env.as_deref()).map(|()| ExitCode::SUCCESS)
            } else {
                cmd_eval(set, k, failures, json, min_recall, env.as_deref())
                    .map(|()| ExitCode::SUCCESS)
            }
        }
        Command::Mcp {
            config: Some(client),
            ..
        } => Ok(print_mcp_config(client)),
        Command::Mcp {
            config: None,
            env,
            no_watch,
        } => check_mcp_env(env.as_deref())
            .and_then(|()| serve_stdio(Box::new(CachedLoader::default()), env, !no_watch))
            .map(|()| ExitCode::SUCCESS),
        Command::Skill => Ok(skill::print()),
    }
}

fn cwd() -> Result<PathBuf> {
    std::env::current_dir().map_err(|source| Error::Io {
        path: PathBuf::from("."),
        source,
    })
}

/// The registry of collections in the user's Basamento home folder.
fn load_registry() -> Result<Registry> {
    Registry::load(&registry::default_path()?)
}

fn cmd_init(path: Option<PathBuf>, name: Option<&str>) -> Result<()> {
    let dir = match path {
        Some(path) => cwd()?.join(path),
        None => cwd()?,
    };
    let mut registry = load_registry()?;
    let (outcome, name, newly) = collections::init_collection(&dir, name, &mut registry)?;
    let registration = if newly {
        format!("Registered it as {name}.")
    } else {
        format!("It is registered as {name}.")
    };
    match outcome {
        InitOutcome::Created { root } => println!(
            "Created basamento.toml and .basamento/ in {}.\n{registration}\nNext: run `basamento sync` to index the Markdown, text and PDF files in this folder.",
            root.display()
        ),
        InitOutcome::AlreadyExists { root } => println!(
            "basamento.toml already exists in {}, so nothing was changed.\n{registration}\nRun `basamento sync` to index its files.",
            root.display()
        ),
    }
    Ok(())
}

fn cmd_sync(
    env: Option<&str>,
    dry_run: bool,
    json: bool,
    yes: bool,
    allow_empty: bool,
) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    check_env([root.as_path()], env)?;
    if dry_run {
        let preview = basamento_core::preview::preview(&root, env)?;
        if json {
            println!("{}", basamento_core::preview::to_json(&preview));
        } else {
            print!("{}", basamento_core::preview::describe(&preview));
        }
        return Ok(());
    }
    let mut registry = load_registry()?;
    if let Some(name) = collections::ensure_registered(&root, &mut registry)? {
        eprintln!("Registered {} as {name}.", root.display());
    }
    let mut progress = ProgressPrinter::default();
    let config = basamento_core::config::load_env(&root, env)?;
    rerank::fetch_for_command(&root, &config.retrieve, &mut |event| progress.print(&event))?;
    let report = basamento_core::sync::sync_in_approved(
        &root,
        env,
        yes,
        &mut ask,
        allow_empty,
        &mut |event| {
            progress.print(&event);
        },
    )?;
    if report.rebuilt {
        println!("The index was made by an older version and could not be upgraded, so it was rebuilt from the folder.");
    }
    println!("{}", sync_summary(&report));
    Ok(())
}

fn cmd_cache(action: Option<CacheAction>) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    match action {
        None => print!("{}", basamento_core::cache_report::describe_sizes(&root)?),
        Some(CacheAction::Prune) => {
            let freed = basamento_core::cache_report::prune(&root)?;
            println!("{}", basamento_core::cache_report::describe_prune(freed));
        }
    }
    Ok(())
}

fn cmd_import(yes: bool, dry_run: bool) -> Result<()> {
    let Some(canopy_dir) = canopy::default_dir() else {
        return Err(Error::Internal(
            "the home folder could not be found".to_owned(),
        ));
    };
    let mut registry = load_registry()?;
    let Some(plan) = import::plan(&canopy_dir, &registry)? else {
        println!("No Canopy configuration found, so there is nothing to import.");
        println!("{}", import::NEXT_STEP);
        return Ok(());
    };
    print!("{}", import::describe(&plan));
    let estimate = import::estimate(&plan);
    if !dry_run && estimate.collections > 0 {
        print!("{}", import::sync_notice(estimate));
        if yes || confirm()? {
            let outcomes = import::apply(&plan, &mut registry, &mut |root| {
                let mut printer = ProgressPrinter::default();
                basamento_core::sync::sync_in_approved(
                    root,
                    None,
                    false,
                    &mut ask,
                    false,
                    &mut |event| printer.print(&event),
                )
            });
            print!("{}", import::describe_outcomes(&outcomes));
        } else {
            println!("Nothing was changed.");
        }
    }
    println!("{}", import::NEXT_STEP);
    Ok(())
}

/// Asks a question on the terminal. Only `y` or `yes` counts as a yes; end of input is no.
fn confirm() -> Result<bool> {
    print!("Continue? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|source| Error::Io {
            path: PathBuf::from("stdin"),
            source,
        })?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn cmd_config(json: bool, env: Option<&str>) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    let config = basamento_core::config::load_env(&root, env)?;
    if json {
        println!("{}", basamento_core::config::render::json(&config)?);
    } else {
        print!("{}", basamento_core::config::render::text(&config)?);
        // A comment, so the text above still reads back as the same settings.
        let reader = basamento_core::config::readers::resolved_name(&config.parse);
        println!("# pdf reader: {reader}");
    }
    Ok(())
}

fn cmd_status(json: bool, env: Option<&str>) -> Result<ExitCode> {
    let root = collection_root(&cwd()?)?;
    let home = basamento_core::embed::default_home()?;
    let report = basamento_core::status::status_in(&root, env, &home);
    if json {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.render());
        println!("{}", basamento_core::service::watch_status(&root));
    }
    Ok(ExitCode::from(report.exit_code()))
}

fn cmd_query(search: &Search) -> Result<ExitCode> {
    let registry = load_registry()?;
    let selection = collections::select(&registry, &search.names, search.all, &cwd()?)?;
    let settings = multi::settings_of(&selection, search.env.as_deref())?;
    let mode = match search.mode {
        Some(mode) => mode,
        None => settings
            .retrieve
            .mode
            .parse::<Mode>()
            .unwrap_or(Mode::Hybrid),
    };
    let filter = match &search.filter {
        Some(text) => basamento_core::filter::parse(text)?,
        None => basamento_core::filter::Filter::default(),
    };
    let printer = RefCell::new(ProgressPrinter::default());
    let reranker = rerank::for_command(
        &cwd()?,
        &settings.retrieve,
        search.no_rerank,
        &mut |event| {
            printer.borrow_mut().print(&event);
        },
    )?;
    let request = multi::Request {
        text: &search.text,
        mode,
        limit: search.limit.unwrap_or(settings.retrieve.top_k),
        no_sync: search.no_sync,
        env: search.env.as_deref(),
        filter: &filter,
        reranker: reranker.as_deref(),
    };
    let answer = multi::search(
        &selection,
        &request,
        &mut |event| printer.borrow_mut().print(&event),
        &mut FreshLoader::default(),
    )?;
    let many = selection.len() > 1;
    for (name, fresh) in &answer.freshness {
        print_freshness(if many { name } else { "" }, fresh);
    }
    for problem in &answer.problems {
        eprintln!("basamento: {}: {}", problem.collection, problem.message);
    }
    // Exit 1 only when every selected collection failed.
    let failed = answer.problems.len() == selection.len();
    if search.json {
        match answer.problems.first() {
            Some(problem) if failed && selection.len() == 1 => {
                println!("{}", problem_error_json(problem));
            }
            _ => println!("{}", to_json(&search.text, mode, &answer)),
        }
    } else if !failed {
        print_hits(&answer.hits, &search.text);
    }
    for (collection, field) in &answer.missing_fields {
        eprintln!("basamento: {collection}: no document has the field `{field}`, so no passage matches it");
    }
    Ok(if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

/// `mcp` serves every registered collection, so `--env` is checked against those folders.
fn check_mcp_env(env: Option<&str>) -> Result<()> {
    if env.is_none() {
        return Ok(());
    }
    let registry = load_registry()?;
    check_env(
        registry.entries().into_iter().map(|(_, folder)| folder),
        env,
    )
}

/// Refuses `--env` before any work: it must be defined by one of `folders` that exist. Without
/// `--env` nothing is checked; with no folder to check, the name is accepted.
fn check_env<'a>(folders: impl IntoIterator<Item = &'a Path>, env: Option<&str>) -> Result<()> {
    if env.is_none() {
        return Ok(());
    }
    let mut first_error = None;
    for folder in folders.into_iter().filter(|folder| folder.is_dir()) {
        match basamento_core::config::load_env(folder, env) {
            Ok(_) => return Ok(()),
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn cmd_eval(
    set: Option<PathBuf>,
    k: usize,
    failures: bool,
    json: bool,
    min_recall: Option<f64>,
    env: Option<&str>,
) -> Result<()> {
    let root = collection_root(&cwd()?)?;
    check_env([root.as_path()], env)?;
    let qa = compare_cmd::read_qa(&root, set)?;
    let mut progress = ProgressPrinter::default();
    let config = basamento_core::config::load_env(&root, env)?;
    let mut embedder = load_for_collection(&root, env, &config.embed, &mut |event| {
        progress.print(&event)
    })?;
    let reranker = rerank::for_command(&root, &config.retrieve, false, &mut |event| {
        progress.print(&event);
    })?;
    let report = eval::run_in(&root, env, &qa, k, embedder.as_mut(), reranker.as_deref())?;
    if let Some(min) = min_recall {
        eval::require_recall(&report, min)?;
    }
    if json {
        println!("{}", eval::to_json(&report));
    } else {
        print!("{}", eval::render(&report, failures));
    }
    Ok(())
}

fn cmd_collections(action: Option<CollectionsAction>) -> Result<()> {
    let mut registry = load_registry()?;
    match action {
        None => print_collections(&collections::list(&registry), SystemTime::now()),
        Some(CollectionsAction::Forget { name }) => {
            let folder = collections::forget(&name, &mut registry)?;
            println!(
                "Forgot {name}. Its folder, {}, and its index were left as they are.",
                folder.display()
            );
        }
    }
    Ok(())
}

/// One block per collection: its name and folder, then what its index holds.
fn print_collections(rows: &[collections::Row], now: SystemTime) {
    if rows.is_empty() {
        println!("No collection is registered yet. Run `basamento init` in a folder to start one.");
        return;
    }
    for row in rows {
        let missing = if row.missing { " (folder missing)" } else { "" };
        println!("{}  {}{missing}", row.name, row.folder.display());
        if let Some(problem) = &row.problem {
            println!("  problem: {problem}");
        }
        let files = row
            .files
            .map_or_else(|| "-".to_owned(), |n| plural(n, "file"));
        let passages = row
            .passages
            .map_or_else(|| "-".to_owned(), |n| plural(n, "passage"));
        let synced = match (row.missing, row.last_sync) {
            (true, _) => "-".to_owned(),
            (false, Some(time)) => collections::ago(time, now),
            (false, None) => "never".to_owned(),
        };
        println!("  {files}, {passages}, last sync {synced}");
    }
}

/// Tells on stderr what the freshness check did, so the answer on stdout stays clean.
/// `prefix` names the collection when several are searched.
fn print_freshness(prefix: &str, fresh: &Freshness) {
    if fresh.synced > 0 {
        eprintln!(
            "{prefix}Synced {} changed {} before answering.",
            fresh.synced,
            if fresh.synced == 1 { "file" } else { "files" }
        );
    } else if fresh.busy {
        eprintln!("{prefix}Another sync is running in this collection, so the answer comes from the index as it is.");
    } else if fresh.pending > 0 {
        eprintln!(
            "{prefix}{} changed {} not in the index yet; the answer comes from the index as it is. Run `basamento sync` to update them.",
            fresh.pending,
            if fresh.pending == 1 { "file is" } else { "files are" }
        );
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

fn print_hits(hits: &[CollectionHit], text: &str) {
    if hits.is_empty() {
        println!("No passage contains {text:?}. Try other words, or run `basamento sync` if you changed the notes.");
        return;
    }
    for (n, item) in hits.iter().enumerate() {
        let entry = &item.hit.entry;
        println!(
            "{}. [{}] {}, {}",
            n + 1,
            item.collection,
            entry.file,
            location(&entry.passage)
        );
        if !entry.passage.heading_path.is_empty() {
            println!("   {}", entry.passage.heading_path);
        }
        for line in entry.passage.text.lines() {
            println!("   {line}");
        }
        println!();
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
