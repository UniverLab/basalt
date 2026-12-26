//! `basamento.toml`: loading, checking, environments and the printed settings.

use std::fs;

use basamento_core::config::{self, render, Config, CONFIG_FILE, TEMPLATE};
use basamento_core::embed::MODEL_ID;
use basamento_core::index::{index_file, Index};
use basamento_core::init;
use basamento_core::{Error, Result};
use tempfile::TempDir;

#[cfg(test)]
fn write_config(text: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join(CONFIG_FILE), text).expect("config written");
    dir
}

#[cfg(test)]
fn load_error(text: &str) -> String {
    let dir = write_config(text);
    match config::load(dir.path()) {
        Err(Error::Config { message, .. }) => message,
        other => panic!("expected a config error, got {other:?}"),
    }
}

#[test]
fn template_loads_to_the_defaults() {
    let dir = write_config(TEMPLATE);
    let loaded = config::load(dir.path()).expect("template is valid");
    assert_eq!(loaded, Config::default());
    assert_eq!(loaded.embed.model, MODEL_ID);
}

#[test]
fn template_offers_a_page_script_for_ocr() {
    assert!(TEMPLATE.contains(
        "# ocr = [\"ocr-page\", \"{input}\", \"{page}\"]  # your own script, see the reference"
    ));
}

#[test]
fn template_names_the_four_source_types() {
    assert!(TEMPLATE.contains(
        "# type = \"local\"                  # local, s3, azblob or gdrive; see docs/reference/config.md"
    ));
    assert!(!TEMPLATE.contains("only local for now"));
}

#[test]
fn an_empty_file_is_the_defaults() {
    let dir = write_config("");
    assert_eq!(config::load(dir.path()).expect("valid"), Config::default());
}

#[test]
fn a_missing_file_is_an_io_error_naming_it() {
    let dir = TempDir::new().expect("temp dir");
    match config::load(dir.path()) {
        Err(Error::Io { path, .. }) => assert!(path.ends_with(CONFIG_FILE)),
        other => panic!("expected an io error, got {other:?}"),
    }
}

#[test]
fn invalid_toml_is_a_config_error() {
    assert!(!load_error("[chunk\n").is_empty());
}

#[test]
fn an_unknown_key_names_the_file_and_the_key() {
    let dir = write_config("[chunk]\nchunk_size = 10\n");
    match config::load(dir.path()) {
        Err(Error::Config { path, message }) => {
            assert!(path.ends_with(CONFIG_FILE));
            assert!(message.contains("chunk_size"), "message was {message}");
        }
        other => panic!("expected a config error, got {other:?}"),
    }
}

#[test]
fn a_secret_is_refused_and_the_env_form_is_named() {
    let message = load_error("[embed]\nurl = \"https://example.test\"\n");
    assert!(message.contains("url_env"), "message was {message}");
}

#[test]
fn a_wrong_mode_names_the_accepted_values() {
    let message = load_error("[retrieve]\nmode = \"both\"\n");
    assert!(
        message.contains("words, meaning, hybrid"),
        "message was {message}"
    );
}

#[test]
fn alpha_outside_zero_to_one_is_refused() {
    assert!(load_error("[retrieve]\nalpha = 2\n").contains("0 to 1"));
}

#[test]
fn blank_model_is_refused() {
    let message = load_error("[embed]\nmodel = \"   \"\n");
    assert_eq!(message, "[embed] model must name an embedding model");
}

#[test]
fn zero_passage_length_is_refused() {
    let message = load_error("[chunk]\nmax_passage_chars = 0\noverlap_chars = 0\n");
    assert!(message.contains("max_passage_chars must be above 0"));
}

#[test]
fn overlap_as_long_as_the_passage_is_refused() {
    let message = load_error("[chunk]\nmax_passage_chars = 100\noverlap_chars = 100\n");
    assert!(message.contains("overlap_chars must be smaller"));
}

#[test]
fn values_within_limits_are_accepted() {
    let dir = write_config("[chunk]\nmax_passage_chars = 100\noverlap_chars = 99\n");
    let loaded = config::load(dir.path()).expect("valid");
    assert_eq!(loaded.chunk.max_passage_chars, 100);
    assert_eq!(loaded.chunk.overlap_chars, 99);
}

#[test]
fn an_environment_replaces_its_store_and_keeps_the_rest() {
    let dir = write_config("[chunk]\nmax_passage_chars = 300\noverlap_chars = 30\n[env.prod.store]\ntype = \"sqlite\"\n");
    let prod = config::load_env(dir.path(), Some("prod")).expect("resolved");
    assert_eq!(prod.store.kind, "sqlite");
    assert_eq!(prod.chunk.max_passage_chars, 300);
    let base = config::load(dir.path()).expect("base");
    assert_eq!(base.chunk.max_passage_chars, 300);
}

#[test]
fn an_unknown_environment_lists_the_names_that_exist() {
    let dir = write_config(
        "[env.laptop.source]\ntype = \"local\"\n[env.prod.source]\ntype = \"local\"\n",
    );
    match config::load_env(dir.path(), Some("staging")) {
        Err(Error::Config { message, .. }) => {
            assert!(message.contains("laptop, prod"), "{message}")
        }
        other => panic!("expected a config error, got {other:?}"),
    }
}

