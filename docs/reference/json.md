# JSON output

The commands that take `--json` print one document. Each document carries a `version` (or `json_version`) that says which shape it has. The fields described here are the ones to rely on in a script.

## Search results

With `--json`, the output is one document:

```json
{"version": 4, "query": "calibracion", "mode": "hybrid", "pending_files": 0, "results": [{"collection": "notes", "file": "notes/a.md", "heading_path": "Lab > Setup", "start_line": 5, "end_line": 5, "page_start": null, "page_end": null, "text": "...", "found_by": "hybrid", "ranks": {"words": 1, "meaning": 3}, "score": 0.0325}], "problems": []}
```

`collection` names the collection a result comes from. `problems` lists each collection that could not answer, with `collection`, `code` and `message`; it is empty when all of them answered.

For a PDF passage, `start_line` and `end_line` are `null` and `page_start` and `page_end` give the first and last page; for Markdown and text they are `null`.

`pending_files` is the number of changed files that are still not in the index: zero after a sync, and zero with `--no-sync`, which does not check. When it is above zero, the results come from the index as it is.

`found_by` says which search ranked the passage: `words`, `meaning`, or `hybrid` when both did. `ranks` gives its 1-based place in each search, or `null` when that search did not find it. `score` is the fused score; higher is better.

## Status

`--json` prints the same content as one document, with `"version": 1`: `verdict` (`ready`, `out_of_date` or `broken`), `files`, `passages`, `pending`, `model` (`name` and `downloaded`), `index_bytes`, `models_bytes`, `last_sync` (seconds since 1970, or `null`), `skipped`, `empty_files` and `unreadable` (the number of files whose YAML block could not be read), and `problems`, each with its `verdict`, `message` and `fix`.

## Eval

- `--json` prints the same numbers as one document (`json_version` 1), with the failures always included.

## Eval comparison

`--json` prints the same numbers as one document (`json_version` 1): `a` and `b` with their `environment`, `store`, `recall`, `mrr`, `ndcg`, `p50_ms` and `p95_ms`, then `difference`, `disagreements` and `different`.

## Sync dry run (`sync --dry-run --json`)

One document, printed instead of the text. Nothing is written and no model is called.

- `dry_run`: always `true`.
- `files`: `reused` (files that keep their passages and vectors) and `new` (files that would be read, split and embedded).
- `passages`: `reused` (distinct passage texts whose vector is already in the index or the cache) and `new` (distinct passage texts that would be embedded). A text that occurs several times is counted once.
- `tokens_to_embed`: `count` (the tokens to embed, or `null` when the tokenizer is not on disk yet), `exact` (true when the tokenizer counted them), `chars` (the characters to embed when the tokens are unknown, otherwise `null`).
- `tokens`: the number of tokens to embed. When the count is unknown it is estimated as the characters divided by four.
- `tokens_estimated`: true when the count is not exact: a remote embedding service, or a count that is still unknown.
- `cost_usd`: the estimated cost in US dollars, or `null` when `price_per_million_tokens` is not set.

## Settings (`config --json`)

One object with one key per section of `basamento.toml`: `source`, `parse`, `chunk`, `embed`, `store`, `retrieve` and `eval`. Each holds the resolved settings with every default filled in, so reading it back gives the same settings. The names inside a section are the keys of [Configuration](config.md), with two differences: `source.type` is written as `type`, and `source.watch` is left out when it is true. `source.remote` appears only for a remote source. `parse.commands` and `parse.ocr` are left out when they are not set. `parse.pdf` is always written, with the PDF reader in use (`pdf-extract` when the file leaves it out); `parse.readers` is left out when it is empty.
