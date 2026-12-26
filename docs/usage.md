# Using basalt-rag

`basalt-rag` turns a folder of notes into a collection you can search by words and by meaning.

## Start a collection

```sh
cd my-notes
basalt-rag init
```

You can also give a folder: `basalt-rag init my-notes` (default: the current folder).

This writes `basalt.toml` (the settings, with their defaults) and a `.basalt/` folder for the index. `.basalt/` has its own ignore file, so git will not commit the index by accident. Running `init` in a folder that already has a `basalt.toml` changes nothing in the folder, but still registers it if it is not registered yet.

`init` also gives the collection a name and registers it for you, so you can search it from any folder (see [Collections](#collections)). The name comes from the folder's name: lowercased, with each character other than a letter, digit, `-` or `_` turned into `-`, and the ends trimmed (a folder with no usable characters is named `collection`). Choose another with `--name` when you register the folder:

```sh
basalt-rag init --name papers
```

Names use 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit. A name that another folder already has is refused, and the message suggests a free one, such as `papers-2`. Nothing is written in the folder when the name is refused. A folder that is already registered keeps its name: `--name` does not rename it, and `init` says which name it has.

## Index the files

```sh
basalt-rag sync
```

`sync` registers the collection too, if it is not registered yet (for example after you deleted its entry in the list). It says so on the first line when it does.

The collection reads the `.md`, `.txt` and `.pdf` files under its folder and keeps their passages in `.basalt/index.db`. Only what changed is read again:

- A file is read again when its size or modification time changed. If its content is the same after all, nothing else happens.
- A second `sync` with no changes embeds nothing and says so.
- A renamed or moved file keeps its vectors: a passage whose text was already embedded for the model is never embedded twice.
- A file you delete leaves the index on the next `sync`.
- Hidden files and folders, `.git`, `node_modules`, `target` and `.basalt` are never indexed.
- `.ragignore` at the collection root excludes files. It uses the same syntax as `.gitignore`, for example `drafts/` or `*.private.md`. A file that you add to it leaves the index on the next `sync`.
- Files that git ignores are indexed unless `basalt.toml` sets `respect_gitignore = true` in `[source]`.

`sync` ends with one line: how many files changed and were removed, how many passages were embedded, what the index holds, and which files were skipped and why.

After an update of `basalt-rag`, an index made by the older version is upgraded in place the first time it is used, and your collection keeps answering. If it cannot be upgraded, the command says so, and the next `sync` builds the index again from the folder; nothing in the folder is changed. An index made by a newer version of `basalt-rag` is never changed: each command that needs it stops and asks you to update `basalt-rag`.

`sync` also gives each passage a meaning vector, made by a model that runs on your own CPU. With the default `provider = "onnx"` nothing about your documents leaves the machine (a remote provider is described in [Remote embedding services](#remote-embedding-services)). The first `sync` downloads the model (`intfloat/multilingual-e5-small`, about 470 MB), and on Linux the ONNX Runtime library (about 8 MB). Before each download it prints what it fetches, from where and how big it is. Both are stored once per user in `~/.basalt`, shared by every collection, and checked against pinned SHA-256 values. A file that fails the check is deleted. Later syncs need no network. While new passages are embedded, `sync` prints progress to stderr: passages done, the total and the time left. If the model cannot be fetched, `sync` fails and names what it could not download; the previous index stays usable. If you stop a `sync` part way, the next one carries on: the passages already embedded are kept. Changing `embed.model` makes the next `sync` embed every passage again.

Parsed text and vectors are kept in a cache, `.basalt/cache.db`, shared by every environment of the collection. A file whose bytes did not change is not parsed again, and a passage whose text was embedded before is not embedded again, even in another environment. Changing `[chunk]` re-splits the files without parsing them again; changing `[retrieve]` parses and embeds nothing. A repeated question is not embedded again either. The cache holds the text of your documents, so it is as private as the index: on Unix the `.basalt` folder is readable only by you (0700) and the cache file too (0600). On Windows the permissions of your user profile apply and nothing is changed. A cache entry that fails its checksum is computed again, and `sync` says how many it found damaged.

`basalt-rag sync --dry-run` shows what a sync would do and writes nothing: how many files and passages would be reused and how many are new, and how many tokens would be embedded. `--json` prints the same as one JSON document. It never downloads the model. If the model's tokenizer is not on disk yet, it gives the number of characters instead and says that the tokens are known after the first `sync`.

`basalt-rag cache` shows the entries and the size of each stage of the cache. `basalt-rag cache prune` removes the entries that no index of the collection uses and says how much space it freed.

Only one `sync` runs in a collection at a time. A second one waits up to 30 seconds, then stops with a `busy` error. When the lock is held by the watcher, the error also says that the watcher may be updating the collection.

Markdown is split by heading, then by paragraph. Code blocks and tables are not cut unless they alone are longer than `chunk.max_passage_chars`. `[chunk] strategy` chooses the cut: `markdown` (the default, above), `recursive` (sections, then paragraphs, sentences and words, cutting only what is too long), `fixed` (equal windows, ignoring headings; a window takes the heading path its lines share) or `semantic` (cuts where the meaning of neighbouring sentences changes, using the embedding model; `sync` makes the vectors). `[chunk] unit = "tokens"` counts the limit and the overlap in tokens of the embedding model instead of characters. `[chunk] semantic_threshold` (from 0 to 1, default 0.9) is refused with any other strategy. `preview` does not load the model, so it refuses `semantic` and `unit = "tokens"`; run `sync` for those.

`[chunk] parent = true` also keeps parents: whole neighbouring passages of the same section, up to `chunk.parent_max` (default four times `chunk.max_passage_chars`, and larger than it). Searches still match the small passages, but a result is the parent: its text and its lines or pages, with `matched`, the places of the passages that found it. Several passages of one parent give one result, and `--limit` counts parents. `[chunk] context = "headings"` puts the document title and the heading path before each passage in the text that is embedded and matched by words; the text shown never carries it. The context is at most 200 characters, its title at most 80, and it is never written by a language model. `none` is the default. With both settings off, results are the same as before.

PDF files are read page by page. Each passage records the pages it spans, and `query` cites them as `pages 3-4` (or `page 3` when it is one page) where Markdown cites lines. Words split by a hyphen at a line end are joined. A header, footer or page number is left out when the same line repeats on at least half of the pages, in a document of three pages or more.

- Each PDF is read in its own process with a 30-second limit. A file that crashes or runs past the limit is reported by name with the reason (`crashed: ...` or `timed out`), and the rest of the sync goes on. A failed file is not read again until it changes.
- A PDF with no text layer (a scan) is reported as `scanned: no text layer` and is not indexed, unless `[parse] ocr` names a command that reads it (see [Other formats and scanned PDFs](#other-formats-and-scanned-pdfs)). Basalt does not ship an OCR engine. An encrypted PDF is reported as `encrypted`.
- A paragraph never runs over a page break, so a passage cites the page it is on; a word split across two pages is not joined.
- Reading order is best effort: in two-column papers the lines of the two columns can be mixed in one passage.
- Images, tables as structured data, and Office formats are not read.

## Watch

```
basalt-rag watch
basalt-rag watch notes
```

`watch` keeps the registered collections up to date while their files change, so the next question already finds the new text. It watches every registered collection with a local source, or only the names given. Each update prints one line: the collection, the files added (`+`), changed (`~`, not counting the added ones) and removed (`-`), the passages embedded and the time, for example `notes: +2 ~1 -1, 14 embedded, 0.8 s`. `--env NAME` watches through that environment's source and store, as `sync --env` does. An unknown name is reported for each collection, and each one is tried again later with the waits below. Leave it running in a terminal, or install it as a service (below).

An event only wakes the watcher. What changed is decided by the same check as `sync`: size, modification time and SHA-256. A burst of changes is grouped: the update starts 2 seconds after the last change, and at the latest 30 seconds after the first. Only the passages whose text changed are embedded; a moved file embeds nothing.

A full sync runs when `watch` starts and every 6 hours, so nothing is lost when the system drops events. When the system limit of watched folders is reached, that collection is checked every 60 seconds instead, and the message says so. On Linux it names the setting `fs.inotify.max_user_watches` and the command that raises it, for example `sudo sysctl fs.inotify.max_user_watches=524288`; `basalt-rag` never runs that command itself.

- Ignore rules, `.basalt/` and the accepted formats are the same as in `sync`.
- `[source] watch = false` in `basalt.toml` leaves a collection out of `watch`. Changing it, or the `basalt.toml` itself, takes effect without restarting, and so does adding or removing a collection in the registry.
- A collection with a remote source is not watched; run `basalt-rag sync` on a schedule for it.
- Only one watcher works on a collection at a time. A second one leaves that collection alone and says so. A manual `sync` waits up to 30 seconds for the watcher's update.
- The model is loaded on the first change that needs it and released after 5 minutes without changes.
- A failed update is tried again after 1, 2, 4, 8, 16 and 32 minutes, then every 60 minutes, without stopping the other collections. A success, or a new change in that collection, starts the waits again.
- `basalt-rag mcp` watches the collections while it runs, unless it is started with `--no-watch`. Its lines go to stderr, because stdout carries the protocol.

### Run it as a service

`basalt-rag watch --install` creates a service of your user that runs `watch` at logon and starts it now. Nothing is installed without this flag, and no administrator rights are needed:

- Linux: a systemd user service, `~/.config/systemd/user/basalt-watch.service`.
- macOS: a launchd agent, `~/Library/LaunchAgents/org.univerlab.basalt-watch.plist`.
- Windows: a logon task named `BasaltWatch`.

The service runs the `basalt-rag` program you installed it from, by its full path. `basalt-rag watch --uninstall` stops the service and removes it. A file that Basalt did not write at that path is never replaced.

`basalt-rag status` ends with one line that says whether a watcher is running on the collection and whether the service is installed and active.

## Collections

A collection is a folder with a `basalt.toml`. Each one keeps its own index inside its folder. Your registered collections are listed in a small file per user, `collections.toml` in `~/.basalt`, which holds only names and folders. It is the only thing about collections kept outside the folders (the embedding model is kept in `~/.basalt` too, as before).

```sh
basalt-rag collections
```

prints each registered collection: its name and folder, how many files and passages it indexes, when it was last synced (`never` before the first sync), and whether its folder is missing. The count and the time are shown with `-` when the folder is missing; an index that cannot be read is listed with the reason.

To stop searching a collection by its name, forget it:

```sh
basalt-rag collections forget papers
```

This removes the registration only. The folder and its index are left as they are, and `sync` inside the folder registers it again.

A query chooses its collections like this:

- `--in papers,notes` searches those collections, by name.
- `--all` searches every registered collection.
- With neither, the query searches the collection that holds the current folder, whether or not it is registered. Outside any collection it fails and lists the registered names.

An unknown name is an error that lists the registered names. When several collections are searched, the results are merged into one ranking, and each result names its collection: `[papers] notes/a.md, lines 5-7`. The scores of different indexes are not comparable, so the merge ranks by position in each collection (reciprocal rank fusion), not by score.

A collection that is missing, or whose index cannot be read, does not stop the search: the others answer, and the problem is printed on stderr (and listed under `problems` with `--json`). The command fails only when every collection it searched failed.

## Search

```sh
basalt-rag query "calibration balance"
basalt-rag query "calibration balance" --in papers,notes
basalt-rag query "calibration balance" --all
basalt-rag query "calibracion" --limit 10
basalt-rag query "how often to check the scale" --mode meaning
basalt-rag query "calibracion" --mode words --json
basalt-rag query "calibracion" --no-sync
```

Before it answers, `query` looks for files that changed since the last `sync`. If up to 20 changed, it syncs them first and says so on stderr. If there are more, it answers from the index as it is and says how many files are waiting and that `basalt-rag sync` updates them. If another sync is running in the collection, `query` waits about 2 seconds and then answers from the index as it is. `--no-sync` skips the check. With a remote `[embed]` provider `query` never syncs: it answers from the index and says how many files wait for `basalt-rag sync`, because only `sync` sends passages to a service. The check compares names, sizes and times; it reads no file that did not change, so a query over an unchanged folder adds no noticeable delay.

`--mode` chooses the search:

- `hybrid` (the default, or the `mode` of `[retrieve]`) combines the two searches below, so it finds both exact words and passages that mean the same thing, even in another language.
- `words` returns passages that contain every word. Case and accents are ignored, so `calibracion` finds `calibración`. It never loads the model, so it works offline without a download.
- `meaning` returns the passages closest in meaning to the query.

Each result shows its file (relative to the collection), its heading path, its lines (or its pages, for a PDF) and the text. With `[chunk] parent = true` a result is a parent. `--limit N` sets how many results are printed (at least 1), and it counts parents in that case. Without it, the count is `top_k` of `[retrieve]` in `basalt.toml`, which is 5 when the file does not set it.

Meaning and hybrid search need the model that `sync` used. A query that has to sync changed files loads the model too, and downloads it if it is missing. If the model files are not in `~/.basalt` yet, they are fetched first, with the same messages as `sync`. If you change `embed.model` in `basalt.toml`, they refuse and name `sync`; run `basalt-rag sync` to embed the passages again, or use `--mode words` in the meantime.

`--where` searches only the passages that meet its conditions, joined by `and`. The filter applies inside the index, before the limit, so the results are still `--limit` passages:

```bash
basalt-rag query "torque" --where 'path ~ "notes/**" and modified >= 2026-01-01'
basalt-rag query "torque" --where 'status = "open" and tags has "wheels"'
```

- `path = "notes/a.md"` or `path ~ "notes/**"`: the path relative to the collection. In a `~` pattern `*` stops at a `/` and `**` does not.
- `ext = md`: the extension, without the dot.
- `modified >= DATE` and `modified <= DATE`: the file's modification time. A plain date covers the whole day, in UTC; RFC 3339 gives an instant, for example `2026-01-31T09:00:00+01:00`.
- Any other name is a field of the document, read from the YAML block at the top of a Markdown file (between two `---` lines). `=`, `!=`, `>=` and `<=` compare with a value of the same type: text (in quotes, or a bare word), a number, a date, or `true`/`false`. A document without the field never matches. `has` matches a list when one element is equal. Use `meta.NAME` for a field named like a built-in, such as `meta.path`. The block is not part of the text of the passages. Only text, numbers, dates, `true`/`false` and lists of them become fields; nested values are left out.
- There is no `or` and no parenthesis. A condition that cannot be read is refused with its column and an example, and exit code `1`.

A file whose block cannot be read is indexed without fields. A field no document has gives no results, and the output names it: a line on stderr, a `missing_fields` list in `--json` (each item with its `collection` and `field`), and the `notice` of the MCP `search`. The index format is version 5: an index from an older Basalt is upgraded, and its files are read again by the next `sync`.

With `--json`, the output is one document:

```json
{"version": 4, "query": "calibracion", "mode": "hybrid", "pending_files": 0, "results": [{"collection": "notes", "file": "notes/a.md", "heading_path": "Lab > Setup", "start_line": 5, "end_line": 5, "page_start": null, "page_end": null, "text": "...", "found_by": "hybrid", "ranks": {"words": 1, "meaning": 3}, "score": 0.0325}], "problems": []}
```

`collection` names the collection a result comes from. `problems` lists each collection that could not answer, with `collection`, `code` and `message`; it is empty when all of them answered.

For a PDF passage, `start_line` and `end_line` are `null` and `page_start` and `page_end` give the first and last page; for Markdown and text they are `null`.

`pending_files` is the number of changed files that are still not in the index: zero after a sync, and zero with `--no-sync`, which does not check. When it is above zero, the results come from the index as it is.

`found_by` says which search ranked the passage: `words`, `meaning`, or `hybrid` when both did. `ranks` gives its 1-based place in each search, or `null` when that search did not find it. `score` is the fused score; higher is better.

Errors under `--json` are printed the same way on stdout, with `"error": {"code": ..., "message": ...}`. Codes: `no_collection`, `unknown_collection`, `name_taken`, `bad_name`, `registry`, `empty_query`, `bad_limit`, `bad_filter`, `io`, `config`, `db`, `model`, `model_mismatch`, `network`, `busy`, `internal`, `eval`. A problem of one collection among several has the code `missing_folder` when its folder is gone. `internal` means a step that cannot fail for valid input did fail (a bug); it is reported with the message and the command.

Exit codes: `0` success, `1` error, `2` wrong usage.

## Other formats and scanned PDFs

Basalt reads Markdown, plain text and PDF itself. For other files, and for scanned PDFs, a
collection can name a program that makes the text: it goes in `basalt.toml`, and Basalt ships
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
- The commands only run after you confirm them. `basalt-rag sync` shows them and asks once, and
  asks again when they change; `sync --yes` confirms without asking. Without a terminal, sync
  stops before running anything. `query`, `mcp` and watchers leave unconfirmed files pending.
  The confirmation is kept in `~/.basalt/consent.toml`, outside the collection.
- Each output is cached, so a command runs once per file and command.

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

## Postgres

A collection can keep its index in Postgres, so a team searches the same collection. Only the store changes; the folder and the commands stay the same:

```toml
[store]
type = "pgvector"
url_env = "BASALT_PG_URL"   # the name of the variable that holds the connection address
schema = "basalt"           # optional: letters, digits and _ only
index = "exact"             # optional: exact (default) or hnsw
```

- The address is never written in `basalt.toml`. Set the variable, for example `export BASALT_PG_URL=postgres://user:password@host:5432/db`. A missing variable is an error that names it.
- Several collections can share one database and schema without mixing: each is keyed by `collection`. Without it, the key is the name the folder is registered under (see [Collections](#collections)), or the folder's name when it is not registered. With `--env prod` the default key gets `@prod` added (`notes@prod`), so two environments of one folder do not share rows. Set `collection` yourself to pick a key; it is used as written, whatever environment is chosen.
- The first `sync` creates the schema and tables. It needs the `vector` extension and, for search by words, the `unaccent` extension. If the account may not create them, `sync` prints the exact SQL an administrator has to run, and stops.
- Connections use TLS unless the host is this machine (`localhost`, an address in 127.0.0.0/8 or `::1`, or a socket). A remote host always uses TLS and checks the server certificate; `sslmode` in the address cannot turn that off.
- Search by meaning uses the same distance as the SQLite index (`exact`). Search by words uses Postgres full-text search with the `simple` configuration and accents removed, so the results are not guaranteed to match SQLite's exactly.
- `index = "hnsw"` builds an approximate cosine index for search by meaning. The default `exact` scans every passage, and uses the same distance as SQLite.
- One sync at a time writes a collection. A second sync of the same collection stops with a busy error.
- A folder keeps a random id in `.basalt/collection.id`, and the store keeps the same id. A different folder that uses the same collection key is refused: give it its own `collection`.
- `status` shows the connection, the version of the `vector` extension and the size of this collection's rows in the tables, without indexes. Other collections of the same schema are not counted.
- `status` runs the same checks on the Postgres store as on the SQLite index, and before the first sync it says there is no index yet. The time of the last sync is not tracked for Postgres yet, so `status` shows `never`.

## Qdrant

A collection can keep its index in a Qdrant server. Only the store changes; the folder and the commands stay the same:

```toml
[store]
type = "qdrant"
url = "https://qdrant.example.com:6333"   # http is accepted only for this machine
collection = "notes"                      # the Qdrant collection that holds the points
api_key_env = "BASALT_QDRANT_KEY"         # optional: the variable that holds the API key
```

- The key is never written in `basalt.toml`. Set the variable, for example `export BASALT_QDRANT_KEY=...`. A missing variable is an error that names it, and no key appears in output, errors or `--json`.
- `http` is accepted only for `localhost`, an address in 127.0.0.0/8 or `::1`. An address with a user name or password is refused: the key goes in `api_key_env`.
- The first `sync` creates the Qdrant collection with a dense vector (the size of the embedding model, cosine distance) and a sparse vector for words. A collection that exists with another size or distance is refused and left unchanged.
- Several folders can share one Qdrant collection: each folder's points carry its own key (the folder's name, with `@env` when one is set), as with Postgres. The `collection` above is the Qdrant collection, not that key.
- Search by meaning is the same as with SQLite. Search by words uses sparse term vectors weighted by the server's inverse document frequency, so its results are not promised to be identical to SQLite's.
- Replacing a file writes its new passages first, then its file marker, then removes the old passages. A search never returns old and new passages together, and an interrupted replacement is finished by the next `sync`.
- Qdrant has no lock: only one machine may `sync` a collection at a time. The local lock covers one machine only.
- `status` shows the connection, the server version and the number of passages.

## Status

When search does not give what you expect, `status` explains why:

```sh
basalt-rag status
basalt-rag status --json
```

The first line says whether the collection is `ready`, `out of date` or `broken`. A healthy collection fits on that line and a few more: the counts, the model and whether it is downloaded, the size of the index and of the shared models, and the time of the last sync (`never` before the first one). When something is wrong, the lines below it list each problem, with the command that fixes it on the line after:

```
out of date: 2 files changed, added or removed since the last sync.
files: 12, passages: 340, pending: 2
...
- 2 files changed, added or removed since the last sync
  fix: basalt-rag sync
```

What `status` looks for:

- No index yet, before the first `sync`: `out of date`, fixed by `sync`.
- A changed or new file, or a deleted one: `out of date`, fixed by `sync`.
- An index made with another model, or with other `chunk` settings (`max_passage_chars`, `overlap_chars`, `parent`, `parent_max` or `context`) than `basalt.toml` asks for: `out of date`, fixed by `sync`.
- An index made by an older version of Basalt: `out of date`, fixed by `sync`.
- An index made by a newer version of Basalt: `broken`, fixed by updating `basalt-rag`. The index is readable, so it is not the "cannot be read" case below; it is left untouched.
- A `basalt.toml` that does not parse, an `embed.model` this version does not support, or an index that cannot be read: `broken`. The fix is named on its line.
- Files that were skipped, with the reason, and files that produced no passages (empty ones, for example): listed, but they do not change the verdict, which stays `ready`.
- Files whose YAML block could not be read: listed with a count, as `N with an unreadable YAML block: indexed without fields`. They are indexed, so they do not change the verdict either; their fields are simply missing from `--where`.
- Commands in `[parse]` that you have not confirmed yet: `commands not confirmed, so files they read are left out of search`, fixed by `sync`. The verdict stays `ready`; the files they read wait for that confirmation (see [Other formats and scanned PDFs](#other-formats-and-scanned-pdfs)).

`--json` prints the same content as one document, with `"version": 1`: `verdict` (`ready`, `out_of_date` or `broken`), `files`, `passages`, `pending`, `model` (`name` and `downloaded`), `index_bytes`, `models_bytes`, `last_sync` (seconds since 1970, or `null`), `skipped`, `empty_files` and `unreadable` (the number of files whose YAML block could not be read), and `problems`, each with its `verdict`, `message` and `fix`.

`status` exits with `1` only when the collection is broken, and with `0` when it is ready or out of date. It never changes the index or the folder, and never downloads anything, so it works offline. If the folder is not a collection, it fails as the other commands do.

## Eval

`eval` tells you from numbers whether a change to the configuration made search better or worse. It reads `eval/qa.jsonl` in the collection, one question per line:

```json
{"query": "how often do I check the balance", "expected_sources": [{"path": "notes/scale.md", "heading": "Calibration"}]}
```

A question may also take `where`, the same conditions as `query --where` (see [Search](#search)). Only the passages that meet them are searched for that question, so the expected sources must be among them:

```json
{"query": "how often do I check the balance", "where": "status = \"open\"", "expected_sources": [{"path": "notes/scale.md", "heading": "Calibration"}]}
```

`expected_sources` lists the places that should answer the question: `path` is relative to the collection, and `heading` (text the heading path must contain) or `page` (for a PDF) narrow it. A passage counts as found when it is in that file and matches the heading or page that is named. With `[chunk] parent = true` a parent counts when it covers that file and the heading or page named, so a passage found inside it is enough.

```sh
basalt-rag eval
basalt-rag eval --set my-questions.jsonl --k 10
basalt-rag eval --failures
basalt-rag eval --json
basalt-rag eval --min-recall 0.8
```

It runs the three modes (`words`, `meaning`, `hybrid`) and reports, for each one, the mean recall@k, MRR and nDCG@k over the answered questions. `--k` is the cutoff (default 5, at least 1). The text starts with the model, the passage settings and the number of passages in the index, because two reports with different ones are not comparable. Then come the counts: `questions` is the number of lines, `answered` the ones with an expected source in the index, and `not in the index` the ones whose expected sources are all missing from it. Those are left out of the means.

- `--failures` lists the questions whose expected source did not appear in the first k hybrid results, with the sources missing and the files that came back instead.
- `--json` prints the same numbers as one document (`json_version` 1), with the failures always included.
- `--min-recall` makes the command fail with exit code 1 when hybrid recall@k is below the value, for use in CI. The message gives the recall it reached. It fails too when no question is answered, because recall cannot be checked then.

`eval` changes nothing. It does not sync the folder, and it does not write the index; when changed files are not in the index yet, it says so, and the numbers come from the index as it is. Run `basalt-rag sync` first to measure the current notes. The same questions over the same index give the same numbers every run. Meaning and hybrid need the model, which is loaded as for `query`.

When `rerank` is on in `basalt.toml`, `eval` adds one more row, `reranked`: hybrid search with the second pass, scored the same way. Its line also gives the median and the 95th percentile of the query time, `query p50 … ms p95 … ms`, and the JSON row carries them as `p50_ms` and `p95_ms`. The times include the second pass, so the row shows what it costs. Without the second pass there is no such row and no timing.

#### Choosing a configuration: `eval --matrix`

`[eval.matrix]` lists the values to compare, one key per setting of `[chunk]`, `[embed]` or `[retrieve]`, written as `"section.key"`:

```toml
[eval.matrix]
"chunk.strategy" = ["markdown", "fixed"]
"retrieve.alpha" = [0.3, 0.5, 0.7]
```

`basalt-rag eval --matrix` measures every valid combination over the same questions and prints a table ordered by nDCG@k, then recall@k. Each combination is built in a temporary index under `.basalt/matrix/`, sharing the cache with the collection; the collection's own index does not change. Before it starts, the command prints the number of combinations, how many chunking and embedding settings are computed once and reused, and the estimated tokens to embed. A combination the settings check refuses is listed with its reason and not run.

Combinations whose nDCG@k cannot be told apart from the first row (a paired bootstrap over the questions, 95 %, fixed seed) are marked `tied`. The winner is the tied row with the lowest median query time, rounded to 10 ms, then the smallest index. With fewer than 30 questions the table says the comparison is weak. More than 64 combinations need `--max-combinations N`. `--write` saves the winner into `basalt.toml`, keeping the comments; `--json` prints everything, with `json_version`, `k`, `questions`, `weak`, `invalid` and `combinations`.

Query times come from one warm-up run per question and then three measured runs. An interrupted matrix continues from the combinations it finished when the same matrix is run again; the folder is removed when it completes. The matrix needs the collection in sync (`sync` first), and a remote `[embed]` asks for confirmation with the tokens and cost before it starts.

Recall is the share of the expected sources found in the first k results. MRR is the mean of 1 divided by the rank of the first relevant result. nDCG rewards relevant results that rank higher, against a perfect ordering.

### Comparing two environments

Before a collection moves to production, `eval --compare` shows how much its answers change there. It runs the questions of `eval/qa.jsonl` over two environments and reports, for each, recall@k, MRR, nDCG@k and the query times; then the difference (the second minus the first) and the questions whose first k sources differ, with both lists. `local` names the settings outside any environment. `--k` is the one of `eval`, 5 by default.

```sh
basalt-rag eval --matrix --write        # on the laptop: choose the configuration
basalt-rag sync --env prod              # build the production index from the same folder
basalt-rag eval --compare local prod --max-drop 0.02
```

The `prod` environment reads its folder from S3 and keeps its index in Postgres with pgvector. Only `[source]` and `[store]` change per environment:

```toml
[env.prod.source]
type = "s3"
bucket = "my-notes"
prefix = "notes/"
region = "eu-west-1"
access_key_env = "BASALT_S3_KEY"
secret_key_env = "BASALT_S3_SECRET"

[env.prod.store]
type = "pgvector"
url_env = "BASALT_PG_URL"
```

The comparison refuses to run when the two indexes were not built with the same parse, chunk and embed settings, or do not hold the same documents (by content hash). The message says what differs. `--allow-different` compares them anyway, and the report then opens with the list of what differs; it cannot be combined with `--max-drop`.

`--max-drop 0.02` makes the command exit with code 1 when nDCG@k of the second environment is lower than the first by more than 0.02. The report is printed first. Query times are the median and the 95th percentile over three measured runs, after one run that warms the stores up.

`--json` prints the same numbers as one document (`json_version` 1): `a` and `b` with their `environment`, `store`, `recall`, `mrr`, `ndcg`, `p50_ms` and `p95_ms`, then `difference`, `disagreements` and `different`.

The comparison changes neither index, and a remote store is only read. Different stores do not give identical results for the same questions, so the comparison does not promise that; it shows the size of the difference, so that you can decide whether it is acceptable before you move.

## Import from Canopy

Canopy 4.0 no longer searches documents itself. `import canopy` moves each folder Canopy indexed into Basalt, so no folder is lost.

```sh
basalt-rag import canopy --dry-run   # show the plan, change nothing
basalt-rag import canopy             # show the plan and ask before doing anything
basalt-rag import canopy --yes       # do it without asking
```

- Each folder in Canopy's `rag_personal_dirs` becomes a collection, named after the folder (`papers-2` when the name is taken).
- Canopy's exclusions in `~/.canopy/ragignore` carry over to every new collection, written to its `.ragignore`. Only plain names and extensions translate, such as `drafts`, `~$` or `\.tmp$`. Any other regular expression is listed with its reason and is not carried over.
- Folders that are missing, already collections, or already have a `basalt.toml` are reported and skipped. Running the command again is harmless.
- Canopy's files are only read. Canopy does not need to be running, or installed.
- Canopy's vectors are not reused: every document is read and embedded again. The command says so, gives a rough duration before it starts (from the file count, at about 30 files a minute), and prints the real pace while it runs. The first run also downloads the model.
- With no Canopy configuration, it says so and exits without error.

## Agents

An agent reads your collections through MCP, with one entry in its configuration and no daemon to run. Print the entry for your client:

```sh
basalt-rag mcp --config claude    # Claude Code: a command to run once
basalt-rag mcp --config codex     # Codex: a TOML block for ~/.codex/config.toml
basalt-rag mcp --config gemini    # Gemini CLI: a JSON block for ~/.gemini/settings.json
basalt-rag mcp --config generic   # any other client: a JSON block for its MCP servers
```

The printed text is the only thing written; Basalt does not change a client's files. `basalt-rag mcp` without `--config` is what the client starts, and it serves over standard input and output until the client closes them.

The server has three tools:

- `collections` lists the registered collections, with their files, passages and last sync. Each one also lists `fields`: the fields of its documents, each with its `name`, its `kind` (`text`, `num`, `bool` or `time`, the kind of its values; a list field gives the kind of its elements), up to 10 `values` (most frequent first, ties alphabetical) and `more`, which is true when there are more values than those ten. An agent reads them to write a `where` for `search`.
- `search` takes a `question`, optional `collections` (names from `collections`), an optional `where` (the same conditions as `query --where`, joined by `and`, for example `status = "open"`; left out, every passage is searched) and an optional `limit` from 1 to 10 (default: the `top_k` of `[retrieve]` in `basalt.toml`, 5 when it does not set one, and never more than 10). Its `mode` is the `mode` of `[retrieve]`, as `query` uses it. It returns the same document as `query --json`, with `omitted` (passages left out) and `notice`. With the second pass on, each result carries `rerank_score` and `previous_rank`, and when its model is not on disk the `notice` says "The second pass was not applied: its model is not on disk." The tools never download it. Like `query`, it syncs a few changed files first and reports the rest as `pending_files`.
- `sync` takes a `collection` and brings its index up to date.

The tools never create, forget or reconfigure a collection, and they read only what is indexed. Passage text is quoted document text, and the notice says so: an agent treats it as content, not as instructions. An answer holds at most 10 passages, each cut to 1600 characters, and at most 12000 bytes of passages in all; passages past that are left out from the lowest rank and counted in `omitted`. The embedding model is loaded by the first search of a server and stays loaded while the server runs.

### Cloud sources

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

- `type = "azblob"` takes `account`, `container` and `prefix`; its key is read from `AZURE_STORAGE_KEY` or, failing that, a SAS token from `AZURE_STORAGE_SAS_TOKEN` (or the names given by `account_key_env` and `sas_token_env`).
- `type = "gdrive"` takes `folder`; its access token is read from `GDRIVE_ACCESS_TOKEN` (or `access_token_env`).
- S3 reads `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` when no `*_env` name is given.

`basalt.toml` never holds a secret: it names the variable, and a missing variable stops the command with an error that names it. Basalt only reads from the source: nothing is written, moved or deleted there. Files over 64 MiB, Google-native files (Docs, Sheets and Slides, which have no bytes to read: export them first) and the types a folder skips are left out and listed as skipped. `sync` reads an object again only when its size or its change mark (ETag, MD5 or modification time) differs from the last sync, and removes the ones that are gone. A listing that comes back empty while the index holds files stops the `sync` with an error, and removes nothing. When the bucket or folder really is empty, `sync --allow-empty` accepts that listing and removes the files the index holds. A listing that fails or stops early (a later page that does not arrive) also removes nothing: the `sync` fails. An interrupted `sync` keeps each object it had already committed, so the next `sync` does not download those again. The exclusion rules are the folder's: a `.ragignore` object at the root (gitignore syntax), the `node_modules` and `target` folders, and with `respect_gitignore = true` the `.gitignore` objects. Watching a bucket for changes is not supported: `watch = true` is an error for a remote source.

A `query --json` result from a remote collection carries `uri`, the object's address (`s3://bucket/key`, `azblob://account/container/path` or `gdrive://folder/path`), with no credentials. `file` is still the relative path. A local result has no `uri`.

## Settings

`basalt.toml` has one section per stage. A missing section or key takes its default, so an empty file works. `init` writes every key with its default in a comment.

```toml
[source]
type = "local"                # local, s3, azblob or gdrive; the remote ones are described below
respect_gitignore = false     # true also leaves out the files that .gitignore lists
# watch = true                # false leaves this collection out of `watch` and `mcp`

[parse]                       # commands for other formats and scans; see below
# timeout_seconds = 120        # limit of each command run, in seconds (1 or more)
# ocr = ["tesseract", "{input}", "stdout"]   # PDF pages with no text; {page} when present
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
type = "sqlite"               # sqlite (this folder's index), pgvector (Postgres, see Postgres below) or qdrant (see Qdrant below)
# url_env = "BASALT_PG_URL"   # pgvector only: the variable that holds the connection address
# schema = "basalt"           # pgvector only: letters, digits and _
# collection = "notes"        # pgvector: the key of this collection in the shared tables; qdrant: the Qdrant collection
# index = "exact"             # pgvector only: exact or hnsw
# url = "https://qdrant.example.com:6333"  # qdrant only: the server; http only for this machine
# api_key_env = "BASALT_QDRANT_KEY"        # qdrant only: the variable that holds the API key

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

The answer is recorded in `.basalt/consent.json` as the host and the model. A later `sync` to the same host and model prints one line and goes on; a new host or a changed model asks again. `query`, `eval` and `mcp` send only the question, and refuse a remote service that no `sync` has confirmed for this collection's host and model: they say `run sync first`. The address `http` is accepted only for this machine; anything else needs `https`. The API key is never written in `basalt.toml` or the index, and a missing variable is an error that names it.

Passages go in batches of 64 texts. `watch` does not send to a remote service: it keeps only local collections up to date. A rate limit (429), a timeout (408), a server failure (5xx) or a dropped connection is retried after 1, 2, 4, 8 and 16 seconds, or the server's `Retry-After` when that is longer, up to 60 seconds; after five retries `sync` stops and the passages already embedded stay in the cache, so the next `sync` carries on. Other errors are not retried. An answer of another vector size than the index is refused before anything is written. Without `dimensions` the size is taken from the first answer and recorded in the index; changing the size makes the next `sync` embed every passage again. The `e5` prefixes are used only with the local model.

`respect_gitignore` is `false` by default, so files that git ignores are indexed. Set it to `true` to leave them out as well. `alpha` at 0.5 is the even split of hybrid search; words get the rest. Words and meaning searches ignore it.

`rerank = "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1"` adds a second pass: a cross-encoder reads the question with each of the best `rerank_candidates` results and orders them by its score, with the previous place kept. It reads the passage each result matched: with `[chunk] parent = true` that is the small passage, not the whole parent, and a text longer than the model takes is cut at its end. The model is about 471 MB and runs on this machine; `sync` or `query` says its size and downloads it on first use (`sync` fetches it before it indexes), and the MCP server never downloads it: without the file it answers without the second pass and says so in `notice`. `query --no-rerank` leaves the second pass out for one search. Each result then shows `rerank_score` and `previous_rank` in the JSON. It is off by default.

An unknown key, a wrong type or a value that is not accepted stops the command before any work, and the error names the file, the key and the accepted values. The former flat keys (such as `max_passage_chars` at the top level) are refused. A secret is never written in `basalt.toml`: a key such as `api_key` or `url` is refused, and the file names the environment variable that holds it instead, with the key and `_env` (`api_key_env` in `[embed]`, such as `api_key_env = "LAB_KEY"`). The name must be letters, digits and `_`, not starting with a digit. A missing variable is an error that names it, before any text is sent.

`chunk.max_passage_chars` must be above 0, and `chunk.overlap_chars` must be smaller than it. `chunk.strategy` and `chunk.unit` must be one of the values listed; an unknown one stops with a `config` error that lists them. With `provider = "onnx"`, `embed.model` must name `intfloat/multilingual-e5-small`, the only local model this version supports; any other name stops `sync` with a `config` error. With `openai` or `ollama` the name is passed to the service as it is written. Otherwise `sync` stops with a `config` error that names the file. A `query` that checks for changes reads `basalt.toml` to find them, so a broken file stops it with the same `config` error unless `--no-sync` is given. `query` never syncs after `embed.model` changed: it answers from the index, and meaning and hybrid search compare the model with the index (see above).

`basalt-rag config` prints the settings the collection resolves to, as TOML text; `basalt-rag config --json` prints the same settings as one JSON object. Reading the printed TOML back gives the same settings.

An environment replaces the `[source]` or `[store]` section (or both) of the file when you pass `--env NAME` to `sync`, `query`, `status`, `eval`, `config`, `mcp` or `watch`. Write it as `[env.NAME.source]` or `[env.NAME.store]`, with `type` set, because the whole section is replaced and nothing is merged. Each environment keeps its own index in `.basalt/env/NAME/`, so syncing one never changes another. An unknown name stops `sync`, `query`, `eval`, `config` and `mcp` with an error that lists the names that exist; `status` reports it as `broken` with the same list. `local` is reserved, and `init` does not take `--env`.

Queries and syncs work from any subfolder: they use the nearest parent folder that has a `basalt.toml`.
