import ael
import ael.impl
import ael.ref

# basamento architecture. `basamento` is the library: it owns every file under crates/basamento-core/src/, so a new
# file falls in it without editing this spec. Its children own narrower globs inside it.
# The library holds all behaviour and never depends on the command line.
#
# The splitting and fusing component (`text`) does no input or output: it depends on
# neither the index, nor the model, nor the command line.
#
# External-crate boundaries (rusqlite, reqwest) are not visible to ael, so
# scripts/gates.sh `architecture` checks them over the `use` lines and paths in crates/basamento-core/src/.
# contributing/gates.md states the rule.

ael.Component("basamento") {
    title = "Basamento library"
    statement = "Turns folders into searchable collections: configuration, sync, query, init and the rest of the library. Owns every file under crates/basamento-core/src/ not claimed by a child."
    forbids = [
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

ael.Component("cli") {
    title = "Command line"
    statement = "The basamento binary: parses arguments and prints. Nothing in the library depends on it."
}

ael.Component("text") {
    parent = ref.component("basamento")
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
    parent = ref.component("basamento")
    title = "Index and vectors"
    statement = "Reads and writes the SQLite index and the sqlite-vec vector table. The only library modules that use rusqlite."
}

ael.Component("model") {
    parent = ref.component("basamento")
    title = "Embedding model"
    statement = "Downloads the embedding model and runs it. The only library module that uses reqwest."
}

ael.Component("contract") {
    parent = ref.component("basamento")
    title = "Pipeline contracts"
    statement = "The traits between the stages (Source, Parser, Chunker, Store and Retriever) and the types they pass. Stages use these traits only, never another stage's implementation."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "A contract never names the implementation behind it; the shared types live with the contract."
        }
        ael.Forbid(ref.component("retrieve")) {
            reason = "A contract never names the implementation behind it."
        }
        ael.Forbid(ref.component("parser")) {
            reason = "A contract never names the implementation behind it."
        }
        ael.Forbid(ref.component("source")) {
            reason = "A contract never names the implementation behind it."
        }
    ]
}

ael.Component("retrieve") {
    parent = ref.component("basamento")
    title = "Hybrid retrieval"
    statement = "Runs the word and meaning searches a mode needs and fuses their ranked lists. Reaches the index only through the Store contract."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Retrieval depends on the Store contract, never on the SQLite index."
        }
        ael.Forbid(ref.component("model")) {
            reason = "Retrieval receives the query vector from its caller; it never runs the model."
        }
    ]
}

ael.Component("parser") {
    parent = ref.component("basamento")
    title = "Parsing"
    statement = "Turns the bytes of one file into Markdown or plain text, or into PDF pages through the child process. Stages use the Parser contract only; it never names the index or the model."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Parsing turns file bytes into text; the index is not its concern."
        }
        ael.Forbid(ref.component("model")) {
            reason = "Parsing does not embed; the embedding model is a later stage."
        }
    ]
}

ael.Component("source") {
    parent = ref.component("basamento")
    title = "Local folder"
    statement = "Lists and reads the files of a folder. The first implementation of the Source contract."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Listing files does not depend on where the index lives."
        }
        ael.Forbid(ref.component("model")) {
            reason = "Listing files does not embed."
        }
    ]
}

ael.Component("errors") {
    parent = ref.component("basamento")
    title = "Error type"
    statement = "The one error type the library returns. It carries database errors as text and never names rusqlite."
}

impl.Bind(ref.component("cli")) {
    owns = [impl.glob("crates/basamento/src/**")]
}

impl.Bind(ref.component("basamento")) {
    owns = [impl.glob("crates/basamento-core/src/**")]
}

impl.Bind(ref.component("text")) {
    owns = [impl.glob("crates/basamento-core/src/chunk*"), impl.glob("crates/basamento-core/src/fuse*"), impl.glob("crates/basamento-core/src/plan*"), impl.glob("crates/basamento-core/src/plan/**")]
}

