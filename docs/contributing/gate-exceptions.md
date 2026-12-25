# Gate exceptions

The `guards` check of `scripts/gates.sh` fails a change that adds an `#[allow]`, an `#[expect]` or a coverage exclusion in `src/`, removes or ignores a test or a proof, removes an `ael.Forbid`, or weakens a threshold. A finding is lifted only by a row below that names the file, the rule and the reason. A row counts only when it is already in the base commit: a change cannot excuse itself, and the maintainer adds rows in a commit of their own.

Rules: `allow`, `test`, `forbid`, `threshold`.

| file | rule | reason |
| --- | --- | --- |
| src/lib.rs | allow | Bootstrap: the one `unsafe` block, registering sqlite-vec with SQLite, lives alone in `src/sqlite_ext.rs`; this `allow(unsafe_code)` on that module is its only exception. |
| tests/model.rs | test | Bootstrap: the test that downloads the real model and ONNX Runtime is ignored by default, run with `cargo test -- --ignored`; the bootstrap change allows this one line. |
| src/sync.rs | test | The test of `text_of` moved with the function to `src/parse.rs`, with its three assertions (`empty_and_non_utf8_text_gives_its_skip_reason`). The maintainer compared both. This row is removed once that change is in. |
