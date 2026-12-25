# Gates

Every change to Basalt is judged by one script, `scripts/gates.sh`, and a pull request runs the same script on Linux (`.github/workflows/gates.yml`). It runs five checks. Run them all with `scripts/gates.sh`, or one with `scripts/gates.sh <check>`. It prints each check's result and exits non-zero if any failed. A missing tool fails its check and prints the install command with the pinned version; no check is skipped in silence.

Pinned tools: Kani 0.68.0, ael 0.2.0, cargo-llvm-cov 0.8.7.

## lints

Protects against panics and silent truncation. `Cargo.toml` carries a `[lints]` table that denies, in library and binary code: `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, indexing and slicing that can panic, string slicing, lossy integer casts (`cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap`) and `unsafe` code. Tests are exempt: `clippy.toml` allows the panicking lints in tests. The one `unsafe` block, which registers sqlite-vec, is in `src/sqlite_ext.rs` alone, under a scoped `#[allow(unsafe_code)]` listed in `gate-exceptions.md`.

Run alone: `scripts/gates.sh lints`.

## coverage

Protects against untested code. Line coverage of `src/`, measured with cargo-llvm-cov over the unit and integration tests, must be at least 85 % (`COVERAGE_MIN` in the script).

Run alone: `scripts/gates.sh coverage`.

## proofs

Protects the splitting decision, the part of chunking where an error would put text in the wrong passage. Kani proves, for every input within the bounds, four properties of `plan` in `src/plan.rs`:

- (a) no passage is longer than the configured limit, unless it is empty;
- (b) every block of a section appears as new text exactly once and in order; repeated text is only the overlap, and it is the stretch just before its new part;
- (c) the overlap is never longer than the configured overlap;
- (d) joining sizes never overflows.

The real splitter calls the same `plan` function the proofs check. The bounds: at most four blocks per proof, block lengths and limits up to 2^20 characters. A block longer than the limit is cut before the decision and is covered by a unit test. The proofs live in `src/plan/proofs.rs`, compiled only under `cfg(kani)`. The check reads Kani's output and fails unless every harness reports `VERIFICATION:- SUCCESSFUL` and its `N of M cover properties satisfied` line has N equal to M and above zero.

Run alone: `scripts/gates.sh proofs`.

To add a proof, add a `#[kani::proof]` harness with `kani::any()` inputs within the bounds, assume the bounds, and add at least one `kani::cover!` for the interesting case. Removing a proof is a `guards` finding.

## architecture

Protects the module boundaries. `.ael/system.k` declares Basalt's components and forbidden dependencies, and `ael check --strict` (ael 0.2.0) must pass. The boundaries:

- no library module depends on the command line (`cli`, the binary);
- the splitting and fusing component (`text`) depends on neither the index nor the model: it does no input or output;
- the external crates are checked by the script over the `use` lines and paths in `src/`, because ael cannot see them: `rusqlite` only in `index.rs`, the modules under `index/` and `vectors.rs`; `reqwest` only in `embed/fetch.rs`.

Every file under `src/` belongs to a component. `basalt` owns all of `src/`; a child component claims its files by name, and a new file falls into `basalt` without editing `.ael/`.

Run alone: `scripts/gates.sh architecture`.

## guards

Protects the rules themselves. Compared with a base commit (the argument, or `origin/main` when absent), the check fails when a change:

- adds an `#[allow]`, an `#[expect]` or a coverage exclusion (`cfg(coverage)`, `cfg(not(coverage))`, `LCOV_EXCL`) in `src/`, or an `ignore-filename-regex` in `scripts/` or `.cargo/`;
- removes or ignores a test or a proof; one moved word for word to another file is not removed, but one changed while it moves is;
- removes an `ael.Forbid`;
- lowers the coverage threshold in the script, or weakens a `[lints]` level.

The message names the file and line. A finding is lifted only by a row in `docs/contributing/gate-exceptions.md` (`| file | rule | reason |`) that is already in the base commit. The maintainer adds such rows in a commit of their own. A base commit without `scripts/gates.sh` is the bootstrap: its own lines count, and no file excuses anything there. Two lines are fixed in the script and accepted once: the sqlite-vec `#[allow(unsafe_code)]` in `src/lib.rs`, and the `#[ignore = "downloads the real model and ONNX Runtime"]` of `tests/model.rs`. The test-exemption attribute `#![cfg_attr(test, allow(...))]` in `src/lib.rs` and `src/main.rs` is accepted in every change when it reads as written: the guard compares it as a block with whitespace and commas removed, so rustfmt's line breaks do not matter, but one lint more does. It exempts only test code from the string and cast lints.

Run alone: `scripts/gates.sh guards [base]`. The tests in `tests/guards.rs` build small fixture repositories in a temporary folder, with a failing and a passing case for each rule.
