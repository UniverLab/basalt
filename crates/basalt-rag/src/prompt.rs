//! Asks the person on the terminal. The engine never shows a question: the binary passes
//! [`ask`] to it wherever a confirmation is needed.

use std::io::{self, BufRead, IsTerminal, Write};

use basalt_rag_core::prompt::{Answer, Prompt};

/// Shows `prompt` on the terminal and reads the answer. Without a terminal nothing is shown
/// and the answer is [`Answer::NoTerminal`]; a yes is `y` or `yes` in any case.
pub fn ask(prompt: &Prompt) -> Answer {
    if !io::stdin().is_terminal() {
        return Answer::NoTerminal;
    }
    print!("{}", prompt.text);
    if io::stdout().flush().is_err() {
        return Answer::No;
    }
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer).is_err() {
        return Answer::No;
    }
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Answer::Yes,
        _ => Answer::No,
    }
}
