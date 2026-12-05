//! SSE and integer replacements for two of the game's x87 helpers
//! (`mercs2_formats::profiler_sites::Site::SqrtF32` and `Site::CopyVec3`), giving the same bits the helpers
//! give.
//!
//! `SqrtF32` (`float (float)`, result in `ST0`) is `fld dword; fsqrt`, which rounds to the calling thread's
//! x87 precision and rounding controls. The detour reads both control words on every call ([`sqrt_path`]):
//! at 24-bit precision `sqrtss` and at 53-bit `cvtss2sd; sqrtsd` give the correctly rounded root `fsqrt`
//! gives, when the x87 and MXCSR both round to nearest and MXCSR does not treat denormal inputs as zero. A
//! root of a float is never denormal, never overflows, and its NaNs (the default NaN for a negative input,
//! the input quieted for a NaN) load into `ST0` as the ones `fsqrt` leaves. Every other mode runs the game's
//! body: under Rosetta 2 the game's `fsqrt` at 24-bit precision rounding up returns `0x055f0321`'s exact
//! root `0xeef0 · 2^-74` one unit in the last place high, so a directed rounding mode has no SSE equivalent
//! there.
//!
//! `CopyVec3` copies three floats from `[ECX]` to `[EAX]` through `fld; fstp`, which is exact for every
//! value but a signaling NaN, which arrives quieted; the detour copies with integer moves and sets a NaN's
//! quiet bit, in the helper's order (each load before its store, offsets 0, 4, 8).
//!
//! Neither helper writes a general-purpose or XMM register, and callers can rely on that (`0x00401760`
//! beside them passes a float in `XMM0`), so the detours keep every register but `EFLAGS`. `SqrtF32`'s body
//! writes `EFLAGS` itself (`and esp, -8`); `CopyVec3`'s does not, and each of its 19 call sites in v1.0 sets
//! `EFLAGS` before it next reads them. The x87 status word's flags and MXCSR's sticky flags are not
//! reproduced.

/// MXCSR's denormals-are-zeros bit.
pub const MXCSR_DAZ: u32 = 1 << 6;

/// What the `SqrtF32` detour computes the root with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqrtPath {
    /// `sqrtss`: x87 precision 24-bit.
    Single,
    /// `cvtss2sd; sqrtsd`: x87 precision 53-bit.
    Double,
    /// The game's `fsqrt`: 64-bit or reserved precision, either rounding control other than nearest, or
    /// MXCSR's DAZ set.
    Game,
}

/// The detour's choice for an x87 control word and an MXCSR.
pub fn sqrt_path(cw: u16, mxcsr: u32) -> SqrtPath {
    let x87_rounding = u32::from(cw >> 10) & 3;
    let sse_rounding = (mxcsr >> 13) & 3;
    if mxcsr & MXCSR_DAZ != 0 || x87_rounding != 0 || sse_rounding != 0 {
        return SqrtPath::Game;
    }
    match (cw >> 8) & 3 {
        0 => SqrtPath::Single,
        2 => SqrtPath::Double,
        _ => SqrtPath::Game,
    }
}

/// The modes the self-test runs the helpers in: every precision at every rounding, x87 and MXCSR rounding
/// apart, and DAZ. Each is `(x87 control word, MXCSR)`, exceptions masked.
pub fn test_modes() -> Vec<(u16, u32)> {
    let mut modes = Vec::new();
    for pc in 0..4u16 {
        for rc in 0..4u16 {
            modes.push((0x007f | (pc << 8) | (rc << 10), 0x1f80 | (u32::from(rc) << 13)));
        }
    }
    modes.push((0x007f, 0x1f80 | (3 << 13)));
    modes.push((0x007f, 0x1f80 | MXCSR_DAZ));
    modes
}

