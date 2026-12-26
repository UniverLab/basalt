# Configuration

Every key of `basamento.toml` with its default, and the settings that go with them. A secret is never written in the file: a key that holds one names the variable that holds it.

`basamento init` writes every key with its default in a comment, so an empty `basamento.toml` works: a missing section or key takes its default. The keys, by section:

## Keys and defaults

### `[source]`

| Key | Default | Meaning |
|---|---|---|
| `type` | `"local"` | Where the files come from: `local`, `s3`, `azblob` or `gdrive` |
| `respect_gitignore` | `false` | `true` also leaves out the files that `.gitignore` lists |
| `watch` | `true` | `false` leaves the collection out of `watch` and `mcp`; a remote source cannot be watched |
| `bucket` | none | `s3` only: the bucket that holds the files |
| `prefix` | none | `s3` and `azblob`: only the objects under this prefix |
| `region` | none | `s3` only: the region. Needed unless `endpoint` is set or `AWS_REGION`/`AWS_DEFAULT_REGION` holds one; with `endpoint` and no region, those variables are read, else `auto` (as for R2). Without either, the source stops and names `AWS_REGION` |
| `endpoint` | none | `s3` and `azblob`: `s3`: another S3-compatible service, such as R2. `azblob`: the blob service, default `https://<account>.blob.core.windows.net`; for an emulator, include its account path, such as `http://127.0.0.1:10000/devstoreaccount1`. `https`, or `http` on this machine only |
| `access_key_env` | none | `s3` only: the name of the variable that holds the access key |
| `secret_key_env` | none | `s3` only: the name of the variable that holds the secret |
| `session_token_env` | none | `s3` only: the name of the variable that holds a session token |
| `account` | none | `azblob` only: the storage account |
| `container` | none | `azblob` only: the container |
| `account_key_env` | `AZURE_STORAGE_KEY` | `azblob` only: the name of the variable that holds the account key |
| `sas_token_env` | `AZURE_STORAGE_SAS_TOKEN` | `azblob` only: the name of the variable that holds a SAS token |
| `folder` | none | `gdrive` only: the Drive folder |
| `access_token_env` | `GDRIVE_ACCESS_TOKEN` | `gdrive` only: the name of the variable that holds the access token |

### `[parse]`

