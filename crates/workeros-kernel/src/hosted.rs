//! Programs started by the host application: how an SDK runs commands.
//!
//! Each gets pipes or a terminal, and the host holds the other ends. They are the
//! same objects programs use among themselves, so waiting and backpressure work
//! the same way.

use crate::elf::LoadError;
use crate::errno::{Errno, SysResult};
use crate::file::{Chan, Files, Kind, OpenFile, Pipe, Terminal, O_NONBLOCK, O_RDWR, O_WRONLY, PIPE_CAPACITY};
use crate::host::Host;
use crate::signal::Info;
use crate::system::System;
use crate::tty::Winsize;
use crate::vfs::{path, FileType, Vfs};
use std::rc::Rc;

#[derive(Debug, Clone, Default)]
pub struct Command {
    /// The program and its arguments. A name without `/` is looked up in `PATH`.
    pub argv: Vec<String>,
    /// `NAME=value`
    pub env: Vec<String>,
    pub cwd: String,
    /// Run in a new terminal of this size instead of with pipes.
    pub terminal: Option<Winsize>,
}

/// The host's ends of a program's streams.
#[derive(Debug, Default)]
pub struct Hosted {
    input: Option<Rc<OpenFile>>,
    output: Option<Rc<OpenFile>>,
    errors: Option<Rc<OpenFile>>,
}

/// A program started by the host has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub pid: u32,
    /// In the form `wait4` reports.
    pub status: u32,
    /// What happened, if it did not simply exit.
    pub why: String,
}

/// What reading a program's output gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Data(Vec<u8>),
    /// Nothing at the moment.
    Pending,
    End,
}

impl System {
    fn find_program(&self, c: &Command) -> SysResult<String> {
        let name = c.argv.first().filter(|n| !n.is_empty()).ok_or(Errno::Inval)?;
        if name.contains('/') {
            return Ok(name.clone());
        }
        let paths = c.env.iter().find_map(|e| e.strip_prefix("PATH=")).unwrap_or("/bin");
        let runs = |p: &String| self.vfs.stat(p).is_ok_and(|m| m.file_type == FileType::File && m.mode & 0o111 != 0);
        paths.split(':').map(|d| format!("{}/{name}", path::normalize(&c.cwd, d))).find(runs).ok_or(Errno::Noent)
    }

    /// Start a program. [`LoadError::NotLoaded`] means: load the wanted contents,
    /// then try again.
    pub fn spawn(&mut self, c: &Command, host: &mut dyn Host) -> Result<u32, LoadError> {
        let bad = LoadError::Memory;
        if self.vfs.stat(&c.cwd).map_err(bad)?.file_type != FileType::Dir {
            return Err(bad(Errno::Notdir));
        }
        if self.threads.len() >= self.config.max_threads {
            return Err(bad(Errno::Again));
        }
        let exe = self.find_program(c).map_err(bad)?;
        let bytes = |l: &[String]| l.iter().map(|s| s.as_bytes().to_vec()).collect::<Vec<_>>();
        let image = self.load_image(&c.cwd, &exe, bytes(&c.argv), &bytes(&c.env), host)?;

        let id = self.new_id();
        let mut files = Files::default();
        let mut terminal = None;
        let hosted = if let Some(size) = c.terminal {
            let t = self.new_terminal();
            t.tty.borrow_mut().winsize = size;
            t.session.set(id);
            t.foreground.set(id);
            let slave = OpenFile::new(Kind::Terminal(t.clone()), &format!("/dev/pts/{}", t.id), O_RDWR);
            (0..3).for_each(|fd| drop(files.put(fd, slave.clone(), false)));
            let master = OpenFile::new(Kind::Master(t.clone()), "/dev/ptmx", O_RDWR | O_NONBLOCK);
            terminal = Some(t);
            Hosted { input: Some(master.clone()), output: Some(master), errors: None }
        } else {
            let mut pair = || {
                let p = self.new_pipe();
                let r = OpenFile::new(Kind::PipeRead(p.clone()), "pipe:", 0);
                (r, OpenFile::new(Kind::PipeWrite(p), "pipe:", O_WRONLY))
            };
            let (input, output, errors) = (pair(), pair(), pair());
            files.put(0, input.0, false);
            files.put(1, output.1, false);
            files.put(2, errors.1, false);
            Hosted { input: Some(input.1), output: Some(output.0), errors: Some(errors.0) }
        };
        self.begin(id, &c.cwd, files, terminal, image);
        self.hosted.insert(id, hosted);
        Ok(id)
    }

