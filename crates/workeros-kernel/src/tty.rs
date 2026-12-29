//! Terminals: the line discipline between a display and the programs reading it.
//!
//! In canonical mode the kernel collects a line, handles the editing keys and
//! echoes what is typed; otherwise each byte is available at once. Control keys
//! raise signals. Settings use the Linux arm64 `termios` layout.

use std::collections::VecDeque;

// c_iflag
const ICRNL: u32 = 0x100;
const INLCR: u32 = 0x40;
const IGNCR: u32 = 0x80;
const IUTF8: u32 = 0x4000;
// c_oflag
const OPOST: u32 = 1;
const ONLCR: u32 = 4;
// c_lflag
const ISIG: u32 = 1;
const ICANON: u32 = 2;
const ECHO: u32 = 8;
const ECHOE: u32 = 0x10;
const ECHOK: u32 = 0x20;
const ECHONL: u32 = 0x40;
const NOFLSH: u32 = 0x80;
const TOSTOP: u32 = 0x100;
const ECHOCTL: u32 = 0x200;
const ECHOKE: u32 = 0x800;
const IEXTEN: u32 = 0x8000;
// c_cc
const VINTR: usize = 0;
const VQUIT: usize = 1;
const VERASE: usize = 2;
const VKILL: usize = 3;
const VEOF: usize = 4;
const VTIME: usize = 5;
const VMIN: usize = 6;
const VSUSP: usize = 10;
const VEOL: usize = 11;
const VWERASE: usize = 14;

const SIGINT: u8 = 2;
const SIGQUIT: u8 = 3;
const SIGTSTP: u8 = 20;

/// Terminal settings, as in `struct termios`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Termios {
    pub iflag: u32,
    pub oflag: u32,
    pub cflag: u32,
    pub lflag: u32,
    pub line: u8,
    pub cc: [u8; 19],
}

impl Default for Termios {
    /// What a login shell expects: canonical, echoing, with signals.
    fn default() -> Self {
        let mut cc = [0; 19];
        for (i, v) in [
            (VINTR, 3),
            (VQUIT, 0x1c),
            (VERASE, 0x7f),
            (VKILL, 0x15),
            (VEOF, 4),
            (VMIN, 1),
            (VSUSP, 0x1a),
            (VWERASE, 0x17),
        ] {
            cc[i] = v;
        }
        Termios {
            iflag: ICRNL | IUTF8,
            oflag: OPOST | ONLCR,
            cflag: 0xbf, // 38400 baud, 8 bits, receiver on
            lflag: ISIG | ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | ECHOKE | IEXTEN,
            line: 0,
            cc,
        }
    }
}

