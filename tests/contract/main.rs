//! Contract suites: one generic suite per trait in the pipeline. Each implementation runs the
//! same suite, in temporary folders, so a replacement is checked against the same assertions.
#[cfg(test)]
mod chunker;
#[cfg(test)]
mod embedder;
#[cfg(test)]
mod parser;
#[cfg(test)]
mod retriever;
#[cfg(test)]
mod source;
#[cfg(test)]
mod store;
