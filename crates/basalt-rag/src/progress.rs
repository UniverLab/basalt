//! Progress of a long step, printed on standard error so that standard output stays clean.

use basalt_rag_core::Progress;

/// Prints progress to stderr: each download once, and embedding every 5 per cent.
#[derive(Default)]
pub struct ProgressPrinter {
    /// The last embedding step printed; public so the command line's tests can read it.
    pub last_step: Option<usize>,
}

impl ProgressPrinter {
    pub fn print(&mut self, event: &Progress) {
        match event {
            Progress::Download { name, url, bytes } => eprintln!(
                "Downloading {name} from {url} ({:.0} MB), once per user.",
                *bytes as f64 / 1e6
            ),
            Progress::Embed {
                done,
                total,
                eta_secs,
            } => {
                let step = done * 20 / (*total).max(1);
                if self.last_step == Some(step) && done != total {
                    return;
                }
                self.last_step = Some(step);
                let left = eta_secs.map_or(String::new(), |secs| format!(", about {secs} s left"));
                eprintln!("Embedded {done} of {total} passages{left}.");
            }
            Progress::Notice { text } => eprintln!("{text}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_and_embedding_progress_are_printed_without_panics() {
        let mut printer = ProgressPrinter::default();
        printer.print(&Progress::Download {
            name: "model.onnx",
            url: "https://example.invalid/model.onnx",
            bytes: 470_268_510,
        });
        printer.print(&Progress::Embed {
            done: 0,
            total: 0,
            eta_secs: None,
        });
        printer.print(&Progress::Embed {
            done: 1,
            total: 40,
            eta_secs: Some(12),
        });
        // Done 2 and 3 of 40 share the step 1 (of 20): only the first of them prints.
        printer.print(&Progress::Embed {
            done: 2,
            total: 40,
            eta_secs: Some(11),
        });
        printer.print(&Progress::Embed {
            done: 3,
            total: 40,
            eta_secs: Some(11),
        });
        printer.print(&Progress::Embed {
            done: 40,
            total: 40,
            eta_secs: None,
        });
        assert_eq!(printer.last_step, Some(20));
    }
}