#[test]
fn printed_text_reads_back_to_the_same_settings() -> Result<()> {
    let dir = write_config("[retrieve]\nalpha = 0.3\ntop_k = 9\n");
    let loaded = config::load(dir.path())?;
    let printed = render::text(&loaded)?;
    let back = write_config(&printed);
    assert_eq!(config::load(back.path())?, loaded);
    Ok(())
}

#[test]
fn printed_json_has_the_sections_of_the_text() -> Result<()> {
    let value = render::json(&Config::default())?;
    assert_eq!(value["retrieve"]["top_k"], 5);
    assert_eq!(value["chunk"]["overlap_chars"], 200);
    Ok(())
}

#[test]
fn find_root_walks_up_from_a_subfolder() {
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join(CONFIG_FILE), TEMPLATE).expect("config");
    let deep = dir.path().join("a/b");
    fs::create_dir_all(&deep).expect("folders");
    let root = config::find_root(&deep).expect("root found");
    assert_eq!(root, dir.path().canonicalize().expect("canonical"));
}

#[test]
fn find_root_is_none_for_a_missing_folder() {
    let dir = TempDir::new().expect("temp dir");
    assert!(config::find_root(&dir.path().join("nope")).is_none());
}

#[test]
fn collection_root_reports_a_missing_collection() -> Result<()> {
    let dir = TempDir::new().expect("temp dir");
    match config::collection_root(dir.path()) {
        Err(Error::NoCollection { start }) => assert_eq!(start, dir.path()),
        other => panic!("expected no_collection, got {other:?}"),
    }
    fs::write(dir.path().join(CONFIG_FILE), TEMPLATE).expect("config");
    assert!(config::collection_root(dir.path())?.is_dir());
    Ok(())
}

#[test]
fn environments_keep_separate_index_folders() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    let laptop = init::state_dir(root, Some("laptop"));
    let prod = init::state_dir(root, Some("prod"));
    assert_ne!(laptop, prod);
    assert_eq!(init::state_dir(root, None), root.join(".basamento"));
    Index::open_in(&laptop).expect("the laptop index opens");
    assert!(index_file(&laptop).is_file());
    assert!(
        !index_file(&prod).exists(),
        "syncing one environment must not create another's index"
    );
}

/// A small seeded generator: the same seed always gives the same settings, so a failure
/// names the seed that reproduces it. No dependency is needed for it.
#[cfg(test)]
struct Rng(u64);

#[cfg(test)]
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).expect("a small bound");
        usize::try_from(self.next() % n).expect("below the bound")
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        *items
            .get(self.below(items.len()))
            .expect("a non-empty choice")
    }
}

/// Settings drawn from every section's legal values, boundaries included.
#[cfg(test)]
fn generated(seed: u64) -> Config {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut config = Config::default();
    config.source.respect_gitignore = rng.pick(&[false, true]);
    config.source.watch = rng.pick(&[false, true]);
    config.chunk.max_passage_chars = rng.pick(&[1, 2, 50, 1600, 100_000]);
    config.chunk.overlap_chars = rng.below(config.chunk.max_passage_chars);
    config.embed.model = rng
        .pick(&[
            "intfloat/multilingual-e5-small",
            "a \"quoted\" name",
            "naïve ünïcode/model",
            "back\\slash # not a comment",
            "tab\tinside",
        ])
        .to_owned();
    config.retrieve.mode = rng.pick(&["words", "meaning", "hybrid"]).to_owned();
    config.retrieve.alpha = rng.pick(&[0.0, 1.0, 0.5, 0.25, 0.123, 0.999]);
    config.retrieve.top_k = rng.pick(&[1, 2, 10, 1000]);
    config
}

#[test]
fn printed_settings_read_back_to_the_same_settings_for_generated_settings() -> Result<()> {
    for seed in 0..300 {
        let config = generated(seed);
        let printed = render::text(&config)?;
        let back = write_config(&printed);
        assert_eq!(
            config::load(back.path())?,
            config,
            "seed {seed} printed:\n{printed}"
        );
    }
    Ok(())
}

#[test]
fn the_resolved_settings_of_an_environment_read_back_to_the_same_settings() -> Result<()> {
    for seed in 0..100 {
        let base = generated(seed);
        // The environment replaces the whole [source] and [store] sections, nothing else.
        let text = format!(
            "{}\n[env.lab.source]\ntype = \"local\"\nrespect_gitignore = true\nwatch = false\n[env.lab.store]\ntype = \"sqlite\"\n",
            render::text(&base)?
        );
        let dir = write_config(&text);
        let mut expected = base.clone();
        expected.source.respect_gitignore = true;
        expected.source.watch = false;
        let resolved = config::load_env(dir.path(), Some("lab"))?;
        assert_eq!(resolved, expected, "seed {seed}");
        let back = write_config(&render::text(&resolved)?);
        assert_eq!(config::load(back.path())?, resolved, "seed {seed}");
    }
    Ok(())
}