/// The float bit patterns the self-test feeds `SqrtF32`: zeros, denormals, the normal extremes, infinities,
/// quiet and signaling NaNs of both signs, negatives, and every [`SWEEP_STRIDE`]th pattern.
pub fn test_inputs() -> Vec<u32> {
    let mut v = vec![
        0x0000_0000, 0x8000_0000, 0x0000_0001, 0x0000_0002, 0x0040_0000, 0x007f_ffff, 0x0080_0000, 0x3f80_0000,
        0x4000_0000, 0x4080_0000, 0x3e80_0000, 0x7f7f_ffff, 0x7f80_0000, 0xff80_0000, 0x7fc0_0000, 0x7fc1_2345,
        0xffc0_0000, 0x7f80_0001, 0x7fa0_0000, 0xff80_0001, 0xbf80_0000, 0x8000_0001, 0xff7f_ffff,
    ];
    v.extend((0..=u32::MAX).step_by(SWEEP_STRIDE));
    v
}

/// The sweep's step over the 2^32 float patterns: a prime, so the low mantissa bits vary too.
pub const SWEEP_STRIDE: usize = 16411;

/// `CopyVec3`'s result for `src`: each lane as `fld; fstp` leaves it, a NaN with its quiet bit set.
pub fn copy_lane(x: u32) -> u32 {
    if x & 0x7fff_ffff > 0x7f80_0000 { x | 0x0040_0000 } else { x }
}

#[cfg(all(windows, target_arch = "x86"))]
pub use imp::*;

#[cfg(all(windows, target_arch = "x86"))]
mod imp {
    use super::{SqrtPath, copy_lane, sqrt_path, test_inputs, test_modes};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    /// `SqrtF32`'s original: the game's body during [`self_test`], then the trampoline `m2_hook_attach` writes.
    pub static SQRT_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    /// Calls the `SqrtF32` detour handed to the game's `fsqrt` ([`SqrtPath::Game`]).
    pub static SQRT_GAME_CALLS: AtomicU32 = AtomicU32::new(0);
    /// The last such call's x87 control word, MXCSR and thread id, each written on its own: a reader racing
    /// two callers can pair one call's word with another's.
    pub static SQRT_GAME_CW: AtomicU32 = AtomicU32::new(0);
    pub static SQRT_GAME_MXCSR: AtomicU32 = AtomicU32::new(0);
    pub static SQRT_GAME_THREAD: AtomicU32 = AtomicU32::new(0);

    /// A log line for the last call handed to the game's `fsqrt`, when it differs from `seen` (updated).
    pub fn game_call_line(seen: &mut (u32, u32, u32)) -> Option<String> {
        let now = (
            SQRT_GAME_THREAD.load(Ordering::Relaxed),
            SQRT_GAME_CW.load(Ordering::Relaxed),
            SQRT_GAME_MXCSR.load(Ordering::Relaxed) & !crate::fpu::MXCSR_FLAGS,
        );
        if now.0 == 0 || now == *seen {
            return None;
        }
        *seen = now;
        let cw = now.1 as u16;
        Some(format!(
            "[*] mercs2_profiler: SqrtF32 runs the game's fsqrt for thread {}: x87 cw {cw:#06x} ({}, rounding {}), MXCSR {:#010x} (rounding {}, DAZ {})",
            now.0,
            crate::fpu::precision(cw),
            crate::fpu::rounding(u32::from(cw >> 10)),
            now.2,
            crate::fpu::rounding(now.2 >> 13),
            (now.2 >> 6) & 1
        ))
    }

