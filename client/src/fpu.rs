//! Each game thread's floating-point modes, logged when a thread is first seen and whenever they change:
//! the x87 control word (precision in bits 8..9, rounding in 10..11) and the SSE MXCSR (rounding in
//! 13..14, DAZ bit 6, FTZ bit 15). The x87 precision decides what the game's x87 helpers return
//! (`FUN_00401740`'s `fsqrt` rounds to it), and [`crate::x87`] picks its SSE path from both words. The
//! modes are per thread and can change after a thread starts: Direct3D 9 sets single precision on the
//! thread that creates the device unless the game passes `D3DCREATE_FPU_PRESERVE`.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// MXCSR's sticky exception flags (bits 0..5): every computation sets them, so they are not part of the mode.
pub const MXCSR_FLAGS: u32 = 0x3f;

thread_local! {
    /// The modes this thread was last seen in: the x87 control word and MXCSR without [`MXCSR_FLAGS`].
    static LAST: Cell<Option<(u16, u32)>> = const { Cell::new(None) };
}

/// Lines noted since the last [`take`].
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ANY_PENDING: AtomicBool = AtomicBool::new(false);

/// The x87 precision control's meaning.
pub fn precision(cw: u16) -> &'static str {
    match (cw >> 8) & 3 {
        0 => "24-bit (single)",
        1 => "reserved",
        2 => "53-bit (double)",
        _ => "64-bit (extended)",
    }
}

/// A rounding control's meaning (the x87 field and MXCSR's share the encoding).
pub fn rounding(rc: u32) -> &'static str {
    match rc & 3 {
        0 => "nearest",
        1 => "down",
        2 => "up",
        _ => "toward zero",
    }
}

/// One log line for a thread's modes; `was` is the mode it was last seen in, `None` the first time.
pub fn line(site: &str, tid: u32, was: Option<(u16, u32)>, cw: u16, mxcsr: u32) -> String {
    let then = match was {
        None => "first seen".to_string(),
        Some((c, m)) => format!("was x87 cw {c:#06x}, MXCSR {m:#010x}"),
    };
    format!(
        "[*] mercs2_profiler: FPU modes of thread {tid} in {site}: x87 cw {cw:#06x}, precision {}, rounding {}; MXCSR {mxcsr:#010x}, rounding {}, DAZ {}, FTZ {} ({then})",
        precision(cw),
        rounding(u32::from(cw >> 10)),
        rounding(mxcsr >> 13),
        (mxcsr >> 6) & 1,
        (mxcsr >> 15) & 1,
    )
}

#[cfg(all(target_arch = "x86", target_os = "windows"))]
pub(crate) fn mxcsr() -> u32 {
    let mut v: u32 = 0;
    unsafe { core::arch::asm!("stmxcsr dword ptr [{p}]", p = in(reg) &mut v, options(nostack)) };
    v
}

/// This thread's x87 control word and MXCSR without [`MXCSR_FLAGS`].
#[cfg(all(target_arch = "x86", target_os = "windows"))]
pub(crate) fn modes() -> (u16, u32) {
    let mut cw: u16 = 0;
    unsafe { core::arch::asm!("fnstcw word ptr [{p}]", p = in(reg) &mut cw, options(nostack)) };
    (cw, mxcsr() & !MXCSR_FLAGS)
}

/// Set this thread's x87 control word and MXCSR's mode bits; MXCSR's [`MXCSR_FLAGS`] stay as they are.
#[cfg(all(target_arch = "x86", target_os = "windows"))]
pub(crate) fn set_modes((cw, m): (u16, u32)) {
    let v = (m & !MXCSR_FLAGS) | (mxcsr() & MXCSR_FLAGS);
    unsafe {
        core::arch::asm!("fldcw word ptr [{p}]", p = in(reg) &cw, options(nostack));
        core::arch::asm!("ldmxcsr dword ptr [{p}]", p = in(reg) &v, options(nostack));
    }
}

#[cfg(all(target_arch = "x86", target_os = "windows"))]
fn thread_id() -> u32 {
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Note the calling thread's modes when they differ from the last ones it was seen in.
#[cfg(all(target_arch = "x86", target_os = "windows"))]
pub fn note(site: &str) {
    let cw = crate::shadow::x87_words().1;
    let m = mxcsr() & !MXCSR_FLAGS;
    let was = LAST.get();
    if was == Some((cw, m)) {
        return;
    }
    LAST.set(Some((cw, m)));
    PENDING.lock().unwrap_or_else(|p| p.into_inner()).push(line(site, thread_id(), was, cw, m));
    ANY_PENDING.store(true, Ordering::Release);
}

/// The lines noted since the last call.
pub fn take() -> Vec<String> {
    if !ANY_PENDING.swap(false, Ordering::AcqRel) {
        return Vec::new();
    }
    std::mem::take(&mut *PENDING.lock().unwrap_or_else(|p| p.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_word_fields_decode() {
        // 0x027F: the MSVC CRT default (53-bit, nearest, every exception masked).
        assert_eq!((precision(0x027f), rounding(0x027f >> 10)), ("53-bit (double)", "nearest"));
        // 0x007F: what Direct3D 9 sets on the device thread (24-bit, nearest).
        assert_eq!((precision(0x007f), rounding(0x007f >> 10)), ("24-bit (single)", "nearest"));
        assert_eq!((precision(0x037f), rounding(0x0f7f >> 10)), ("64-bit (extended)", "toward zero"));
        // MXCSR rounding is bits 13..14: 0x7f80 rounds toward zero.
        assert_eq!(rounding(0x7f80 >> 13), "toward zero");
    }

    #[test]
    fn a_line_names_the_mode_and_what_it_was() {
        assert_eq!(
            line("RunFrame", 196, None, 0x007f, 0x1f80),
            "[*] mercs2_profiler: FPU modes of thread 196 in RunFrame: x87 cw 0x007f, precision 24-bit (single), rounding nearest; MXCSR 0x00001f80, rounding nearest, DAZ 0, FTZ 0 (first seen)"
        );
        assert_eq!(
            line("JobWait", 204, Some((0x027f, 0x1f80)), 0x007f, 0x9fc0),
            "[*] mercs2_profiler: FPU modes of thread 204 in JobWait: x87 cw 0x007f, precision 24-bit (single), rounding nearest; MXCSR 0x00009fc0, rounding nearest, DAZ 1, FTZ 1 (was x87 cw 0x027f, MXCSR 0x00001f80)"
        );
    }
}
