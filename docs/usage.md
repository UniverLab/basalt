# Using basalt-rag

`basalt-rag` turns a folder of notes into a collection you can search by words.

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

Markdown is split by heading, then by paragraph. Code blocks and tables are not cut unless they alone are longer than `max_passage_chars`.

## Search by words

```sh
basalt-rag query "calibration balance"
basalt-rag query "calibracion" --limit 10
basalt-rag query "calibracion" --json
```

Every word must appear in the passage. Case and accents are ignored, so `calibracion` finds `calibración`. Each result shows its file (relative to the collection), its heading path, its lines and the text. `--limit N` sets how many passages are printed (default 5, at least 1).

With `--json`, the output is one document:

```json
{"version": 1, "query": "calibracion", "results": [{"file": "notes/a.md", "heading_path": "Lab > Setup", "start_line": 5, "end_line": 5, "text": "..."}]}
```

Errors under `--json` are printed the same way on stdout, with `"error": {"code": ..., "message": ...}`. Codes: `no_collection`, `empty_query`, `io`, `config`, `db`.

Exit codes: `0` success, `1` error, `2` wrong usage.

## Settings

```toml
max_passage_chars = 1600  # longest passage, in characters
overlap_chars = 200       # characters repeated at the start of the next passage
```

`max_passage_chars` must be above 0, and `overlap_chars` must be smaller than it. Otherwise `sync` stops with a `config` error that names the file. `query` reads the index only, so it does not check these settings.

Queries and syncs work from any subfolder: they use the nearest parent folder that has a `basalt.toml`.