    /// Take output of a program. `errors` selects standard error.
    pub fn read_output(&mut self, pid: u32, errors: bool, max: usize) -> Output {
        let Some(h) = self.hosted.get(&pid) else { return Output::End };
        let Some(f) = (if errors { &h.errors } else { &h.output }).clone() else { return Output::End };
        let (data, end, chan) = match &f.kind {
            Kind::PipeRead(p) => (take_pipe(p, max), p.writers.get() == 0, Chan::Pipe(p.id)),
            Kind::Master(t) => (take_terminal(t, max), t.used.get() && t.slaves.get() == 0, Chan::Tty(t.id)),
            _ => return Output::End,
        };
        if !data.is_empty() {
            self.wake(chan);
            Output::Data(data)
        } else if end {
            Output::End
        } else {
            Output::Pending
        }
    }

    /// Give input to a program. Returns how much was taken: less than everything
    /// when it does not read fast enough, and an error when it never will.
    pub fn write_input(&mut self, pid: u32, data: &[u8], host: &mut dyn Host) -> SysResult<usize> {
        let f = self.hosted.get(&pid).and_then(|h| h.input.clone()).ok_or(Errno::Pipe)?;
        match &f.kind {
            Kind::PipeWrite(p) => {
                if p.readers.get() == 0 {
                    return Err(Errno::Pipe);
                }
                let n = data.len().min(PIPE_CAPACITY - p.data.borrow().len());
                p.data.borrow_mut().extend(&data[..n]);
                p.changes.set(p.changes.get() + 1);
                self.wake(Chan::Pipe(p.id));
                Ok(n)
            }
            Kind::Master(t) => {
                self.type_into(t, data, host);
                Ok(data.len())
            }
            _ => Err(Errno::Badf),
        }
    }

    /// Stop taking output. Writing to a closed pipe gives the program `SIGPIPE`.
    pub fn close_output(&mut self, pid: u32, errors: bool) {
        let Some(h) = self.hosted.get_mut(&pid) else { return };
        let end = if errors { &mut h.errors } else { &mut h.output };
        if let Some(f) = end.take() {
            self.release_file(f);
        }
    }

    /// End a program's standard input. Does nothing for terminals.
    pub fn close_input(&mut self, pid: u32) {
        let Some(h) = self.hosted.get_mut(&pid) else { return };
        if let Some(f) = h.input.take_if(|f| matches!(f.kind, Kind::PipeWrite(_))) {
            self.release_file(f);
        }
    }

    pub fn resize_hosted(&mut self, pid: u32, size: Winsize) {
        let Some(f) = self.hosted.get(&pid).and_then(|h| h.input.clone()) else { return };
        if let Kind::Master(t) = &f.kind {
            self.resize_terminal(t, size);
        }
    }

    /// Send a signal to a program started by the host and to its process group.
    /// Returns false if it already ended.
    pub fn signal_hosted(&mut self, pid: u32, n: u8) -> bool {
        let there = self.hosted.contains_key(&pid) && self.procs.contains_key(&pid);
        if there && (1..=64).contains(&n) {
            self.signal_group(pid, n, Info::default());
        }
        there
    }

    /// Let go of a program's streams. What still writes to them gets `SIGPIPE`,
    /// and a terminal hangs up.
    pub fn release_hosted(&mut self, pid: u32) {
        let Some(h) = self.hosted.remove(&pid) else { return };
        [h.input, h.output, h.errors].into_iter().flatten().for_each(|f| self.release_file(f));
    }

    /// The next program that ended.
    pub fn take_ended(&mut self) -> Option<Ended> {
        self.ended.pop_front()
    }

    /// Programs started by the host whose streams it still holds.
    pub fn hosted_ids(&self) -> Vec<u32> {
        self.hosted.keys().copied().collect()
    }
}

fn take_pipe(p: &Pipe, max: usize) -> Vec<u8> {
    let mut d = p.data.borrow_mut();
    let n = max.min(d.len());
    p.changes.set(p.changes.get() + 1);
    d.drain(..n).collect()
}

fn take_terminal(t: &Terminal, max: usize) -> Vec<u8> {
    let Some(m) = &t.master else { return Vec::new() };
    let mut d = m.borrow_mut();
    let n = max.min(d.len());
    d.drain(..n).collect()
}
