//! The `basalt-rag` command's library: the command line's MCP server, progress printer and
//! terminal prompt. The engine itself is `basalt_rag_core`.

pub mod mcp;
pub mod progress;
pub mod prompt;

use basalt_rag_core::pdf::child::{set_pdf_reader, PdfRunner, CHILD_COMMAND, PDF_TIMEOUT};

/// Makes this program the reader of PDFs: each PDF is read by a child process of this very
/// binary, in the hidden `internal-pdf-extract` command. Call it once, before any sync.
///
/// # Errors
/// Fails when the path of the running program is unknown.
pub fn install_pdf_reader() -> std::io::Result<()> {
    set_pdf_reader(PdfRunner {
        program: std::env::current_exe()?,
        args: vec![CHILD_COMMAND.to_owned()],
        timeout: PDF_TIMEOUT,
    });
    Ok(())
}
