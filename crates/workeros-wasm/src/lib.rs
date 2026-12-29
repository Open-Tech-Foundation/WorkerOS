//! Browser build of WorkerOS. See `SPEC.md` §3 and `packages/workeros/src/engine.js`,
//! the only caller.
//!
//! The interface is plain functions on one engine per wasm instance. JavaScript
//! puts arguments in an input buffer ([`wos_in`]) and finds results in an output
//! buffer ([`wos_out`]). Functions return a length or value, or a negative error
//! whose name, ending in a zero byte, is then the output. Text and bytes in the input are fields: a 32-bit
//! length, then the data.

use std::cell::RefCell;
use workeros_kernel::elf::LoadError;
use workeros_kernel::errno::Errno;
use workeros_kernel::hash::{sha256, Hash};
use workeros_kernel::hosted::{Command, Output};
use workeros_kernel::tty::Winsize;
use workeros_kernel::vfs::layer::Base;
use workeros_kernel::vfs::{path, FileType, OpenOptions, Vfs};
use workeros_kernel::{Config, Event, Host, Input, Stream, System};

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "host")]
extern "C" {
    fn realtime() -> f64;
    fn monotonic() -> f64;
    fn random(at: *mut u8, len: usize);
    fn log(at: *const u8, len: usize);
}
/// So that the workspace also builds and lints natively.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    pub unsafe fn realtime() -> f64 {
        0.0
    }
    pub unsafe fn monotonic() -> f64 {
        0.0
    }
    pub unsafe fn random(_: *mut u8, _: usize) {}
    pub unsafe fn log(_: *const u8, _: usize) {}
}
#[cfg(not(target_arch = "wasm32"))]
use native::*;

/// Contents must be loaded first: see [`wos_wanted`].
const NOT_LOADED: i32 = -1000;

struct Js {
    trace: bool,
}
impl Host for Js {
    fn realtime(&self) -> u64 {
        (unsafe { realtime() } * 1e6) as u64
    }
    fn monotonic(&self) -> u64 {
        (unsafe { monotonic() } * 1e6) as u64
    }
    fn random(&mut self, buf: &mut [u8]) {
        unsafe { random(buf.as_mut_ptr(), buf.len()) }
    }
    // Programs started with `spawn` have pipes or a terminal instead.
    fn output(&mut self, _: Stream, _: &[u8]) {}
    fn input(&mut self, _: usize) -> Input {
        Input::Eof
    }
    fn input_ready(&mut self) -> bool {
        false
    }
    fn log(&mut self, line: std::fmt::Arguments) {
        let line = line.to_string();
        unsafe { log(line.as_ptr(), line.len()) }
    }
    fn tracing(&self) -> bool {
        self.trace
    }
}

struct Engine {
    s: System,
    js: Js,
    base: Base,
    /// Chunks of the last layer made.
    chunks: Vec<Hash>,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static IN: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn give(data: impl Into<Vec<u8>>) -> i32 {
    OUT.with_borrow_mut(|o| {
        *o = data.into();
        o.len() as i32
    })
}
fn fail(e: Errno) -> i32 {
    give(format!("E{e:?}\0").to_uppercase());
    -(e.raw() as i32)
}
fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    ENGINE.with_borrow_mut(|e| f(e.as_mut().expect("wos_boot comes first")))
}
/// Run something that returns a result as an error or a length of output.
fn answer(f: impl FnOnce(&mut Engine, &[u8]) -> Result<Vec<u8>, Errno>) -> i32 {
    IN.with_borrow(|i| with(|e| f(e, i))).map_or_else(fail, give)
}

