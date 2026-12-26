//! `eval --compare` in the binary: reads the questions, compares the two environments and prints.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use basalt_rag::progress::ProgressPrinter;
use basalt_rag_core::compare as env_compare;
use basalt_rag_core::embed::load_for_collection;
use basalt_rag_core::eval::QA_FILE;
use basalt_rag_core::query::Models;
use basalt_rag_core::{collection_root, Error, Result};

/// The working directory, as the command line reads it.
fn cwd() -> Result<PathBuf> {
    std::env::current_dir().map_err(|source| Error::Io {
        path: PathBuf::from("."),
        source,
    })
}

/// The text of the questions: the file `set` names, or the collection's own `eval/qa.jsonl`.
pub fn read_qa(root: &Path, set: Option<PathBuf>) -> Result<String> {
    let path = match set {
        Some(path) => cwd()?.join(path),
        None => root.join(QA_FILE),
    };
    std::fs::read_to_string(&path).map_err(|source| Error::Io { path, source })
}

/// `eval --compare A B`: the same questions over two environments (`local` is the settings
/// outside any environment). Prints the report, then fails when `--max-drop` is exceeded.
pub fn cmd_compare(
    names: Vec<String>,
    set: Option<PathBuf>,
    k: usize,
    json: bool,
    max_drop: Option<f64>,
    allow_different: bool,
) -> Result<ExitCode> {
    let [a, b] = <[String; 2]>::try_from(names)
        .map_err(|_| Error::Eval("--compare takes two environments".to_owned()))?;
    let root = collection_root(&cwd()?)?;
    let (env_a, env_b) = (env_arg(&a), env_arg(&b));
    let config_a = basalt_rag_core::config::load_env(&root, env_a)?;
    let config_b = basalt_rag_core::config::load_env(&root, env_b)?;
    let qa = read_qa(&root, set)?;
    let mut progress = ProgressPrinter::default();
    // Each side has its own embedder: a side whose index was built with another model must
    // embed its questions with that model.
    let mut embedder_a = load_for_collection(&root, env_a, &config_a.embed, &mut |event| {
        progress.print(&event)
    })?;
    let mut embedder_b = load_for_collection(&root, env_b, &config_b.embed, &mut |event| {
        progress.print(&event)
    })?;
    let request = env_compare::Request {
        a: env_a,
        b: env_b,
        qa: &qa,
        k,
        max_drop,
        allow_different,
    };
    let mut a_models = Models {
        embedder: Some(embedder_a.as_mut()),
        reranker: None,
    };
    let mut b_models = Models {
        embedder: Some(embedder_b.as_mut()),
        reranker: None,
    };
    let report = env_compare::compare(&root, &request, &mut a_models, &mut b_models)?;
    if json {
        println!("{}", env_compare::to_json(&report));
    } else {
        print!("{}", env_compare::render(&report));
    }
    env_compare::check_drop(&report)?;
    Ok(ExitCode::SUCCESS)
}

/// The environment a `--compare` name stands for: `local` is none.
fn env_arg(name: &str) -> Option<&str> {
    (name != "local").then_some(name)
}