| Key | Default | Meaning |
|---|---|---|
| `timeout_seconds` | `120` | Limit of each command run, in seconds (1 or more) |
| `ocr` | none | Command for PDF pages with no text; `{page}` when present |
| `commands` | none | A table under `[parse.commands]`: each extension (`docx = [...]`) maps to the command that reads it, with `{input}` for the file |
| `pdf` | `pdf-extract` | The reader of PDF files: `pdf-extract`, `lopdf`, or a name in `[parse.readers]`; see [PDF readers](#pdf-readers) |
| `readers` | none | A table under `[parse.readers]`: each name maps to a command in the form of `[parse.commands]`, read as a PDF reader |

### `[chunk]`

| Key | Default | Meaning |
|---|---|---|
| `max_passage_chars` | `1600` | Longest passage, in units of `unit` |
| `overlap_chars` | `200` | Units repeated at the start of the next passage |
| `strategy` | `"markdown"` | `markdown`, `recursive`, `fixed` or `semantic` |
| `unit` | `"chars"` | `chars`, or tokens of the embedding model |
| `semantic_threshold` | `0.9` | With `strategy = "semantic"` only: where it cuts, from 0 to 1 |
| `parent` | `false` | `true` also keeps parents, which results return |
| `parent_max` | `6400` | With `parent = true` only: longest parent, larger than `max_passage_chars` |
| `context` | `"none"` | `none`, or `headings`: the title and heading path before each passage |

### `[embed]`

| Key | Default | Meaning |
|---|---|---|
| `provider` | `"onnx"` | `onnx` (this machine), `openai` or `ollama` (the text may leave the machine) |
| `model` | `"intfloat/multilingual-e5-small"` | The model that makes the meaning vectors |
| `local` | none | Own models, under `[embed.local.<name>]` (see below); `model` may name one |
| `base_url` | the provider's address | `openai` and `ollama` only |
| `api_key_env` | none | The name of the variable that holds the key, never the key |
| `dimensions` | none | `openai` only: the vector size; without it the first answer decides |
| `price_per_million_tokens` | none | Optional: the cost in US dollars that `sync` estimates |

#### Local models

`model` names a model of the catalogue below, or an own model. The default is the first row, and it is downloaded on first use with its pinned SHA-256 checks, into the Basamento folder shared by every collection. Nothing is downloaded for an own model.

| Model | Licence | Download | Dimensions | Token limit |
|---|---|---|---|---|
| intfloat/multilingual-e5-small (default) | MIT | about 487 MB | 384 | 512 |
| intfloat/multilingual-e5-base | MIT | about 1.13 GB | 768 | 512 |
| sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2 | Apache-2.0 | about 480 MB | 384 | 128 |

An own model is declared as a table per model, and `model` names it:

- `[embed.local.<name>]` holds `dir`, the folder that holds `model.onnx`, `tokenizer.json` and any external data file the model names. A relative `dir` is taken from the folder of `basamento.toml`; symlinks are followed.
- `pooling` is `mean` (the default) or `cls`.
- `query_prefix` and `passage_prefix` are the texts put before each query and each passage; both default to empty.
- `max_tokens` is the longest input in tokens, default 512. It sets the truncation and the limit of `[chunk] unit = "tokens"`.

A missing file stops with a message that names it. The model's identity is a hash of every regular file in `dir` and of these settings, so changing any of them makes `query` refuse until `sync` runs again. A name in `[embed.local]` cannot be a catalogue id. Own models are used with `provider = "onnx"` only.

### `[store]`

| Key | Default | Meaning |
|---|---|---|
| `type` | `"sqlite"` | `sqlite` (this folder), `pgvector` (Postgres) or `qdrant` |
| `url` | `"http://localhost:6333"` | `qdrant` only: the server; `http` only for this machine |
| `api_key_env` | none | `qdrant` only: the name of the variable that holds the API key |
| `url_env` | none | `pgvector` only: the name of the variable that holds the address |
| `schema` | `"basamento"` | `pgvector` only: the schema of the tables |
| `collection` | the collection's key | `pgvector`: the key of this collection; `qdrant`: the Qdrant collection |
| `index` | `"exact"` | `pgvector` only: `exact` or `hnsw` |

### `[retrieve]`

| Key | Default | Meaning |
|---|---|---|
| `mode` | `"hybrid"` | `words`, `meaning` or `hybrid`; `query --mode` sets it per search |
| `alpha` | `0.5` | Weight of meaning in hybrid search, from 0 to 1 |
| `top_k` | `5` | Results a query prints, unless `query --limit` says otherwise |
| `rerank` | `"none"` | `none`, or a cross-encoder model that reads the best results again |
| `rerank_candidates` | `50` | How many results of the chosen mode the second pass reads, from 5 to 200 |

### `[eval]`

| Key | Default | Meaning |
|---|---|---|
| `matrix` | none | A table `[eval.matrix]`: one key per setting, written as `"section.key"`, with the values that `eval --matrix` compares; see [Eval](commands.md#eval) |

## Other formats and scanned PDFs

Basamento reads Markdown, plain text and PDF itself. For other files, and for scanned PDFs, a
collection can name a program that makes the text: it goes in `basamento.toml`, and Basamento ships
none of them.

```toml
[parse]
timeout_seconds = 120                  # limit of each run, in seconds (default 120)
ocr = ["python3", "/absolute/path/rapidocr_page.py", "{input}", "{page}"]
[parse.commands]
docx = ["pandoc", "{input}", "-t", "markdown"]
```

- `[parse.commands]` maps an extension to a command. `{input}` is the file path; the program's
  standard output is the text. It runs without a shell, in a temporary folder, and is ended at
  `timeout_seconds` or when it writes more than 32 MiB.
- `ocr` runs for PDF pages with no text. With `{page}` it runs once per blank page; without it,
  it runs once for a PDF whose pages are all blank.
- A command that fails, times out or is not installed leaves its file out; `sync` says which
  file and why, and the rest of the sync goes on.
- The commands only run after you confirm them. `basamento sync` shows them and asks once, and
  asks again when they change; `sync --yes` confirms without asking. Without a terminal, sync
  stops before running anything. `query`, `mcp` and watchers leave unconfirmed files pending.
  The confirmation is kept in `~/.basamento/consent.toml`, outside the collection.
- Each output is cached, so a command runs once per file and command.

`{input}` is the PDF itself, and Tesseract cannot read a PDF, so an `ocr` command for scanned
pages has to turn each page into an image first. This script does that with Poppler's
`pdftoppm` and passes the page to Tesseract:

```sh
#!/bin/sh
pdftoppm -r 200 -png -f "$2" -l "$2" "$1" | tesseract stdin stdout
```

Save it as `ocr-page` in a folder on your PATH and make it executable; it needs Poppler's
`pdftoppm` and Tesseract installed.

Tesseract reads images (scans saved as PNG or JPEG). Tesseract 5 writes to standard output when
its output name is `stdout`, so the image types map straight to it:

```toml
[parse.commands]
png = ["tesseract", "{input}", "stdout"]
jpg = ["tesseract", "{input}", "stdout"]
```

Docling reads Office files, HTML and PDF, and writes Markdown into a folder rather than to standard
output, so the example takes a small script. It is written for the docling 2.x command line
(`pip install docling`); `--to md` and `--output DIR` are from its CLI reference, and this example
has not been run against a specific release here. Save this as `docling_md.sh`, make it executable,
and give its absolute path:

```sh
#!/bin/sh
# Prints the Markdown that docling makes of the file given as $1.
out=$(mktemp -d) || exit 1
docling --to md --output "$out" "$1" >/dev/null 2>&1 || { rm -rf "$out"; exit 1; }
cat "$out"/*.md
rm -rf "$out"
```

```toml
[parse.commands]
docx = ["sh", "/absolute/path/docling_md.sh", "{input}"]
pptx = ["sh", "/absolute/path/docling_md.sh", "{input}"]
```

RapidOCR (ONNX, CPU) is a light OCR engine. Install it with `pip install rapidocr onnxruntime
pypdfium2`, save this as `rapidocr_page.py`, and give its absolute path in `ocr`. The snippet
follows the RapidOCR 3.x Python API as published; it has not been run against a specific release
here:

```python
import sys, pypdfium2
from rapidocr import RapidOCR
page = pypdfium2.PdfDocument(sys.argv[1])[int(sys.argv[2]) - 1]
result = RapidOCR()(page.render(scale=200 / 72).to_numpy())
print("\n".join(result.txts or []))
```

### PDF readers

`pdf = "pdf-extract"` (the default) reads each page with `pdf-extract`, which places the spaces
from glyph positions, and falls back to `lopdf` when that fails. `pdf = "lopdf"` reads with `lopdf`
alone. Any other value must be a name in `[parse.readers]`, or `sync` and `config` refuse the file
and list the valid names. The names `pdf-extract` and `lopdf` cannot be used in `[parse.readers]`.

```toml
[parse]
pdf = "poppler"

[parse.readers]
poppler = ["pdftotext", "-layout", "{input}", "-"]
```

- A custom reader's standard output is the text of the whole file. A form feed (`\f`) separates
  the pages, so results cite page numbers. Output with no form feed is indexed without page
  numbers.
- One trailing form feed is ignored. An empty page keeps its number, and the page count need not
  match the PDF's.
- A custom reader runs under the same confirmation, `timeout_seconds` limit and failure reporting
  as `[parse.commands]`. A PDF with no text from it goes to `ocr`, as before.
- Changing `pdf`, or the command of the reader in use, reads the PDFs again on the next `sync`.
  Going back to a reader used before takes its text from the cache.
- `config` prints the reader in use as `# pdf reader: NAME`. An `[eval.matrix]` can vary `parse.pdf`,
  `parse.ocr` and `parse.timeout_seconds`; combinations that differ only in later stages share the
  parsed text, and the matrix table labels each combination with its reader.

## Postgres

A collection can keep its index in Postgres, so a team searches the same collection. Only the store changes; the folder and the commands stay the same:

```toml
[store]
type = "pgvector"
url_env = "BASAMENTO_PG_URL"   # the name of the variable that holds the connection address
schema = "basamento"           # optional: letters, digits and _ only
index = "exact"             # optional: exact (default) or hnsw
```

- The address is never written in `basamento.toml`. Set the variable, for example `export BASAMENTO_PG_URL=postgres://user:password@host:5432/db`. A missing variable is an error that names it.
- Several collections can share one database and schema without mixing: each is keyed by `collection`. Without it, the key is the name the folder is registered under (see [Collections](commands.md#collections)), or the folder's name when it is not registered. With `--env prod` the default key gets `@prod` added (`notes@prod`), so two environments of one folder do not share rows. Set `collection` yourself to pick a key; it is used as written, whatever environment is chosen.
- The first `sync` creates the schema and tables. It needs the `vector` extension and, for search by words, the `unaccent` extension. If the account may not create them, `sync` prints the exact SQL an administrator has to run, and stops.
- Connections use TLS unless the host is this machine (`localhost`, an address in 127.0.0.0/8 or `::1`, or a socket). A remote host always uses TLS and checks the server certificate; `sslmode` in the address cannot turn that off.
- Search by meaning uses the same distance as the SQLite index (`exact`). Search by words uses Postgres full-text search with the `simple` configuration and accents removed, so the results are not guaranteed to match SQLite's exactly.
- `index = "hnsw"` builds an approximate cosine index for search by meaning. The default `exact` scans every passage, and uses the same distance as SQLite.
- One sync at a time writes a collection. A second sync of the same collection stops with a busy error.
- A folder keeps a random id in `.basamento/collection.id`, and the store keeps the same id. A different folder that uses the same collection key is refused: give it its own `collection`.
- `status` shows the connection, the version of the `vector` extension and the size of this collection's rows in the tables, without indexes. Other collections of the same schema are not counted.
- `status` runs the same checks on the Postgres store as on the SQLite index, and before the first sync it says there is no index yet. The time of the last sync is not tracked for Postgres yet, so `status` shows `never`.

## Qdrant

A collection can keep its index in a Qdrant server. Only the store changes; the folder and the commands stay the same:

```toml
[store]
type = "qdrant"
url = "https://qdrant.example.com:6333"   # http is accepted only for this machine
collection = "notes"                      # the Qdrant collection that holds the points
api_key_env = "BASAMENTO_QDRANT_KEY"         # optional: the variable that holds the API key
```

- The key is never written in `basamento.toml`. Set the variable, for example `export BASAMENTO_QDRANT_KEY=...`. A missing variable is an error that names it, and no key appears in output, errors or `--json`.
- `http` is accepted only for `localhost`, an address in 127.0.0.0/8 or `::1`. An address with a user name or password is refused: the key goes in `api_key_env`.
- The first `sync` creates the Qdrant collection with a dense vector (the size of the embedding model, cosine distance) and a sparse vector for words. A collection that exists with another size or distance is refused and left unchanged.
- Several folders can share one Qdrant collection: each folder's points carry its own key (the folder's name, with `@env` when one is set), as with Postgres. The `collection` above is the Qdrant collection, not that key.
- Search by meaning is the same as with SQLite. Search by words uses sparse term vectors weighted by the server's inverse document frequency, so its results are not promised to be identical to SQLite's.
- Replacing a file writes its new passages first, then its file marker, then removes the old passages. A search never returns old and new passages together, and an interrupted replacement is finished by the next `sync`.
- Qdrant has no lock: only one machine may `sync` a collection at a time. The local lock covers one machine only.
- `status` shows the connection, the server version and the number of passages.

## Cloud sources

`[source] type` can also be a cloud bucket or folder. The collection, its searches and its settings stay the same; only the source changes:

```toml
[source]
type = "s3"                   # Amazon S3, or R2 and other compatible services with endpoint
bucket = "my-notes"
prefix = "team/"              # optional: only the objects under this prefix
region = "auto"               # optional
endpoint = "https://<account>.r2.cloudflarestorage.com"   # optional; https, or http on this machine only
access_key_env = "R2_ACCESS_KEY"   # optional: the variable that holds the key
secret_key_env = "R2_SECRET_KEY"   # optional: the variable that holds the secret
session_token_env = "R2_SESSION_TOKEN"   # optional: the variable that holds a session token
```

- `type = "azblob"` takes `account`, `container` and `prefix`, and optionally `endpoint` (the default is the account's blob address); its key is read from `AZURE_STORAGE_KEY` or, failing that, a SAS token from `AZURE_STORAGE_SAS_TOKEN` (or the names given by `account_key_env` and `sas_token_env`).
- `type = "gdrive"` takes `folder`; its access token is read from `GDRIVE_ACCESS_TOKEN` (or `access_token_env`).
- S3 reads `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` when no `*_env` name is given.

`basamento.toml` never holds a secret: it names the variable, and a missing variable stops the command with an error that names it. Basamento only reads from the source: nothing is written, moved or deleted there. Files over 64 MiB, Google-native files (Docs, Sheets and Slides, which have no bytes to read: export them first) and the types a folder skips are left out and listed as skipped. `sync` reads an object again only when its size or its change mark (ETag, MD5 or modification time) differs from the last sync, and removes the ones that are gone. A listing that comes back empty while the index holds files stops the `sync` with an error, and removes nothing. When the bucket or folder really is empty, `sync --allow-empty` accepts that listing and removes the files the index holds. A listing that fails or stops early (a later page that does not arrive) also removes nothing: the `sync` fails. An interrupted `sync` keeps each object it had already committed, so the next `sync` does not download those again. The exclusion rules are the folder's: a `.ragignore` object at the root (gitignore syntax), the `node_modules` and `target` folders, and with `respect_gitignore = true` the `.gitignore` objects. Watching a bucket for changes is not supported: `watch = true` is an error for a remote source.

A `query --json` result from a remote collection carries `uri`, the object's address (`s3://bucket/key`, `azblob://account/container/path` or `gdrive://folder/path`), with no credentials. `file` is still the relative path. A local result has no `uri`.

## Settings

`basamento.toml` has one section per stage. A missing section or key takes its default, so an empty file works. `init` writes every key with its default in a comment.

```toml
[source]
type = "local"                # local, s3, azblob or gdrive; the remote ones are described above
respect_gitignore = false     # true also leaves out the files that .gitignore lists
# watch = true                # false leaves this collection out of `watch` and `mcp`

[parse]                       # commands for other formats and scans; see Other formats and scanned PDFs above
# timeout_seconds = 120        # limit of each command run, in seconds (1 or more)
# ocr = ["ocr-page", "{input}", "{page}"]  # your own script, see the reference
# pdf = "pdf-extract"          # pdf-extract, lopdf, or a name in [parse.readers]; see PDF readers
# [parse.commands]             # extension = [program, arguments...]; {input} is the file

[chunk]
max_passage_chars = 1600      # longest passage, in units of `unit`
overlap_chars = 200           # units repeated at the start of the next passage
strategy = "markdown"         # markdown, recursive, fixed or semantic
unit = "chars"                # chars, or tokens of the embedding model
# semantic_threshold = 0.9    # with strategy = "semantic" only: where it cuts, from 0 to 1
# parent = false               # true also keeps parents, returned by results
# parent_max = 6400             # with parent = true only: longest parent, larger than max_passage_chars
# context = "none"              # none or headings: title and heading path before each passage

[embed]
provider = "onnx"             # onnx (this machine), openai or ollama (the text may leave the machine)
model = "intfloat/multilingual-e5-small"  # the model that makes the meaning vectors
# base_url = "https://api.openai.com/v1"  # openai and ollama only; ollama default http://localhost:11434
# api_key_env = "OPENAI_API_KEY" # openai: required for the default address; the variable holds the key
# dimensions = 1536            # openai only: vector size; without it the first answer decides
# price_per_million_tokens = 0.02  # optional: the cost in US dollars that sync and sync --dry-run estimate

[store]
type = "sqlite"               # sqlite (this folder's index), pgvector (Postgres, see Postgres above) or qdrant (see Qdrant above)
# url_env = "BASAMENTO_PG_URL"   # pgvector only: the variable that holds the connection address
# schema = "basamento"           # pgvector only: letters, digits and _
# collection = "notes"        # pgvector: the key of this collection in the shared tables; qdrant: the Qdrant collection
# index = "exact"             # pgvector only: exact or hnsw
# url = "https://qdrant.example.com:6333"  # qdrant only: the server; http only for this machine
# api_key_env = "BASAMENTO_QDRANT_KEY"        # qdrant only: the variable that holds the API key

[retrieve]
mode = "hybrid"               # words, meaning or hybrid (`query --mode` still sets it per search)
alpha = 0.5                   # weight of meaning in hybrid search, from 0 to 1
top_k = 5                     # results a query prints (parents with `[chunk] parent`), unless `query --limit` says otherwise
rerank = "none"               # "none", or "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1" to read the best results again
rerank_candidates = 50        # how many results of the chosen mode the second pass reads, from 5 to 200

[eval]                        # matrix = values to compare, see eval --matrix
```

### Remote embedding services

`provider = "openai"` and `provider = "ollama"` send the text of the passages, and the question of each search, to the address `base_url` names. With `ollama` on this machine (`localhost`, an address in 127.0.0.0/8 or `::1`) nothing leaves the machine and nothing is asked. A Unix socket address is not supported yet and is refused. For any other address `sync` first says which host will receive the text and how many tokens it is, and asks `Send ... ? [y/N]`. The tokens of these services are estimated as characters divided by four, and the notice says so. The cost is tokens over a million times `price_per_million_tokens`, in US dollars, shown with four decimals and labelled estimated; without that price the notice says `cost unknown: set price_per_million_tokens`. `sync --yes` confirms without asking; without a terminal and without `--yes` nothing is sent and the command fails saying so.

The answer is recorded in `.basamento/consent.json` as the host and the model. A later `sync` to the same host and model prints one line and goes on; a new host or a changed model asks again. `query`, `eval` and `mcp` send only the question, and refuse a remote service that no `sync` has confirmed for this collection's host and model: they say `run sync first`. The address `http` is accepted only for this machine; anything else needs `https`. The API key is never written in `basamento.toml` or the index, and a missing variable is an error that names it.

Passages go in batches of 64 texts. `watch` does not send to a remote service: it keeps only local collections up to date. A rate limit (429), a timeout (408), a server failure (5xx) or a dropped connection is retried after 1, 2, 4, 8 and 16 seconds, or the server's `Retry-After` when that is longer, up to 60 seconds; after five retries `sync` stops and the passages already embedded stay in the cache, so the next `sync` carries on. Other errors are not retried. An answer of another vector size than the index is refused before anything is written. Without `dimensions` the size is taken from the first answer and recorded in the index; changing the size makes the next `sync` embed every passage again. The `e5` prefixes are used only with the local model.

`respect_gitignore` is `false` by default, so files that git ignores are indexed. Set it to `true` to leave them out as well. `alpha` at 0.5 is the even split of hybrid search; words get the rest. Words and meaning searches ignore it.

`rerank = "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1"` adds a second pass: a cross-encoder reads the question with each of the best `rerank_candidates` results and orders them by its score, with the previous place kept. It reads the passage each result matched: with `[chunk] parent = true` that is the small passage, not the whole parent, and a text longer than the model takes is cut at its end. The model is about 471 MB and runs on this machine; `sync` or `query` says its size and downloads it on first use (`sync` fetches it before it indexes), and the MCP server never downloads it: without the file it answers without the second pass and says so in `notice`. `query --no-rerank` leaves the second pass out for one search. Each result then shows `rerank_score` and `previous_rank` in the JSON. It is off by default.

An unknown key, a wrong type or a value that is not accepted stops the command before any work, and the error names the file, the key and the accepted values. The former flat keys (such as `max_passage_chars` at the top level) are refused. A secret is never written in `basamento.toml`: a key such as `api_key` or `url` is refused, and the file names the environment variable that holds it instead, with the key and `_env` (`api_key_env` in `[embed]`, such as `api_key_env = "LAB_KEY"`). The name must be letters, digits and `_`, not starting with a digit. A missing variable is an error that names it, before any text is sent.

`chunk.max_passage_chars` must be above 0, and `chunk.overlap_chars` must be smaller than it. `chunk.strategy` and `chunk.unit` must be one of the values listed; an unknown one stops with a `config` error that lists them. With `provider = "onnx"`, `embed.model` must name a catalogue model or an own model of `[embed.local]`; any other name stops `sync` with a `config` error. With `openai` or `ollama` the name is passed to the service as it is written. Otherwise `sync` stops with a `config` error that names the file. A `query` that checks for changes reads `basamento.toml` to find them, so a broken file stops it with the same `config` error unless `--no-sync` is given. `query` never syncs after `embed.model` changed: it answers from the index, and meaning and hybrid search compare the model with the index (see above).

`basamento config` prints the settings the collection resolves to, as TOML text; `basamento config --json` prints the same settings as one JSON object. Reading the printed TOML back gives the same settings.

An environment replaces the `[source]` or `[store]` section (or both) of the file when you pass `--env NAME` to `sync`, `query`, `status`, `eval`, `config`, `mcp` or `watch`. Write it as `[env.NAME.source]` or `[env.NAME.store]`, with `type` set, because the whole section is replaced and nothing is merged. Each environment keeps its own index in `.basamento/env/NAME/`, so syncing one never changes another. An unknown name stops `sync`, `query`, `eval`, `config` and `mcp` with an error that lists the names that exist; `status` reports it as `broken` with the same list. `local` is reserved, and `init` does not take `--env`.

Queries and syncs work from any subfolder: they use the nearest parent folder that has a `basamento.toml`.