impl.Bind(ref.component("store")) {
    owns = [impl.glob("crates/basamento-core/src/index*"), impl.glob("crates/basamento-core/src/vectors*"), impl.glob("crates/basamento-core/src/sqlite_ext*")]
}

impl.Bind(ref.component("model")) {
    owns = [impl.glob("crates/basamento-core/src/embed/**")]
}

ael.Component("model-settings") {
    parent = ref.component("basamento")
    title = "Own model settings"
    statement = "Reads the `[embed.local.<name>]` tables of basamento.toml: the folder, pooling, prefixes and token limit of an own model. Checks the names against the catalogue ids of embed::catalogue; never touches the command line or a store."
    forbids = [
        ael.Forbid(ref.component("cli")) {
            reason = "The settings are read from the file; they never depend on the command line."
        }
        ael.Forbid(ref.component("store")) {
            reason = "Model settings never touch the SQLite index."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "Model settings never touch the Postgres store."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "Model settings never touch the Qdrant store."
        }
    ]
}

impl.Bind(ref.component("model-settings")) {
    owns = [impl.glob("crates/basamento-core/src/config/local.rs")]
}

impl.Bind(ref.component("contract")) {
    owns = [impl.glob("crates/basamento-core/src/contract*")]
}

impl.Bind(ref.component("retrieve")) {
    owns = [impl.glob("crates/basamento-core/src/retrieve*")]
}

impl.Bind(ref.component("parser")) {
    owns = [impl.glob("crates/basamento-core/src/parse.rs"), impl.glob("crates/basamento-core/src/pdf/**"), impl.glob("crates/basamento-core/src/isolate.rs")]
}

impl.Bind(ref.component("source")) {
    owns = [impl.glob("crates/basamento-core/src/scan*")]
}

impl.Bind(ref.component("errors")) {
    owns = [impl.glob("crates/basamento-core/src/error.rs")]
}

ael.Component("pgstore") {
    parent = ref.component("basamento")
    title = "Postgres store"
    statement = "The Postgres implementation of the Store contract (`[store] type = \"pgvector\"`): the schema, the SQL and the connection. Reaches the rest of the library through the contract only."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "The Postgres store is a second implementation of the Store contract; it never uses the SQLite index."
        }
        ael.Forbid(ref.component("model")) {
            reason = "The store holds vectors; it never runs the embedding model."
        }
        ael.Forbid(ref.component("parser")) {
            reason = "The store receives parsed passages; it never parses files."
        }
        ael.Forbid(ref.component("source")) {
            reason = "The store never lists or reads the folder."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("pgstore")) {
    owns = [impl.glob("crates/basamento-core/src/pgstore.rs"), impl.glob("crates/basamento-core/src/pgstore/**")]
}

ael.Component("qdrant") {
    parent = ref.component("basamento")
    title = "Qdrant store"
    statement = "The Qdrant implementation of the Store contract (`[store] type = \"qdrant\"`): points, payloads, filters and the HTTP requests. It sends requests through the Transport trait it owns; the HTTP client that implements it lives in the model component. Reaches the rest of the library through the contract only."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "The Qdrant store is a third implementation of the Store contract; it never uses the SQLite index."
        }
        ael.Forbid(ref.component("model")) {
            reason = "The store holds vectors; it never runs the embedding model."
        }
        ael.Forbid(ref.component("parser")) {
            reason = "The store receives parsed passages; it never parses files."
        }
        ael.Forbid(ref.component("source")) {
            reason = "The store never lists or reads the folder."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "The Qdrant store and the Postgres store are separate implementations of the contract."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("qdrant")) {
    owns = [impl.glob("crates/basamento-core/src/qdrant/**")]
}