#[test]
fn an_unknown_strategy_or_unit_lists_the_accepted_values() {
    let strategy = load_error("[chunk]\nstrategy = \"sentences\"\n");
    assert!(
        strategy.contains("markdown, recursive, fixed, semantic"),
        "message was {strategy}"
    );
    let unit = load_error("[chunk]\nunit = \"words\"\n");
    assert!(unit.contains("chars, tokens"), "message was {unit}");
}

#[test]
fn semantic_threshold_is_refused_with_another_strategy() {
    let message = load_error("[chunk]\nstrategy = \"fixed\"\nsemantic_threshold = 0.5\n");
    assert!(
        message.contains("only used by strategy = \"semantic\""),
        "message was {message}"
    );
}

#[test]
fn semantic_threshold_outside_zero_to_one_is_refused() {
    let message = load_error("[chunk]\nstrategy = \"semantic\"\nsemantic_threshold = 1.5\n");
    assert!(message.contains("0 to 1"), "message was {message}");
}

#[test]
fn semantic_threshold_is_read_with_semantic() {
    let dir = write_config(
        "[chunk]\nstrategy = \"semantic\"\nsemantic_threshold = 0.7\nunit = \"tokens\"\n",
    );
    let loaded = config::load(dir.path()).expect("valid");
    assert_eq!(loaded.chunk.strategy, "semantic");
    assert_eq!(loaded.chunk.unit, "tokens");
    assert_eq!(loaded.chunk.semantic_threshold, Some(0.7));
}

#[test]
fn parent_max_without_parent_is_refused_by_name() {
    let message = load_error("[chunk]\nparent_max = 6400\n");
    assert!(message.contains("parent_max"), "{message}");
    assert!(message.contains("parent = true"), "{message}");
}

#[test]
fn parent_max_not_above_max_passage_names_both_keys() {
    let message =
        load_error("[chunk]\nparent = true\nmax_passage_chars = 1000\nparent_max = 1000\n");
    assert!(message.contains("parent_max"), "{message}");
    assert!(message.contains("max_passage_chars"), "{message}");
}

#[test]
fn parent_settings_are_read_and_default_to_four_times_max() {
    let dir = write_config("[chunk]\nparent = true\n");
    let loaded = config::load(dir.path()).expect("valid");
    assert!(loaded.chunk.parent);
    assert_eq!(loaded.chunk.parent_limit(), 6400);
}

#[test]
fn unknown_context_value_is_refused() {
    let message = load_error("[chunk]\ncontext = \"summary\"\n");
    assert!(message.contains("context"), "{message}");
}

#[test]
fn default_chunking_text_is_unchanged_by_the_new_settings() {
    let defaults = Config::default();
    assert_eq!(
        config::chunking_text(&defaults.chunk),
        "max_passage_chars=1600;overlap_chars=200"
    );
}

#[test]
fn parent_and_context_are_part_of_the_chunking_text() {
    let dir = write_config("[chunk]\nparent = true\ncontext = \"headings\"\n");
    let loaded = config::load(dir.path()).expect("valid");
    let text = config::chunking_text(&loaded.chunk);
    assert!(text.contains(";parent=true"), "{text}");
    assert!(text.contains(";context=headings"), "{text}");
}

#[test]
fn openai_settings_load_with_their_address_size_and_price() {
    let dir = write_config(
        "[embed]\nprovider = \"openai\"\nmodel = \"text-embedding-3-small\"\napi_key_env = \"OPENAI_API_KEY\"\ndimensions = 512\nprice_per_million_tokens = 0.02\n",
    );
    let loaded = config::load(dir.path()).expect("valid");
    assert_eq!(loaded.embed.provider, "openai");
    assert_eq!(loaded.embed.dimensions, Some(512));
    assert_eq!(loaded.embed.price_per_million_tokens, Some(0.02));
    assert_eq!(
        loaded.embed.base_url, None,
        "the default address is not written"
    );
}

#[test]
fn ollama_takes_a_local_address_and_no_key() {
    let dir = write_config(
        "[embed]\nprovider = \"ollama\"\nmodel = \"nomic-embed-text\"\nbase_url = \"http://127.0.0.1:11434\"\n",
    );
    assert!(config::load(dir.path()).is_ok());
}

#[test]
fn the_default_openai_address_needs_a_key_variable_name() {
    let message = load_error("[embed]\nprovider = \"openai\"\nmodel = \"m\"\n");
    assert!(message.contains("api_key_env"), "{message}");
}

#[test]
fn plain_http_is_refused_for_a_remote_address() {
    let message = load_error(
        "[embed]\nprovider = \"ollama\"\nmodel = \"m\"\nbase_url = \"http://ollama.example.com\"\n",
    );
    assert!(message.contains("https"), "{message}");
}

#[test]
fn onnx_refuses_an_address_and_zero_dimensions_are_refused() {
    let address = load_error("[embed]\nbase_url = \"https://example.com\"\n");
    assert!(address.contains("base_url"), "{address}");
    let zero = load_error("[embed]\nprovider = \"openai\"\napi_key_env = \"K\"\ndimensions = 0\n");
    assert!(zero.contains("dimensions"), "{zero}");
}
