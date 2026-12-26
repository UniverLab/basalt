//! `eval --matrix` as the command line runs it: loads the models each combination names, runs
//! the matrix and describes the plan before it starts.

use std::cell::RefCell;
use std::path::Path;

use super::{plan, run, table, Deps, Outcome, Plan};
use crate::config::{self, Embed, Retrieve};
use crate::embed::{load_for_collection, Embedder};
use crate::error::Result;
use crate::prompt::{Answer, Prompt};
use crate::rerank::{self, Reranker};
use crate::Progress;

/// What the command line asks for.
pub struct Request<'a> {
    /// Folder of the collection.
    pub root: &'a Path,
    /// Environment to use, if the config names several.
    pub env: Option<&'a str>,
    /// Text of the questions file.
    pub qa: &'a str,
    /// How many hits to score per question.
    pub k: usize,
    /// Upper bound on combinations to try, if set.
    pub max_combinations: Option<usize>,
}

/// Runs the matrix of the collection's `[eval.matrix]`. `before` is told the plan first, so the
/// caller can say what will run; `progress` gets the loads and the syncs of each combination.
pub fn run_command(
    request: &Request<'_>,
    progress: &mut dyn FnMut(Progress),
    before: &mut dyn FnMut(&Plan),
    approve: &mut dyn FnMut(&Prompt) -> Answer,
) -> Result<Outcome> {
    let Request {
        root,
        env,
        qa,
        k,
        max_combinations,
    } = *request;
    let base = config::load_env(root, env)?;
    let plan = plan(root, env, qa, &base.eval.matrix, max_combinations)?;
    before(&plan);
    let shared = RefCell::new(progress);
    let mut relay = |event: Progress| (*shared.borrow_mut())(event);
    let mut embed_fn = |embed: &Embed| -> Result<Box<dyn Embedder>> {
        let loaded: Box<dyn Embedder> = load_for_collection(root, env, embed, &mut |event| {
            (*shared.borrow_mut())(event);
        })?;
        Ok(loaded)
    };
    let mut rerank_fn = |retrieve: &Retrieve| -> Result<Option<Box<dyn Reranker>>> {
        rerank::for_command(root, retrieve, false, &mut |event| {
            (*shared.borrow_mut())(event);
        })
    };
    let deps = Deps {
        embedder: &mut embed_fn,
        reranker: &mut rerank_fn,
        progress: &mut relay,
        assume_yes: false,
        approve,
    };
    run(root, env, &plan, k, deps)
}

/// The plan as one paragraph of text, printed before the matrix starts.
#[must_use]
pub fn describe(plan: &Plan) -> String {
    let invalid = plan.grid.invalid.len();
    let mut text = format!(
        "matrix: {} combinations ({invalid} invalid), {} chunking and {} embedding settings, each computed once and shared; about {} tokens to embed in all\n",
        plan.grid.valid.len() + invalid,
        plan.chunk_sets,
        plan.embed_sets,
        plan.tokens,
    );
    for (name, size) in &plan.downloads {
        text.push_str(&format!(
            "  download on first use: {name} ({size} bytes, not yet on this machine)\n"
        ));
    }
    for combo in &plan.grid.invalid {
        text.push_str(&format!(
            "  invalid: {} ({})\n",
            super::grid::label(&combo.settings),
            combo.reason
        ));
    }
    text
}

/// Saves the winner's settings into the `basamento.toml` of `root`, then checks that it still reads.
pub fn write_winner(root: &Path, outcome: &Outcome) -> Result<Option<String>> {
    let Some(index) = outcome.winner else {
        return Ok(None);
    };
    let Some(row) = outcome.rows.get(index) else {
        return Ok(None);
    };
    super::write::write_winner(&root.join(config::CONFIG_FILE), &row.settings)?;
    config::load(root)?;
    Ok(Some(row.label.clone()))
}

/// The table or the JSON document of `outcome`, as the command prints it.
#[must_use]
pub fn rendered(outcome: &Outcome, json: bool) -> String {
    if json {
        table::to_json(outcome).to_string()
    } else {
        table::render(outcome)
    }
}