ael.Component("compare") {
    parent = ref.component("basamento")
    title = "Environment comparison"
    statement = "`eval --compare`: the same questions over two environments, the difference of their numbers, and the refusal when the two are not built alike. Reaches the stores through the pipeline and the search only."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "The comparison opens stores through the pipeline; it never uses the SQLite index directly."
        }
        ael.Forbid(ref.component("model")) {
            reason = "The comparison receives its embedder from its caller; it never loads the model."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "The comparison reads stores through the Store contract, never a specific one."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "The comparison reads stores through the Store contract, never a specific one."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("compare")) {
    owns = [impl.glob("crates/basamento-core/src/compare*")]
}

ael.Component("remote") {
    parent = ref.component("basamento")
    title = "Cloud sources"
    statement = "Reads folders and documents from cloud services. Reaches the rest of the library through the Source contract only."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Cloud sources list and read documents; the index is not their concern."
        }
        ael.Forbid(ref.component("model")) {
            reason = "Cloud sources do not embed; the embedding model is a later stage."
        }
        ael.Forbid(ref.component("parser")) {
            reason = "Cloud sources hand over raw documents; parsing is a separate stage."
        }
        ael.Forbid(ref.component("retrieve")) {
            reason = "Cloud sources never search; retrieval reads the index only through the Store contract."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "Cloud sources never name a specific store implementation."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "Cloud sources never name a specific store implementation."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("remote")) {
    owns = [impl.glob("crates/basamento-core/src/remote/**")]
}

ael.Component("rerank") {
    parent = ref.component("basamento")
    title = "Reranking"
    statement = "Reorders the ranked passages of a search with a second scoring pass. Receives its candidates from its caller and never reads the index."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "Reranking scores the candidates it is given; it never reads the SQLite index."
        }
        ael.Forbid(ref.component("parser")) {
            reason = "Reranking orders passages; it never parses files."
        }
        ael.Forbid(ref.component("source")) {
            reason = "Reranking never lists or reads the folder."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "Reranking receives candidates through the contract, never from a specific store."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "Reranking receives candidates through the contract, never from a specific store."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("rerank")) {
    owns = [impl.glob("crates/basamento-core/src/rerank/**")]
}

ael.Component("commands") {
    parent = ref.component("basamento")
    title = "External commands"
    statement = "Runs the external commands a person configures for parsing or processing. Stages use the contracts only, never the command implementation."
    forbids = [
        ael.Forbid(ref.component("model")) {
            reason = "External commands run the configured program; the embedding model is a separate component."
        }
        ael.Forbid(ref.component("source")) {
            reason = "External commands never list or read the folder themselves."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "External commands never use a specific store implementation."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "External commands never use a specific store implementation."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("commands")) {
    owns = [impl.glob("crates/basamento-core/src/commands*.rs")]
}

ael.Component("evaluation") {
    parent = ref.component("basamento")
    title = "Evaluation"
    statement = "Measures how well a search answers a set of questions, and runs the matrix of settings that the measurements compare. Reaches the stores through the pipeline and the Store contract only."
    forbids = [
        ael.Forbid(ref.component("pgstore")) {
            reason = "Evaluation reads stores through the Store contract, never a specific one."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "Evaluation reads stores through the Store contract, never a specific one."
        }
        ael.Forbid(ref.component("cli")) {
            reason = "The library holds all behaviour and never depends on the command line."
        }
    ]
}

impl.Bind(ref.component("evaluation")) {
    owns = [impl.glob("crates/basamento-core/src/eval.rs"), impl.glob("crates/basamento-core/src/matrix/**")]
}

ael.Component("compare-command") {
    parent = ref.component("cli")
    title = "Compare command"
    statement = "The command line side of `eval --compare`: it asks the library for the comparison and prints it."
    forbids = [
        ael.Forbid(ref.component("store")) {
            reason = "The command prints a comparison; it never uses the SQLite index."
        }
        ael.Forbid(ref.component("pgstore")) {
            reason = "The command reads stores through the library, never a specific one."
        }
        ael.Forbid(ref.component("qdrant")) {
            reason = "The command reads stores through the library, never a specific one."
        }
    ]
}

impl.Bind(ref.component("compare-command")) {
    owns = [impl.glob("crates/basamento/src/compare_cmd.rs")]
}
