# Gate exceptions

The `guards` check of `scripts/gates.sh` fails a change that adds an `#[allow]`, an `#[expect]` or a coverage exclusion in `crates/*/src/`, removes or ignores a test or a proof, removes an `ael.Forbid`, or weakens a threshold. A finding is lifted only by a row below that names the file, the rule and the reason. A row counts only when it is already in the base commit: a change cannot excuse itself, and the maintainer adds rows in a commit of their own.

Rules: `allow`, `test`, `forbid`, `threshold`, `ael`.

| file | rule | reason |
| --- | --- | --- |
| src/lib.rs | allow | Bootstrap: the one `unsafe` block, registering sqlite-vec with SQLite, lives alone in `src/sqlite_ext.rs`; this `allow(unsafe_code)` on that module is its only exception. |
| tests/model.rs | test | Bootstrap: the test that downloads the real model and ONNX Runtime is ignored by default, run with `cargo test -- --ignored`; the bootstrap change allows this one line. |
| crates/basalt-core/src/lib.rs | allow | The same `allow(unsafe_code)` on the sqlite-vec module, after the split into two crates. |
| crates/basalt-rag/src/compare_cmd.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. It also loses the ban on the model: the command is what loads the embedder and passes it to the library; the ban reached it only through a glob that matched its name. Remove this row once the split is committed. |
| crates/basalt-rag/src/main.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/main_tests.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/matrix_cmd.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/mcp/answer.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/mcp/config.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/mcp/mod.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/mcp/tools.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/progress.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
| crates/basalt-rag/src/watch_cmd.rs | ael | Moved from the library to the command line crate in the two-crate split, so the ban on depending on the command line cannot apply to it. Remove this row once the split is committed. |
