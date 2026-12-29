//! What the kernel needs from whatever hosts it: a browser or the native runner.

pub trait Host {
    /// Nanoseconds since the Unix epoch.
    fn realtime(&self) -> u64;
    /// Nanoseconds from any fixed point; never goes backwards.
    fn monotonic(&self) -> u64;
    fn random(&mut self, buf: &mut [u8]);
    /// Program output. With a console terminal, everything arrives as `Out`.
    fn output(&mut self, stream: Stream, data: &[u8]);
    /// Take up to `max` bytes of input. Must not block.
    fn input(&mut self, max: usize) -> Input;
    /// Whether [`Host::input`] would return something other than `Pending`.
    fn input_ready(&mut self) -> bool;
    /// Diagnostics: crashes always, and every syscall if `tracing` is on.
    fn log(&mut self, _line: std::fmt::Arguments) {}
    fn tracing(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Data(Vec<u8>),
    Eof,
    /// Nothing yet; try again later.
    Pending,
}
