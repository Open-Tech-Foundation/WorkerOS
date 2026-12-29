//! Browser build of WorkerOS. See `SPEC.md` §3.
//!
//! M0 only proves that the engine compiles for wasm. The shared-memory build,
//! vCPU workers and host rings are M3.

/// Size of one guest thread's register file, for the JS side to allocate.
#[no_mangle]
pub extern "C" fn workeros_cpu_state_size() -> usize {
    std::mem::size_of::<workeros_cpu::CpuState>()
}

/// Boot a kernel and return the memory its programs use: 0 on a healthy start.
#[no_mangle]
pub extern "C" fn workeros_smoke_boot() -> usize {
    workeros_kernel::System::new(Default::default()).memory_used() as usize
}
