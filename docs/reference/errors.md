# Errors and exit codes

Every error has a code. Under `--json` it is printed on stdout as `"error": {"code": ..., "message": ...}`; otherwise the message is printed on stderr. The message names the file, key, folder or command that is at fault, so start there.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Error. `status` exits with `1` only when the collection is `broken`; `eval --min-recall` and `eval --compare --max-drop` exit with `1` when their check fails |
| `2` | Wrong usage: an unknown option or a missing argument |

## Error codes

| Code | What it means | What to do |
|---|---|---|
| `no_collection` | The folder is not a collection, and the command did not name one with `--in` or `--all` | Run `basamento init` in the folder, or name a registered collection with `--in` or `--all`. `basamento collections` lists them |
| `unknown_collection` | A name given to `--in` is not registered | Use one of the names the message lists, or check the spelling with `basamento collections` |
| `name_taken` | Another folder already has the name | Choose another with `--name`, for example `papers-2`. Nothing was written in the folder |
| `bad_name` | The name is not 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit | Choose a name in that form |
| `registry` | The list of registered collections could not be read or written | Check the file the message names: `collections.toml` in `~/.basamento`, or in the folder that `BASAMENTO_HOME` names |
| `empty_query` | `query` was given no words | Give the words to look for |
| `bad_limit` | `--limit` or `--k` is not a whole number of 1 or more | Pass a whole number of 1 or more |
| `bad_filter` | A `--where` condition cannot be read | Follow the message, which gives the column and an example. The conditions are described in [Search](commands.md#search) |
| `io` | A file or folder could not be read or written | Check the path the message names and its permissions. Nothing outside the folder is changed |
| `config` | `basamento.toml` does not parse, or a key, value or type is not accepted | Fix the file, the key and the value the message names. `basamento config` prints the settings the collection resolves to, which helps to check a change |
| `db` | The index could not be read or written | Run `basamento status`, which names the problem and its fix. The index is rebuilt from the folder by `basamento sync` when it is out of date |
| `store` | The Postgres or Qdrant store failed: the address could not be read, the variable it names is not set, the server refused the connection, or a request failed. The message names the step | Check the variable the message names (for example `BASAMENTO_PG_URL` or `BASAMENTO_QDRANT_KEY`), the `[store]` settings in `basamento.toml`, and the server. `basamento status` checks the connection |
| `model` | The embedding model files could not be downloaded or checked | Check the network and run `basamento sync` again. A file that fails its SHA-256 check is deleted, so the next run downloads it again |
| `model_mismatch` | The index was made with another model than `embed.model` names | Run `basamento sync` to embed the passages again, or use `--mode words` until then |
| `network` | A remote embedding service or source could not be reached, or refused the request | Check the address and the variable that holds the key (the message names it). `sync` retries the embedding service on its own; run it again when the message says it gave up |
| `missing_folder` | One of the collections searched has a folder that no longer exists. The others still answered | Restore the folder, or remove the registration with `basamento collections forget NAME` |
| `busy` | Another `sync` of the collection is running, or the watcher is updating it | Wait for it to finish and run the command again. The message says when the watcher may be the one updating |
| `eval` | The questions file could not be used | Check the file named in the message against the format in [Eval](commands.md#eval) |
| `internal` | A step that cannot fail for valid input failed | This is a bug. Report it with the message and the command that printed it |
