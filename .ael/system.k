import ael
import ael.impl
import ael.ref

# basalt architecture. `basalt` is the library: it owns every file under src/, so a new
# file falls in it without editing this spec. Its children own narrower globs inside it.
# The library holds all behaviour and never depends on the command line.
#
# The splitting and fusing component (`text`) does no input or output: it depends on
# neither the index, nor the model, nor the command line.
#
# External-crate boundaries (rusqlite, reqwest) are not visible to ael, so
# scripts/gates.sh `architecture` checks them over the `use` lines and paths in src/.
# docs/contributing/gates.md states the rule.

ael.Component("basalt") {
    title = "Basalt library"
    statement = "Turns folders into searchable collections: configuration, sync, query, init and the rest of the library. Owns every file under src/ not claimed by a child."
    forbids = [
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

ael.Component("cli") {
    title = "Command line"
    statement = "The basalt-rag binary: parses arguments and prints. Nothing in the library depends on it."
}

ael.Component("text") {
    parent = ref.component("basalt")
    title = "Splitting and fusing"
    statement = "Cuts text into passages and fuses ranked lists. No input or output: no index, no model."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Splitting and fusing do no input or output; the index is I/O."
        }
        ael.Forbid(ref.component("model")) {
            reason = "Splitting and fusing do no input or output; the embedding model is I/O."
        }
    ]
}

ael.Component("store") {
    parent = ref.component("basalt")
    title = "Index and vectors"
    statement = "Reads and writes the SQLite index and the sqlite-vec vector table. The only library modules besides errors that use rusqlite."
}

ael.Component("model") {
    parent = ref.component("basalt")
    title = "Embedding model"
    statement = "Downloads the embedding model and runs it. The only library module that uses reqwest."
}

ael.Component("errors") {
    parent = ref.component("basalt")
    title = "Error type"
    statement = "The one error type the library returns. It wraps database errors, so it is the only module besides store that names rusqlite."
}

impl.Bind(ref.component("cli")) {
    owns = [impl.glob("src/main.rs")]
}

impl.Bind(ref.component("basalt")) {
    owns = [impl.glob("src/**")]
}

impl.Bind(ref.component("text")) {
    owns = [impl.glob("src/chunk*"), impl.glob("src/fuse*"), impl.glob("src/plan*"), impl.glob("src/plan/**")]
}

impl.Bind(ref.component("store")) {
    owns = [impl.glob("src/index*"), impl.glob("src/vectors*"), impl.glob("src/sqlite_ext*")]
}

impl.Bind(ref.component("model")) {
    owns = [impl.glob("src/embed/**")]
}

impl.Bind(ref.component("errors")) {
    owns = [impl.glob("src/error.rs")]
}
