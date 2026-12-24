# Using basalt-rag

`basalt-rag` turns a folder of notes into a collection you can search by words and by meaning.

## Start a collection

```sh
cd my-notes
basalt-rag init
```

You can also give a folder: `basalt-rag init my-notes` (default: the current folder).

This writes `basalt.toml` (the settings, with their defaults) and a `.basalt/` folder for the index. `.basalt/` has its own ignore file, so git will not commit the index by accident. Running `init` in a folder that already has a `basalt.toml` changes nothing.

## Index the files

```sh
basalt-rag sync
```

The collection reads every `.md` and `.txt` file under its folder (dot-folders are skipped) and stores the passages in `.basalt/index.db`. It ends with one line: how many files were read, how many passages were stored, and which files were skipped and why.

`sync` also gives each passage a meaning vector, made by a model that runs on your own CPU. Nothing about your documents leaves the machine. The first `sync` downloads the model (`intfloat/multilingual-e5-small`, about 470 MB), and on Linux the ONNX Runtime library (about 8 MB). Before each download it prints what it fetches, from where and how big it is. Both are stored once per user in `~/.basalt`, shared by every collection, and checked against pinned SHA-256 values. A file that fails the check is deleted. Later syncs need no network. Every `sync` embeds all passages again. While they are embedded, `sync` prints progress to stderr: passages done, the total and the time left. If the model cannot be fetched, `sync` fails and names what it could not download; the previous index stays usable.

Markdown is split by heading, then by paragraph. Code blocks and tables are not cut unless they alone are longer than `max_passage_chars`.

## Search

```sh
basalt-rag query "calibration balance"
basalt-rag query "calibracion" --limit 10
basalt-rag query "how often to check the scale" --mode meaning
basalt-rag query "calibracion" --mode words --json
```

`--mode` chooses the search:

- `hybrid` (the default) combines the two searches below, so it finds both exact words and passages that mean the same thing, even in another language.
- `words` returns passages that contain every word. Case and accents are ignored, so `calibracion` finds `calibración`. It never loads the model, so it works offline without a download.
- `meaning` returns the passages closest in meaning to the query.

Each result shows its file (relative to the collection), its heading path, its lines and the text. `--limit N` sets how many passages are printed (default 5, at least 1).

Meaning and hybrid search need the model that `sync` used. If the model files are not in `~/.basalt` yet, they are fetched first, with the same messages as `sync`. If you change `model` in `basalt.toml`, they refuse and name `sync`; run `basalt-rag sync` to embed the passages again, or use `--mode words` in the meantime.

With `--json`, the output is one document:

```json
{"version": 2, "query": "calibracion", "mode": "hybrid", "results": [{"file": "notes/a.md", "heading_path": "Lab > Setup", "start_line": 5, "end_line": 5, "text": "...", "found_by": "hybrid", "ranks": {"words": 1, "meaning": 3}, "score": 0.0325}]}
```

`found_by` says which search ranked the passage: `words`, `meaning`, or `hybrid` when both did. `ranks` gives its 1-based place in each search, or `null` when that search did not find it. `score` is the fused score; higher is better.

Errors under `--json` are printed the same way on stdout, with `"error": {"code": ..., "message": ...}`. Codes: `no_collection`, `empty_query`, `io`, `config`, `db`, `model`, `model_mismatch`, `network`, `internal`. `internal` means a step that cannot fail for valid input did fail (a bug); it is reported with the message and the command.

Exit codes: `0` success, `1` error, `2` wrong usage.

## Settings

```toml
max_passage_chars = 1600  # longest passage, in characters
overlap_chars = 200       # characters repeated at the start of the next passage
model = "intfloat/multilingual-e5-small"  # the model that makes the meaning vectors
```

`max_passage_chars` must be above 0, and `overlap_chars` must be smaller than it. `model` must name `intfloat/multilingual-e5-small`, the only model this version supports; any other name stops `sync` with a `config` error. Otherwise `sync` stops with a `config` error that names the file. `query` reads the index only, so it does not check these settings, but meaning and hybrid search do compare `model` with the index (see above).

Queries and syncs work from any subfolder: they use the nearest parent folder that has a `basalt.toml`.
