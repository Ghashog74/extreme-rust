//! Turns the raw PTY byte stream into the text a human would see: ANSI
//! escapes dropped, `\r\n` normalised, lone `\r` and backspaces applied (pagers
//! use them to erase their `--More--` prompt).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Esc {
    #[default]
    None,
    Start,
    Csi,
    Osc,
    OscTerm,
}

#[derive(Debug, Default)]
pub struct Screen {
    text: Vec<u8>,
    esc: Esc,
    pending_cr: bool,
}

impl Screen {
    pub fn feed(&mut self, data: &[u8]) {
        for &b in data {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.esc {
            Esc::Start => {
                self.esc = match b {
                    b'[' => Esc::Csi,
                    b']' => Esc::Osc,
                    _ => Esc::None,
                };
                return;
            }
            Esc::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.esc = Esc::None;
                }
                return;
            }
            Esc::Osc => {
                match b {
                    0x07 => self.esc = Esc::None,
                    0x1b => self.esc = Esc::OscTerm,
                    _ => {}
                }
                return;
            }
            Esc::OscTerm => {
                self.esc = if b == b'\\' { Esc::None } else { Esc::Osc };
                return;
            }
            Esc::None => {}
        }
        match b {
            0x1b => self.esc = Esc::Start,
            b'\r' => self.pending_cr = true,
            b'\n' => {
                self.pending_cr = false;
                self.text.push(b'\n');
            }
            0x08 => {
                self.apply_cr();
                if self.text.last().is_some_and(|&c| c != b'\n') {
                    self.text.pop();
                }
            }
            0x00 | 0x07 => {}
            _ => {
                self.apply_cr();
                self.text.push(b);
            }
        }
    }

    /// A carriage return not followed by a newline: the line is rewritten.
    fn apply_cr(&mut self) {
        if std::mem::take(&mut self.pending_cr) {
            let start = self.line_start();
            self.text.truncate(start);
        }
    }

    fn line_start(&self) -> usize {
        self.text.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.text).into_owned()
    }

    /// The current (possibly unterminated) last line.
    pub fn last_line(&self) -> String {
        String::from_utf8_lossy(&self.text[self.line_start()..]).into_owned()
    }

    /// Drop the current last line (used to remove a pager prompt).
    pub fn drop_last_line(&mut self) {
        let start = self.line_start();
        self.text.truncate(start);
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.pending_cr = false;
        self.esc = Esc::None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(chunks: &[&[u8]]) -> Screen {
        let mut s = Screen::default();
        for c in chunks {
            s.feed(c);
        }
        s
    }

    #[test]
    fn crlf_ansi_and_split_chunks() {
        let s = screen(&[b"line1\r", b"\nli\x1b[1", b";32mne2\x1b[0m\r\nAP-01#"]);
        assert_eq!(s.text(), "line1\nline2\nAP-01#");
        assert_eq!(s.last_line(), "AP-01#");
    }

    #[test]
    fn pager_erase_with_cr_and_backspaces() {
        let s = screen(&[b"a\r\n --More-- ", b"\r          \r", b"b\r\n"]);
        assert_eq!(s.text(), "a\nb\n");
        let s = screen(&[b"a\r\n--More--\x08\x08\x08\x08\x08\x08\x08\x08", b"b\r\n"]);
        assert_eq!(s.text(), "a\nb\n");
    }
}
