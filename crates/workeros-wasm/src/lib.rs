//! Browser build of WorkerOS. See `SPEC.md` §3.
//!
//! M0 only proves that the engine compiles for wasm. The shared-memory build,
//! vCPU workers and host rings are M3.

/// Size of one guest thread's register file, for the JS side to allocate.
#[no_mangle]
pub extern "C" fn workeros_cpu_state_size() -> usize {
    std::mem::size_of::<workeros_cpu::CpuState>()
}

/// Boot a kernel and return the number of processes: 0 on a healthy start.
#[no_mangle]
pub extern "C" fn workeros_smoke_boot() -> usize {
    workeros_kernel::Kernel::boot().list_processes().len()
}