    /// The `SqrtF32` detour (`float __cdecl (float)`, result in `ST0`).
    #[unsafe(naked)]
    pub unsafe extern "C" fn sqrt_f32() {
        core::arch::naked_asm!(
            "push eax",
            "push ecx",
            // [esp] x87 control word, [esp+4] MXCSR, [esp+8] the root, [esp+16] XMM0; the argument is at [esp+44].
            "sub esp, 32",
            "fnstcw word ptr [esp]",
            "stmxcsr dword ptr [esp+4]",
            "mov eax, dword ptr [esp+4]",
            "test eax, 0x40",
            "jnz 4f",
            // MXCSR rounding (bits 13..14) must be nearest.
            "test eax, 0x6000",
            "jnz 4f",
            // The x87 precision and rounding (bits 8..11) to bits 0..3: 0 or 2 only when rounding to nearest
            // at 24- or 53-bit precision.
            "movzx ecx, word ptr [esp]",
            "shr ecx, 8",
            "and ecx, 15",
            "test ecx, ecx",
            "je 2f",
            "cmp ecx, 2",
            "je 3f",
            "jmp 4f",
            "2:",
            "movups xmmword ptr [esp+16], xmm0",
            "movss xmm0, dword ptr [esp+44]",
            "sqrtss xmm0, xmm0",
            "movss dword ptr [esp+8], xmm0",
            "movups xmm0, xmmword ptr [esp+16]",
            "fld dword ptr [esp+8]",
            "add esp, 32",
            "pop ecx",
            "pop eax",
            "ret",
            "3:",
            "movups xmmword ptr [esp+16], xmm0",
            "cvtss2sd xmm0, dword ptr [esp+44]",
            "sqrtsd xmm0, xmm0",
            "movsd qword ptr [esp+8], xmm0",
            "movups xmm0, xmmword ptr [esp+16]",
            "fld qword ptr [esp+8]",
            "add esp, 32",
            "pop ecx",
            "pop eax",
            "ret",
            "4:",
            "lock inc dword ptr [{game_calls}]",
            "movzx eax, word ptr [esp]",
            "mov dword ptr [{game_cw}], eax",
            "mov eax, dword ptr [esp+4]",
            "mov dword ptr [{game_mxcsr}], eax",
            // The calling thread's id (TEB ClientId.UniqueThread).
            "mov eax, dword ptr fs:[0x24]",
            "mov dword ptr [{game_thread}], eax",
            "add esp, 32",
            "pop ecx",
            "pop eax",
            "jmp dword ptr [{original}]",
            game_calls = sym SQRT_GAME_CALLS,
            game_cw = sym SQRT_GAME_CW,
            game_mxcsr = sym SQRT_GAME_MXCSR,
            game_thread = sym SQRT_GAME_THREAD,
            original = sym SQRT_ORIGINAL,
        );
    }

    /// The `CopyVec3` detour: three floats from `[ECX]` to `[EAX]`.
    #[unsafe(naked)]
    pub unsafe extern "C" fn copy_vec3() {
        core::arch::naked_asm!(
            "push edx",
            "push ebx",
            "mov edx, dword ptr [ecx]",
            "mov ebx, edx",
            "and ebx, 0x7fffffff",
            "cmp ebx, 0x7f800000",
            "jbe 2f",
            "or edx, 0x400000",
            "2:",
            "mov dword ptr [eax], edx",
            "mov edx, dword ptr [ecx+4]",
            "mov ebx, edx",
            "and ebx, 0x7fffffff",
            "cmp ebx, 0x7f800000",
            "jbe 3f",
            "or edx, 0x400000",
            "3:",
            "mov dword ptr [eax+4], edx",
            "mov edx, dword ptr [ecx+8]",
            "mov ebx, edx",
            "and ebx, 0x7fffffff",
            "cmp ebx, 0x7f800000",
            "jbe 4f",
            "or edx, 0x400000",
            "4:",
            "mov dword ptr [eax+8], edx",
            "pop ebx",
            "pop edx",
            "ret",
        );
    }

    /// Call `f` (a `SqrtF32`) with the float `arg` and store the `ST0` it returns, all 80 bits, at `out`.
    #[unsafe(naked)]
    unsafe extern "C" fn sqrt_tbyte(f: usize, arg: u32, out: *mut [u8; 10]) {
        core::arch::naked_asm!(
            "mov eax, dword ptr [esp+4]",
            "push dword ptr [esp+8]",
            "call eax",
            "add esp, 4",
            "mov eax, dword ptr [esp+12]",
            "fstp tbyte ptr [eax]",
            "ret",
        );
    }

