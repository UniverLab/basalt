# Basamento

![Basamento](https://raw.githubusercontent.com/UniverLab/.github/main/assets/banner-basamento.svg)

Basamento is a declarative RAG engine: it turns folders of your own notes, papers and documents into collections you can search by words and by meaning, from the terminal or from an AI agent, for people who want those answers without sending their files to a service.

I call it Basamento, the Spanish word for the basement rock that lies under all the others: the base of everything.

**In development.** Version 0.1 is not released and nothing is published yet, so none of the commands below works from a package today. They describe what 0.1 does.

## Why I am building it

Canopy already had its own RAG (retrieval-augmented generation: a search that finds the passages a question needs and gives them to a model). It was simple, and it met its goal: the screening for astro-denoise. I then saw the same kind of search in business applications, document management and customer support, each built with the tools of its moment. Changing one of them is expensive, because everything has to be indexed again, and comparing two architectures is almost impossible, because each was made for one case.

Basamento is my attempt at a tool that is not tied to one case: a way to change a RAG architecture, measure it and iterate with better information. Its per-stage cache avoids repeating the work that did not change, but a new embedding model computes everything again. When it is ready, it will replace the RAG in Canopy.

## Use it in five steps

1. **Install.** Not available yet: the install instructions come with the 0.1 release.

2. **Start a collection.** Go to a folder of your files and run:

   ```sh
   cd my-notes
   basamento init
   ```

   You should see the name of the collection (the folder's name, unless you pass `--name`) and the next step, `basamento sync`. Two things are written: `basamento.toml`, the settings with their defaults, and a `.basamento/` folder for the index.

3. **Index the files.** Run:

   ```sh
   basamento sync
   ```

   The first sync downloads the embedding model (about 470 MB), the program that turns each passage of text into a vector so that passages with similar meaning can be found, before any file is read. It prints what it fetches, from where and how big it is, then shows progress on stderr while it reads the Markdown (plain text with simple markup such as headings), text and PDF files. It ends with one line: how many files changed, how many passages were embedded, the size of the index and which files were skipped, and why. Later syncs read only what changed.

4. **Ask a question.** Run:

   ```sh
   basamento query "how often to check the scale"
   ```

   You should see the passages that answer it, most relevant first. Each shows its file, its lines (or its pages, for a PDF) and its text, for example `notes/scale.md, lines 5-7`. Search by words and by meaning are combined by default; `--mode words` or `--mode meaning` uses one of them.

5. **Connect an agent.** An agent reads your collections through MCP (Model Context Protocol, the standard way for an agent to call tools). Print the entry for your client and paste it into the client's settings:

   ```sh
   basamento mcp --config claude
   ```

   You should see one line saying where the entry goes (`Claude Code: run this once, in any folder.`), then the command to run: `claude mcp add basamento -- basamento mcp`. The command writes nothing itself; you run it once.

   The agent then has three tools: `collections` lists your collections, `search` answers a question from them with the passages and where they come from, and `sync` brings a collection up to date. To teach the agent when to search and how to cite, print the skill with `basamento skill`.

The full reference is in [docs/reference](docs/reference): [commands](docs/reference/commands.md), [configuration](docs/reference/config.md), [JSON output](docs/reference/json.md) and [errors](docs/reference/errors.md).

## What leaves the machine

By default, nothing leaves your machine except the downloads Basamento makes:

- the embedding model, about 470 MB, and its tokenizer (the file that splits text into the pieces the model reads), about 17 MB, from Hugging Face, on the first `sync`;
- on Linux, the ONNX Runtime library (the engine that runs the model on your processor), about 8 MB, which the same first `sync` fetches;
- the second-pass model for `rerank` (an optional step that reads the best results again to reorder them), about 471 MB, only if you turn `rerank` on.

Each download is checked against a pinned SHA-256 value (a fingerprint of the exact file, fixed in advance), and a file that fails the check is deleted. After that, no network is needed.

A remote embedding service (OpenAI or Ollama on another machine) and the cloud sources (S3, R2, Azure Blob, Google Drive) send your text, or read your files, only when you configure them. `sync` asks before it sends text to a new host.

## Systems

Linux on x86_64 is the system the local model's runtime is downloaded for. The service and the other platform code exist for macOS and Windows, but they are not tested in this version.

## Limits

- Version 0.1 is not released.
- A local folder is tested. Google Drive, S3, R2 and Azure Blob are experimental and not yet tested against a real account: they ran only against imitations or in memory.
- Two other places can keep the index: pgvector (a Postgres extension that stores and searches vectors, run on a Postgres database server) and Qdrant (a server that stores and searches vectors). Both were run against real local servers (Postgres 17 and Qdrant 1.12.4). They were not run against a managed cloud service.
- Basamento reads Markdown, text and PDF. Other formats and scanned PDFs need a command you choose (for example Tesseract, Docling or RapidOCR). Those commands are examples, and I have not tested them.
- In two-column PDFs the lines of the two columns can be mixed in one passage.
- Basamento does not search source code.

## Project

Basamento has two crates: `basamento-core`, the library that holds all the behaviour, and `basamento`, the command line and the MCP server, which only parse arguments and print.

## Contributing

Every change is judged by `scripts/gates.sh` (lints, coverage, proofs, architecture, guards). See [contributing/gates.md](contributing/gates.md) for what each check protects and how to run it alone.

## License

[Apache-2.0](LICENSE).
