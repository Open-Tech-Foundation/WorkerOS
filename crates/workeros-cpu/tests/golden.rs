//! Checks the emulator against results recorded from QEMU.
//!
//! To record again after changing the templates:
//! `tests/toolchain/cpudiff.sh 20000 1 crates/workeros-cpu/tests/golden.bin`

mod common;

#[test]
fn matches_qemu_results() {
    let golden = include_bytes!("golden.bin");
    let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    let mut wrong = Vec::new();
    for (i, rec) in golden.chunks(8).enumerate() {
        let c = common::case(1 + i as u64);
        assert_eq!(c.insn, word(&rec[..4]), "the generator changed: record golden.bin again");
        if common::run(&c, i as u64).hash() != word(&rec[4..]) {
            wrong.push(format!("{:08x}", c.insn));
        }
    }
    assert!(wrong.is_empty(), "{} differ from QEMU: {:?}", wrong.len(), &wrong[..wrong.len().min(20)]);
}
