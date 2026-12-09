//! The "only a human can seal" guard.
//!
//! This is a speed bump, not a security boundary: an agent with a shell can allocate a pty. The
//! real protection is a signing key that needs a person present (see `docs/trust.md`). The guard
//! stops the common accidents: an agent or a script running `writ seal` over pipes.

use crate::error::{Code, SealError};
use std::io::{self, BufRead, IsTerminal, Write};

/// Message shown when `writ seal` runs without a terminal.
pub const NO_TTY_MESSAGE: &str = "only a human can seal; ask them to run `writ seal`";

/// Pure form of the check: both stdin and stdout must be terminals.
pub fn check_tty(stdin_is_tty: bool, stdout_is_tty: bool) -> Result<(), SealError> {
    if stdin_is_tty && stdout_is_tty {
        Ok(())
    } else {
        Err(SealError::new(Code::NoTty, NO_TTY_MESSAGE))
    }
}

/// Fails with `E_SEAL_NO_TTY` unless stdin and stdout are both terminals.
pub fn require_human_terminal() -> Result<(), SealError> {
    check_tty(io::stdin().is_terminal(), io::stdout().is_terminal())
}

/// Proof that the terminal check passed. [`crate::seal`] takes one, so a caller cannot reach the
/// signing code without having made the check (or having written `unchecked` in plain sight).
#[derive(Debug)]
pub struct HumanApproval(());

impl HumanApproval {
    /// Check the terminal guard and return the token.
    pub fn from_terminal() -> Result<Self, SealError> {
        require_human_terminal()?;
        Ok(HumanApproval(()))
    }

    /// A token without the terminal check. For tests and fixture generation only; the `writ`
    /// binary must never expose it.
    pub fn unchecked() -> Self {
        HumanApproval(())
    }

    /// Ask a yes/no question on the terminal. Anything but `y` or `yes` is no.
    pub fn confirm(&self, question: &str) -> Result<bool, SealError> {
        self.confirm_from(question, &mut io::stdin().lock(), &mut io::stdout())
    }

    /// [`HumanApproval::confirm`] over explicit streams.
    pub fn confirm_from(
        &self,
        question: &str,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
    ) -> Result<bool, SealError> {
        write!(output, "{question} [y/N] ")
            .and_then(|()| output.flush())
            .map_err(|e| SealError::new(Code::Io, format!("cannot write to the terminal: {e}")))?;
        let mut line = String::new();
        input
            .read_line(&mut line)
            .map_err(|e| SealError::new(Code::Io, format!("cannot read from the terminal: {e}")))?;
        Ok(matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_accepts_only_yes() {
        let approval = HumanApproval::unchecked();
        for (answer, expected) in [
            ("y\n", true),
            ("YES\n", true),
            ("n\n", false),
            ("\n", false),
            ("sure\n", false),
        ] {
            let mut out = Vec::new();
            let got = approval
                .confirm_from("Seal?", &mut answer.as_bytes(), &mut out)
                .unwrap();
            assert_eq!(got, expected, "{answer:?}");
            assert_eq!(String::from_utf8(out).unwrap(), "Seal? [y/N] ");
        }
    }

    #[test]
    fn both_streams_must_be_terminals() {
        assert!(check_tty(true, true).is_ok());
        for (i, o) in [(false, true), (true, false), (false, false)] {
            let err = check_tty(i, o).unwrap_err();
            assert_eq!(err.code, Code::NoTty);
            assert_eq!(
                err.message,
                "only a human can seal; ask them to run `writ seal`"
            );
        }
    }
}