impl Termios {
    pub const SIZE: usize = 36;

    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        for (i, v) in [self.iflag, self.oflag, self.cflag, self.lflag].into_iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[16] = self.line;
        b[17..].copy_from_slice(&self.cc);
        b
    }

    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        let word = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        Termios {
            iflag: word(0),
            oflag: word(1),
            cflag: word(2),
            lflag: word(3),
            line: b[16],
            cc: b[17..].try_into().unwrap(),
        }
    }

    fn has(&self, flag: u32) -> bool {
        self.lflag & flag != 0
    }
    /// Whether background programs are stopped when they write.
    pub fn stops_output(&self) -> bool {
        self.has(TOSTOP)
    }
    /// How long a read may wait without data: `None` for ever, else nanoseconds.
    pub fn read_timeout(&self) -> Option<u64> {
        if self.has(ICANON) || self.cc[VMIN] > 0 {
            None
        } else {
            Some(self.cc[VTIME] as u64 * 100_000_000)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Winsize {
    pub rows: u16,
    pub cols: u16,
}
impl Default for Winsize {
    fn default() -> Self {
        Winsize { rows: 24, cols: 80 }
    }
}

/// What typed bytes caused.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Typed {
    /// Bytes to show on the display.
    pub echo: Vec<u8>,
    /// Signals for the foreground process group.
    pub signals: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TtyRead {
    Data(Vec<u8>),
    Eof,
    WouldBlock,
}

#[derive(Debug, Default)]
pub struct Tty {
    /// Input ready to read. In canonical mode each entry is one line, and an
    /// empty entry is end of file.
    ready: VecDeque<Vec<u8>>,
    /// The line being edited.
    line: Vec<u8>,
    pub termios: Termios,
    pub winsize: Winsize,
}

impl Tty {
    /// Feed typed bytes through the line discipline.
    pub fn input(&mut self, bytes: &[u8]) -> Typed {
        let mut out = Typed::default();
        let t = self.termios;
        let key = |i: usize, b: u8| t.cc[i] != 0 && t.cc[i] == b;
        for &b in bytes {
            let b = match b {
                b'\r' if t.iflag & IGNCR != 0 => continue,
                b'\r' if t.iflag & ICRNL != 0 => b'\n',
                b'\n' if t.iflag & INLCR != 0 => b'\r',
                b => b,
            };
            if t.has(ISIG) {
                let signal = [(VINTR, SIGINT), (VQUIT, SIGQUIT), (VSUSP, SIGTSTP)].into_iter().find(|k| key(k.0, b));
                if let Some((_, signal)) = signal {
                    if !t.has(NOFLSH) {
                        self.flush();
                    }
                    self.echo(b, &mut out.echo);
                    out.signals.push(signal);
                    continue;
                }
            }
            if !t.has(ICANON) {
                self.echo(b, &mut out.echo);
                match self.ready.back_mut() {
                    Some(last) if !last.is_empty() => last.push(b),
                    _ => self.ready.push_back(vec![b]),
                }
            } else if key(VERASE, b) {
                self.erase(1, &mut out.echo);
            } else if key(VKILL, b) {
                self.erase(usize::MAX, &mut out.echo);
            } else if key(VWERASE, b) && t.has(IEXTEN) {
                let kept = self.line.trim_ascii_end();
                let start = kept.iter().rposition(|c| *c == b' ').map_or(0, |i| i + 1);
                self.erase(self.line[start..].iter().filter(|c| **c & 0xc0 != 0x80).count(), &mut out.echo);
            } else if key(VEOF, b) {
                let line = std::mem::take(&mut self.line);
                self.ready.push_back(line);
            } else {
                self.line.push(b);
                if b == b'\n' && t.lflag & (ECHO | ECHONL) != 0 {
                    out.echo.push(b);
                } else {
                    self.echo(b, &mut out.echo);
                }
                if b == b'\n' || key(VEOL, b) {
                    let line = std::mem::take(&mut self.line);
                    self.ready.push_back(line);
                }
            }
        }
        out.echo = self.output(&out.echo);
        out
    }

    fn echo(&self, b: u8, out: &mut Vec<u8>) {
        if !self.termios.has(ECHO) {
            return;
        }
        if self.termios.has(ECHOCTL) && (b < 0x20 || b == 0x7f) && b != b'\n' && b != b'\t' {
            out.extend([b'^', b ^ 0x40]);
        } else {
            out.push(b);
        }
    }

    /// Remove up to `n` characters from the end of the line.
    fn erase(&mut self, n: usize, echo: &mut Vec<u8>) {
        for _ in 0..n {
            let Some(mut b) = self.line.pop() else { return };
            while self.termios.iflag & IUTF8 != 0 && b & 0xc0 == 0x80 {
                b = self.line.pop().unwrap_or(0);
            }
            if self.termios.has(ECHO) && self.termios.has(ECHOE) {
                let width = if b < 0x20 && self.termios.has(ECHOCTL) { 2 } else { 1 };
                for _ in 0..width {
                    echo.extend_from_slice(b"\x08 \x08");
                }
            }
        }
    }

    /// Translate program output for the display.
    pub fn output(&self, data: &[u8]) -> Vec<u8> {
        if self.termios.oflag & (OPOST | ONLCR) != OPOST | ONLCR {
            return data.to_vec();
        }
        let mut out = Vec::with_capacity(data.len() + 8);
        for &b in data {
            if b == b'\n' {
                out.push(b'\r');
            }
            out.push(b);
        }
        out
    }

    /// Read what has passed the line discipline: at most one line in canonical mode.
    pub fn read(&mut self, max: usize) -> TtyRead {
        let Some(first) = self.ready.front_mut() else {
            return TtyRead::WouldBlock;
        };
        if first.is_empty() {
            self.ready.pop_front();
            return TtyRead::Eof;
        }
        let n = max.min(first.len());
        let data = first.drain(..n).collect();
        if first.is_empty() {
            self.ready.pop_front();
        }
        TtyRead::Data(data)
    }

    /// Change the settings. When line editing is turned off, what was typed of the
    /// current line can be read at once, as on Linux.
    pub fn set_termios(&mut self, termios: Termios) {
        let line = std::mem::take(&mut self.line);
        if termios.has(ICANON) || line.is_empty() {
            self.line = line;
        } else {
            self.ready.push_back(line);
        }
        self.termios = termios;
    }

    pub fn readable(&self) -> bool {
        !self.ready.is_empty()
    }
    /// Bytes a read could return now.
    pub fn available(&self) -> usize {
        self.ready.front().map_or(0, Vec::len)
    }

    /// Drop all unread input.
    pub fn flush(&mut self) {
        self.ready.clear();
        self.line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(s: &str) -> TtyRead {
        TtyRead::Data(s.as_bytes().to_vec())
    }

    #[test]
    fn canonical_mode_delivers_one_line_at_a_time() {
        let mut t = Tty::default();
        assert_eq!(t.input(b"one").echo, b"one");
        assert_eq!(t.read(64), TtyRead::WouldBlock);
        assert_eq!(t.input(b"\rtwo\n").echo, b"\r\ntwo\r\n");
        assert_eq!(t.read(2), data("on"));
        assert_eq!(t.read(64), data("e\n"));
        assert_eq!(t.read(64), data("two\n"));
        assert_eq!(t.read(64), TtyRead::WouldBlock);
    }

    #[test]
    fn editing_keys() {
        let mut t = Tty::default();
        assert_eq!(t.input(b"ab\x7f").echo, b"ab\x08 \x08");
        t.input("é\x7f".as_bytes()); // one key press removes the whole character
        t.input(b" cd ef  \x17X\n");
        assert_eq!(t.read(64), data("a cd X\n"));
        t.input(b"junk\x15ok\n");
        assert_eq!(t.read(64), data("ok\n"));
    }

    #[test]
    fn end_of_file_and_signals() {
        let mut t = Tty::default();
        t.input(b"part\x04\x04");
        assert_eq!(t.read(64), data("part"));
        assert_eq!(t.read(64), TtyRead::Eof);
        t.input(b"typed");
        let typed = t.input(b"\x03");
        assert_eq!((typed.echo, typed.signals), (b"^C".to_vec(), vec![SIGINT]));
        t.input(b"\n");
        assert_eq!(t.read(64), data("\n"), "the interrupted line is gone");
        assert_eq!(t.input(b"\x1a").signals, [SIGTSTP]);
    }

    #[test]
    fn typing_before_raw_mode_is_kept() {
        let mut t = Tty::default();
        t.input(b"early");
        assert!(!t.readable());
        let mut raw = t.termios;
        raw.lflag &= !ICANON;
        t.set_termios(raw);
        assert_eq!(t.read(99), data("early"));
    }

    #[test]
    fn raw_mode_passes_bytes_through() {
        let mut t = Tty::default();
        t.termios.lflag = 0;
        t.termios.iflag = 0;
        t.termios.oflag = 0;
        assert_eq!(t.input(b"\x1b[A\x03\r"), Typed::default());
        assert_eq!(t.read(64), data("\x1b[A\x03\r"));
        assert_eq!(t.output(b"a\n"), b"a\n");
        assert_eq!(Termios::from_bytes(&t.termios.to_bytes()), t.termios);
    }
}