struct Fields<'a>(&'a [u8]);
impl<'a> Fields<'a> {
    fn bytes(&mut self) -> Result<&'a [u8], Errno> {
        let (len, rest) = self.0.split_first_chunk::<4>().ok_or(Errno::Inval)?;
        let len = u32::from_le_bytes(*len) as usize;
        if len > rest.len() {
            return Err(Errno::Inval);
        }
        let (field, rest) = rest.split_at(len);
        self.0 = rest;
        Ok(field)
    }
    fn text(&mut self) -> Result<String, Errno> {
        std::str::from_utf8(self.bytes()?).map(str::to_string).map_err(|_| Errno::Inval)
    }
    fn list(&mut self) -> Result<Vec<String>, Errno> {
        let mut inner = Fields(self.bytes()?);
        let mut out = Vec::new();
        while !inner.0.is_empty() {
            out.push(inner.text()?);
        }
        Ok(out)
    }
}

// ---- buffers ----

/// Make room for `len` bytes of input and return its address.
#[no_mangle]
pub extern "C" fn wos_in(len: usize) -> *mut u8 {
    IN.with_borrow_mut(|i| {
        // Do not hold on to the memory of one large file.
        if i.capacity() > 1 << 20 && len < 1 << 16 {
            *i = Vec::new();
        }
        i.clear();
        i.resize(len, 0);
        i.as_mut_ptr()
    })
}
#[no_mangle]
pub extern "C" fn wos_out() -> *const u8 {
    OUT.with_borrow(|o| o.as_ptr())
}

// ---- the system ----

#[no_mangle]
pub extern "C" fn wos_boot(memory_mib: u32, max_processes: u32, saves: bool, trace: bool) {
    let config = Config {
        max_memory: (memory_mib as u64) << 20,
        max_threads: max_processes as usize,
        saves,
        ..Default::default()
    };
    let s = System::new(config);
    let base = s.vfs.base();
    ENGINE.set(Some(Engine { s, js: Js { trace }, base, chunks: Vec::new() }));
}

/// Run programs for about `budget` instructions. Returns -1 if there is more to do,
/// otherwise the milliseconds until something will be: infinity if only the host
/// can cause it.
#[no_mangle]
pub extern "C" fn wos_run(budget: u32) -> f64 {
    with(|e| match e.s.run(&mut e.js, budget as u64) {
        Event::Idle { until: None } => f64::INFINITY,
        Event::Idle { until: Some(t) } => t.saturating_sub(e.js.monotonic()) as f64 / 1e6,
        _ => -1.0,
    })
}

/// Bytes of memory programs use now.
#[no_mangle]
pub extern "C" fn wos_memory() -> f64 {
    with(|e| e.s.memory_used() as f64)
}

// ---- programs ----

