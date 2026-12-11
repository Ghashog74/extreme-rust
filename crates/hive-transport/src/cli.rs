//! Compiled [`CliProfile`]: what the last line on screen means, and how to
//! turn a screen into a command's output.

use hive_core::{CliProfile, SessionError};
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tail {
    Prompt,
    Pager,
    Confirm(String),
    Nothing,
}

#[derive(Debug, Clone)]
pub struct Cli {
    pub profile: CliProfile,
    prompt: Regex,
    errors: Vec<Regex>,
    pager: Vec<Regex>,
    confirmations: Vec<(Regex, String)>,
}

impl Cli {
    pub fn compile(profile: &CliProfile) -> Result<Self, SessionError> {
        let re = |p: &str| Regex::new(p).map_err(|e| SessionError::Transport(format!("bad CLI regex `{p}`: {e}")));
        Ok(Cli {
            profile: profile.clone(),
            prompt: re(&profile.prompt)?,
            errors: profile.error_patterns.iter().map(|p| re(&format!("(?m){p}"))).collect::<Result<_, _>>()?,
            pager: profile.pager_patterns.iter().map(|p| re(p)).collect::<Result<_, _>>()?,
            confirmations: profile
                .confirmations
                .iter()
                .map(|(p, r)| Ok((re(p)?, r.clone())))
                .collect::<Result<_, SessionError>>()?,
        })
    }

    /// Classify the last (unterminated) line on screen.
    pub fn tail(&self, last_line: &str) -> Tail {
        if self.prompt.is_match(last_line) {
            Tail::Prompt
        } else if self.pager.iter().any(|r| r.is_match(last_line)) {
            Tail::Pager
        } else if let Some((_, reply)) = self.confirmations.iter().find(|(r, _)| r.is_match(last_line)) {
            Tail::Confirm(reply.clone())
        } else {
            Tail::Nothing
        }
    }

    /// Strip the command echo (first line) and the prompt (last line).
    pub fn clean(&self, command: &str, screen: &str) -> String {
        let mut lines: Vec<&str> = screen.split('\n').collect();
        if lines.last().is_some_and(|l| self.prompt.is_match(l)) {
            lines.pop();
        }
        if lines.first().is_some_and(|l| l.trim_end().ends_with(command.trim())) {
            lines.remove(0);
        }
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        lines.iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n")
    }

    /// First output line matching an error pattern.
    pub fn error_in(&self, output: &str) -> Option<String> {
        output.lines().find(|l| self.errors.iter().any(|r| r.is_match(l))).map(|l| l.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iq() -> Cli {
        Cli::compile(&CliProfile {
            prompt: r"^[A-Za-z0-9_-]+#\s*$".into(),
            error_patterns: vec![r"^ERROR:".into(), r"^-- unknown keyword or invalid input".into()],
            ..CliProfile::default()
        })
        .unwrap()
    }

    #[test]
    fn tail_classification() {
        let c = iq();
        assert_eq!(c.tail("AP305C-01#"), Tail::Prompt);
        assert_eq!(c.tail("AP305C-01# "), Tail::Prompt);
        assert_eq!(c.tail(" --More-- "), Tail::Pager);
        assert_eq!(c.tail("Version: 10.8r7"), Tail::Nothing);
    }

    #[test]
    fn reboot_confirmation() {
        let c = Cli::compile(&CliProfile {
            confirmations: vec![(r"^Do you really want to reboot\? \(Y/N\)\s*$".into(), "Y".into())],
            ..CliProfile::default()
        })
        .unwrap();
        // Exact line captured on AP305C / IQ Engine 10.8r7.
        assert_eq!(c.tail("Do you really want to reboot? (Y/N)"), Tail::Confirm("Y".into()));
    }

    #[test]
    fn clean_and_errors() {
        let c = iq();
        let out = c.clean("show foo", "show foo\n-- unknown keyword or invalid input\n\nAP305C-01#");
        assert_eq!(out, "-- unknown keyword or invalid input");
        assert!(c.error_in(&out).is_some());
        assert_eq!(c.error_in("all good\nno ERROR: here"), None);
    }
}