    /// Call `f` (a `CopyVec3`) from `src` to `dst`.
    #[unsafe(naked)]
    unsafe extern "C" fn copy_with(f: usize, src: *const u32, dst: *mut u32) {
        core::arch::naked_asm!(
            "mov ecx, dword ptr [esp+8]",
            "mov eax, dword ptr [esp+12]",
            "call dword ptr [esp+4]",
            "ret",
        );
    }

    /// Load an x87 control word and an MXCSR on this thread.
    fn set_modes(cw: u16, mxcsr: u32) {
        unsafe { core::arch::asm!("fldcw word ptr [{c}]", "ldmxcsr dword ptr [{m}]", c = in(reg) &cw, m = in(reg) &mxcsr, options(nostack)) };
    }

    /// Run the game's `SqrtF32` body at `game_sqrt` and the detour on every input of [`test_inputs`] in every
    /// mode of [`test_modes`], and the game's `CopyVec3` body at `game_copy` and the detour on those patterns;
    /// fail on the first result that differs in any bit or a mode whose calls took the wrong path. Both bodies
    /// must still be unhooked, and [`SQRT_ORIGINAL`] is set to `game_sqrt` for the detour's game path.
    pub unsafe fn self_test(game_sqrt: usize, game_copy: usize) -> Result<String, String> {
        SQRT_ORIGINAL.store(game_sqrt, Ordering::Release);
        let saved = (crate::shadow::x87_words().1, crate::fpu::mxcsr());
        let inputs = test_inputs();
        let began = std::time::Instant::now();
        let mut checked = 0u64;
        let result = (|| {
            for (cw, mxcsr) in test_modes() {
                set_modes(cw, mxcsr);
                let before = SQRT_GAME_CALLS.load(Ordering::Acquire);
                for &x in &inputs {
                    let (mut game, mut ours) = ([0u8; 10], [0u8; 10]);
                    unsafe { sqrt_tbyte(game_sqrt, x, &mut game) };
                    unsafe { sqrt_tbyte(sqrt_f32 as *const () as usize, x, &mut ours) };
                    if game != ours {
                        return Err(format!(
                            "SqrtF32 of {x:#010x} with x87 cw {cw:#06x}, MXCSR {mxcsr:#010x}: the game's fsqrt gives {game:02x?}, the detour {ours:02x?}"
                        ));
                    }
                }
                checked += inputs.len() as u64;
                let to_game = SQRT_GAME_CALLS.load(Ordering::Acquire).wrapping_sub(before) as usize;
                let want = if sqrt_path(cw, mxcsr) == SqrtPath::Game { inputs.len() } else { 0 };
                if to_game != want {
                    return Err(format!(
                        "SqrtF32 with x87 cw {cw:#06x}, MXCSR {mxcsr:#010x} should take the {:?} path, but {to_game} of {} calls reached the game's fsqrt",
                        sqrt_path(cw, mxcsr),
                        inputs.len()
                    ));
                }
            }
            for lanes in inputs.chunks_exact(3) {
                let src = [lanes[0], lanes[1], lanes[2]];
                let (mut game, mut ours) = ([0u32; 3], [0u32; 3]);
                unsafe { copy_with(game_copy, src.as_ptr(), game.as_mut_ptr()) };
                unsafe { copy_with(copy_vec3 as *const () as usize, src.as_ptr(), ours.as_mut_ptr()) };
                if game != ours || ours != src.map(copy_lane) {
                    return Err(format!("CopyVec3 of {src:#010x?}: the game's fld/fstp gives {game:#010x?}, the detour {ours:#010x?}"));
                }
                // Overlapping, the destination one float past the source.
                let (mut g, mut o) = ([src[0], src[1], src[2], 0], [src[0], src[1], src[2], 0]);
                let (gp, op) = (g.as_mut_ptr(), o.as_mut_ptr());
                unsafe { copy_with(game_copy, gp, gp.add(1)) };
                unsafe { copy_with(copy_vec3 as *const () as usize, op, op.add(1)) };
                if g != o {
                    return Err(format!("CopyVec3 of {src:#010x?} one float onto itself: the game gives {g:#010x?}, the detour {o:#010x?}"));
                }
            }
            Ok(())
        })();
        set_modes(saved.0, saved.1);
        result?;
        for s in [&SQRT_GAME_CALLS, &SQRT_GAME_CW, &SQRT_GAME_MXCSR, &SQRT_GAME_THREAD] {
            s.store(0, Ordering::Release);
        }
        Ok(format!(
            "x87 helpers: the detours match the game's bodies bit for bit on {checked} SqrtF32 calls in {} modes and {} CopyVec3 calls ({} ms)",
            test_modes().len(),
            inputs.len() / 3 * 2,
            began.elapsed().as_millis()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sqrt_path_follows_the_precision_when_the_roundings_agree() {
        assert_eq!(sqrt_path(0x007f, 0x1f80), SqrtPath::Single);
        assert_eq!(sqrt_path(0x027f, 0x1f80), SqrtPath::Double);
        assert_eq!(sqrt_path(0x037f, 0x1f80), SqrtPath::Game);
        assert_eq!(sqrt_path(0x017f, 0x1f80), SqrtPath::Game);
        // A directed rounding, even in both.
        assert_eq!(sqrt_path(0x0c7f, 0x7f80), SqrtPath::Game);
        assert_eq!(sqrt_path(0x0e7f, 0x7f80), SqrtPath::Game);
        assert_eq!(sqrt_path(0x087f, 0x5f80), SqrtPath::Game);
        // The roundings differ.
        assert_eq!(sqrt_path(0x007f, 0x7f80), SqrtPath::Game);
        assert_eq!(sqrt_path(0x0c7f, 0x1f80), SqrtPath::Game);
        // DAZ.
        assert_eq!(sqrt_path(0x007f, 0x1fc0), SqrtPath::Game);
        // The sticky flags and FTZ do not matter.
        assert_eq!(sqrt_path(0x007f, 0x9fac), SqrtPath::Single);
    }

    #[test]
    fn the_test_modes_cover_every_precision_and_rounding_and_both_mismatches() {
        let modes = test_modes();
        assert_eq!(modes.len(), 18);
        for path in [SqrtPath::Single, SqrtPath::Double, SqrtPath::Game] {
            assert!(modes.iter().any(|&(c, m)| sqrt_path(c, m) == path), "{path:?}");
        }
        assert_eq!(modes.iter().filter(|&&(c, m)| sqrt_path(c, m) != SqrtPath::Game).count(), 2);
    }

    #[test]
    fn a_copied_lane_is_the_value_with_a_nan_quieted() {
        assert_eq!(copy_lane(0x3f80_0000), 0x3f80_0000);
        assert_eq!(copy_lane(0x7f80_0000), 0x7f80_0000);
        assert_eq!(copy_lane(0xff80_0000), 0xff80_0000);
        assert_eq!(copy_lane(0x0000_0001), 0x0000_0001);
        assert_eq!(copy_lane(0x7f80_0001), 0x7fc0_0001);
        assert_eq!(copy_lane(0xffa0_0000), 0xffe0_0000);
        assert_eq!(copy_lane(0x7fc1_2345), 0x7fc1_2345);
    }

    #[test]
    fn the_inputs_hold_the_special_values_and_the_sweep() {
        let v = test_inputs();
        assert_eq!(v.len(), 23 + (u32::MAX as usize) / SWEEP_STRIDE + 1);
        assert!(v.contains(&0x8000_0000) && v.contains(&0x7f80_0001) && v.contains(&0x0000_0001));
    }
}