/// Input: a list of arguments, a list of `NAME=value`, the working directory.
/// `columns` is 0 for pipes. Returns the process id.
#[no_mangle]
pub extern "C" fn wos_spawn(columns: u16, rows: u16) -> i32 {
    let command = IN.with_borrow(|i| {
        let mut f = Fields(i);
        Ok(Command {
            argv: f.list()?,
            env: f.list()?,
            cwd: path::normalize("/", &f.text()?),
            terminal: (columns > 0).then_some(Winsize { rows, cols: columns }),
        })
    });
    let command = match command {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    with(|e| match e.s.spawn(&command, &mut e.js) {
        Ok(pid) => pid as i32,
        Err(LoadError::NotLoaded) => NOT_LOADED,
        Err(LoadError::Memory(e)) => fail(e),
        Err(_) => fail(Errno::Noexec),
    })
}

/// Returns the length of the output, -1 if there is none now, -2 at the end.
#[no_mangle]
pub extern "C" fn wos_read(pid: u32, errors: bool, max: usize) -> i32 {
    match with(|e| e.s.read_output(pid, errors, max)) {
        Output::Data(d) => give(d),
        Output::Pending => -1,
        Output::End => -2,
    }
}

/// Returns how many bytes of the input the program took.
#[no_mangle]
pub extern "C" fn wos_write(pid: u32) -> i32 {
    IN.with_borrow(|i| with(|e| e.s.write_input(pid, i, &mut e.js))).map_or_else(fail, |n| n as i32)
}
#[no_mangle]
pub extern "C" fn wos_close_input(pid: u32) {
    with(|e| e.s.close_input(pid))
}
#[no_mangle]
pub extern "C" fn wos_close_output(pid: u32, errors: bool) {
    with(|e| e.s.close_output(pid, errors))
}
#[no_mangle]
pub extern "C" fn wos_resize(pid: u32, cols: u16, rows: u16) {
    with(|e| e.s.resize_hosted(pid, Winsize { rows, cols }))
}
#[no_mangle]
pub extern "C" fn wos_signal(pid: u32, signal: u8) -> bool {
    with(|e| e.s.signal_hosted(pid, signal))
}
#[no_mangle]
pub extern "C" fn wos_release(pid: u32) {
    with(|e| e.s.release_hosted(pid))
}

/// The next program that ended: its id, or 0. Output: its status in `wait4` form,
/// then what happened, as text ending in a zero byte.
#[no_mangle]
pub extern "C" fn wos_ended() -> u32 {
    with(|e| e.s.take_ended()).map_or(0, |e| {
        give([&e.status.to_le_bytes(), e.why.as_bytes(), &[0]].concat());
        e.pid
    })
}

// ---- files ----

#[no_mangle]
pub extern "C" fn wos_generation() -> f64 {
    with(|e| e.s.vfs.generation() as f64)
}

/// Input: a path. Output: the contents.
#[no_mangle]
pub extern "C" fn wos_read_file() -> i32 {
    let mut loaded = true;
    let n = answer(|e, i| {
        let ino = e.s.vfs.resolve(&Fields(i).text()?)?;
        let m = e.s.vfs.metadata_of(ino)?;
        if m.file_type == FileType::Dir {
            return Err(Errno::Isdir);
        }
        loaded = e.s.load_file(ino)?;
        let mut data = vec![0; if loaded { m.size as usize } else { 0 }];
        e.s.vfs.read_at(ino, 0, &mut data)?;
        Ok(data)
    });
    if loaded { n } else { NOT_LOADED }
}

/// Input: a path and the contents. Replaces the file.
#[no_mangle]
pub extern "C" fn wos_write_file(mode: u32) -> i32 {
    answer(|e, i| {
        let mut f = Fields(i);
        let (path, data) = (f.text()?, f.bytes()?);
        e.s.vfs.set_time(e.js.realtime() / 1_000_000);
        let new = e.s.vfs.stat(&path).is_err();
        let ino = e.s.vfs.open(&path, OpenOptions { create: true, truncate: true, ..Default::default() })?;
        let done = e.s.vfs.write_at(ino, 0, data);
        if new || mode != 0 {
            e.s.vfs.set_mode(ino, if mode != 0 { mode } else { 0o644 })?;
        }
        e.s.vfs.close(ino)?;
        done.map(|_| Vec::new())
    })
}

fn text(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}
fn describe(e: &Engine, ino: usize) -> Result<String, Errno> {
    let m = e.s.vfs.metadata_of(ino)?;
    let kind = match m.file_type {
        FileType::File => "file",
        FileType::Dir => "directory",
        FileType::Symlink => "symlink",
    };
    Ok(format!(r#""type":"{kind}","size":{},"mode":{},"mtime":{}"#, m.size, m.mode, m.mtime))
}

/// Other file operations. Input: one path, or two for renaming and linking.
#[no_mangle]
pub extern "C" fn wos_file(op: u32, mode: u32) -> i32 {
    answer(|e, i| {
        let mut f = Fields(i);
        let path = f.text()?;
        e.s.vfs.set_time(e.js.realtime() / 1_000_000);
        match op {
            0 => {
                let ino = if mode == 0 { e.s.vfs.stat(&path)?.ino } else { e.s.vfs.lstat(&path)?.ino };
                return Ok(format!("{{{}}}", describe(e, ino)?).into());
            }
            1 => {
                let mut list = Vec::new();
                for d in e.s.vfs.readdir(&path)? {
                    list.push(format!(r#"{{"name":{},{}}}"#, text(&d.name), describe(e, d.ino)?));
                }
                return Ok(format!("[{}]", list.join(",")).into());
            }
            2 => {
                // Like `mkdir -p`.
                let mut at = String::new();
                for part in path::components(&path) {
                    at = format!("{at}/{part}");
                    match e.s.vfs.mkdir(&at) {
                        Err(Errno::Exist) if e.s.vfs.stat(&at)?.file_type == FileType::Dir => {}
                        r => drop(r?),
                    }
                }
            }
            3 => remove(e, &path)?,
            4 => e.s.vfs.rename(&path, &f.text()?)?,
            5 => drop(e.s.vfs.symlink(&f.text()?, &path)?),
            6 => {
                let ino = e.s.vfs.resolve(&path)?;
                e.s.vfs.set_mode(ino, mode)?;
            }
            7 => return Ok(e.s.vfs.readlink(&path)?.into()),
            _ => return Err(Errno::Inval),
        }
        Ok(Vec::new())
    })
}

/// Remove a file, or a directory and everything in it.
fn remove(e: &mut Engine, path: &str) -> Result<(), Errno> {
    if e.s.vfs.lstat(path)?.file_type != FileType::Dir {
        return e.s.vfs.unlink(path);
    }
    for d in e.s.vfs.readdir(path)? {
        remove(e, &format!("{}/{}", path.trim_end_matches('/'), d.name))?;
    }
    if path == "/" { Ok(()) } else { e.s.vfs.rmdir(path) }
}

// ---- layers and contents ----

/// Input: a layer, to put on top of the current files.
#[no_mangle]
pub extern "C" fn wos_apply_layer() -> i32 {
    answer(|e, i| e.s.vfs.apply_layer(i).map(|()| Vec::new()))
}
/// From now on, [`wos_layer`] gives only what changes after this.
#[no_mangle]
pub extern "C" fn wos_set_base() {
    with(|e| e.base = e.s.vfs.base())
}
#[no_mangle]
pub extern "C" fn wos_layer() -> i32 {
    answer(|e, _| {
        e.s.write_back_all();
        let (layer, chunks) = e.s.vfs.layer(&e.base);
        e.chunks = chunks.into_iter().collect();
        Ok(layer)
    })
}
/// The hashes of all contents the last layer refers to.
#[no_mangle]
pub extern "C" fn wos_layer_chunks() -> i32 {
    answer(|e, _| Ok(std::mem::take(&mut e.chunks).concat()))
}
/// Input: a hash. Output: its contents, if loaded.
#[no_mangle]
pub extern "C" fn wos_chunk() -> i32 {
    answer(|e, i| {
        let h: Hash = i.try_into().map_err(|_| Errno::Inval)?;
        e.s.vfs.chunk(&h).map(<[u8]>::to_vec).ok_or(Errno::Noent)
    })
}
/// Input: contents. Output: their hash, which the caller must check.
#[no_mangle]
pub extern "C" fn wos_load_chunk() -> i32 {
    answer(|e, i| {
        e.s.vfs.load_chunk(i.to_vec());
        Ok(sha256(i).to_vec())
    })
}
#[no_mangle]
pub extern "C" fn wos_hash() -> i32 {
    answer(|_, i| Ok(sha256(i).to_vec()))
}
/// Output: hashes of contents to load now. Answer with [`wos_loaded`].
#[no_mangle]
pub extern "C" fn wos_wanted() -> i32 {
    answer(|e, _| Ok(e.s.take_wanted().concat()))
}
/// Input: hashes of contents that could not be loaded. The rest was.
#[no_mangle]
pub extern "C" fn wos_loaded() {
    IN.with_borrow(|i| with(|e| e.s.loaded(i.as_chunks::<32>().0)))
}
#[no_mangle]
pub extern "C" fn wos_save_wanted() -> bool {
    with(|e| e.s.take_save_wanted())
}
#[no_mangle]
pub extern "C" fn wos_saved(generation: f64) {
    with(|e| e.s.saved(generation as u64))
}
