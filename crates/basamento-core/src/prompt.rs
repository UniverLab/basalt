//! Questions the engine asks the person before it does something they must allow, such as
//! sending text to a remote host or running a command. The engine never shows a question
//! itself: the caller passes an `approve` callback that asks however it can (the binary asks
//! on the terminal) and answers with an [`Answer`].

/// The person's answer to a [`Prompt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The person said yes.
    Yes,
    /// The person said no, or the answer could not be read.
    No,
    /// There is no one to ask: the caller cannot show the question.
    NoTerminal,
}

/// A question to show the person. Its text ends with `[y/N] `.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The whole question, ready to show as it is.
    pub text: String,
}

impl Prompt {
    /// A yes-or-no question. The text gets the `[y/N] ` suffix.
    #[must_use]
    pub fn yes_or_no(question: &str) -> Self {
        Self {
            text: format!("{question} [y/N] "),
        }
    }
}
