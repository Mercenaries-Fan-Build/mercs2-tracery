//! The FX physics per-particle step's detour on Windows: the port in [`crate::fx_step`], run in place of
//! the game's step (`mercs2_formats::profiler_sites::Site::FxStep`) when the calling thread's
//! floating-point modes are ones the port reproduces, and checked against the game's step on copies.
//!
//! The step is `ECX` plus five stack words, popped by the caller (`docs/fx_step.md` §1): no Rust ABI, so a
//! naked shim forwards to [`entry`] and returns with a plain `ret`, or jumps to the game's step.
//!
//! Modes: x87 precision 53-bit runs the `f64` port, 24-bit the `f32` port, both only when the x87 and MXCSR
//! round to nearest and MXCSR has neither DAZ nor FTZ; every other mode runs the game's step.
//!
//! Check: the first [`QUOTA`] calls of every distinct path ([`crate::fx_step::sig`]) run the port on a copy
//! of the particle and its scratch entry, and the game's step on two more copies. The game's two results
//! must agree with each other: under CrossOver the profiler's own sampler can leave a suspended thread's
//! x87 stack short (memory `crossover-sampler-corrupts-x87`), so two that disagree are counted as
//! [`SAMPLER_NOISE`] and the port's result is used. Two that agree and differ from the port end the game.
//! Every checked 53-bit call also runs the `f32` port against the game's step at 24-bit precision.

use crate::fx_step::{self, Args, Libs, V3, sig};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicUsize, Ordering};

/// The game's step, past the detour (written by `m2_hook_attach`).
pub static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// Calls handed to the game's step for their modes.
pub static GAME_CALLS: AtomicU32 = AtomicU32::new(0);
/// Calls the port ran.
pub static PORT_CALLS: AtomicU32 = AtomicU32::new(0);
/// Calls checked against the game's step, and checks whose two game runs disagreed.
pub static CHECKED: AtomicU32 = AtomicU32::new(0);
pub static SAMPLER_NOISE: AtomicU32 = AtomicU32::new(0);
/// The modes and thread of the last call handed to the game's step.
pub static GAME_CW: AtomicU32 = AtomicU32::new(0);
pub static GAME_MXCSR: AtomicU32 = AtomicU32::new(0);
pub static GAME_THREAD: AtomicU32 = AtomicU32::new(0);
/// Calls checked per path.
pub const QUOTA: u16 = 64;
static CHECKS: [AtomicU16; sig::COUNT] = [const { AtomicU16::new(0) }; sig::COUNT];
/// A new path's first check, for the log.
static NEW_PATHS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
static LIBS: OnceLock<GameLibs> = OnceLock::new();
static FATAL: OnceLock<fn(&str) -> !> = OnceLock::new();

/// `pow` and the D3DX transforms, from the modules the game loaded.
struct GameLibs {
    pow: usize,
    transform_coord: unsafe extern "system" fn(*mut V3, *const V3, *const f32) -> *mut V3,
    transform_normal: unsafe extern "system" fn(*mut V3, *const V3, *const f32) -> *mut V3,
}

impl Libs for GameLibs {
    fn pow(&self, x: f64, y: f64) -> f64 {
        let r: f64;
        // `__libm_sse2_pow` takes and returns doubles in XMM0/XMM1.
        unsafe { core::arch::asm!("call {f}", f = in(reg) self.pow, inout("xmm0") x => r, in("xmm1") y, clobber_abi("C")) };
        r
    }
    fn transform_coord(&self, v: V3, m: usize) -> V3 {
        let mut out = [0.0f32; 3];
        unsafe { (self.transform_coord)(&mut out, &v, m as *const f32) };
        out
    }
    fn transform_normal(&self, v: V3, m: usize) -> V3 {
        let mut out = [0.0f32; 3];
        unsafe { (self.transform_normal)(&mut out, &v, m as *const f32) };
        out
    }
}

fn export(module: &str, name: &str) -> Result<usize, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    let m = std::ffi::CString::new(module).expect("no NUL");
    let n = std::ffi::CString::new(name).expect("no NUL");
    let h = unsafe { GetModuleHandleA(m.as_ptr().cast()) };
    if h.is_null() {
        return Err(format!("{module} is not loaded in the game"));
    }
    match unsafe { GetProcAddress(h, n.as_ptr().cast()) } {
        Some(f) => Ok(f as usize),
        None => Err(format!("{module} has no export {name}")),
    }
}

/// Find the game's `pow` and D3DX transforms; call before the detour is attached.
pub fn init(on_fatal: fn(&str) -> !) -> Result<(), String> {
    let pow = export("MSVCR80.dll", "__libm_sse2_pow")?;
    let tc = export("d3dx9_36.dll", "D3DXVec3TransformCoord")?;
    let tn = export("d3dx9_36.dll", "D3DXVec3TransformNormal")?;
    let libs = GameLibs { pow, transform_coord: unsafe { core::mem::transmute(tc) }, transform_normal: unsafe { core::mem::transmute(tn) } };
    if LIBS.set(libs).is_err() || FATAL.set(on_fatal).is_err() {
        return Err("the FX step port was initialised twice".into());
    }
    Ok(())
}

/// The detour of the game's step.
#[unsafe(naked)]
pub unsafe extern "C" fn detour() {
    core::arch::naked_asm!(
        "push ecx",
        // The five stack words, past the return address and the saved ECX.
        "lea eax, [esp+8]",
        "push ecx",
        "push eax",
        "call {entry}",
        "add esp, 8",
        "pop ecx",
        "test eax, eax",
        "jz 2f",
        "ret",
        "2:",
        "jmp dword ptr [{original}]",
        entry = sym entry,
        original = sym ORIGINAL,
    );
}

/// Call a step `f` (the game's, through its trampoline) with its own convention.
#[unsafe(naked)]
unsafe extern "C" fn call_step(f: usize, scratch: usize, particle: usize, instance: usize, def: usize, dt: u32, curves: usize) {
    core::arch::naked_asm!(
        "mov eax, dword ptr [esp+4]",
        "mov ecx, dword ptr [esp+8]",
        "push dword ptr [esp+28]",
        "push dword ptr [esp+28]",
        "push dword ptr [esp+28]",
        "push dword ptr [esp+28]",
        "push dword ptr [esp+28]",
        "call eax",
        "add esp, 20",
        "ret",
    );
}

fn x87_cw() -> u16 {
    crate::shadow::x87_words().1
}

fn set_cw(cw: u16) {
    unsafe { core::arch::asm!("fldcw word ptr [{c}]", c = in(reg) &cw, options(nostack)) };
}

fn thread_id() -> u32 {
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// A copy of the particle and of its scratch entry, placed so the step's `scratch + idx·0x20` lands on it.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Snap {
    particle: [u8; 0x30],
    entry: [u8; 0x20],
}

impl Snap {
    unsafe fn of(a: &Args) -> Snap {
        let idx = usize::from(unsafe { (a.particle.wrapping_add(fx_step::p::INDEX) as *const u16).read_unaligned() });
        let mut c = Snap { particle: [0; 0x30], entry: [0; 0x20] };
        unsafe {
            core::ptr::copy_nonoverlapping(a.particle as *const u8, c.particle.as_mut_ptr(), 0x30);
            core::ptr::copy_nonoverlapping(a.scratch.wrapping_add(idx * fx_step::SCRATCH_ENTRY) as *const u8, c.entry.as_mut_ptr(), 0x20);
        }
        c
    }
    /// `args` with the particle and the scratch redirected into this copy.
    fn args(&mut self, a: &Args) -> Args {
        let idx = usize::from(u16::from_le_bytes([self.particle[fx_step::p::INDEX], self.particle[fx_step::p::INDEX + 1]]));
        Args { scratch: (self.entry.as_mut_ptr() as usize).wrapping_sub(idx * fx_step::SCRATCH_ENTRY), particle: self.particle.as_mut_ptr() as usize, ..*a }
    }
    unsafe fn commit(&self, a: &Args) {
        let idx = usize::from(u16::from_le_bytes([self.particle[fx_step::p::INDEX], self.particle[fx_step::p::INDEX + 1]]));
        unsafe {
            core::ptr::copy_nonoverlapping(self.particle.as_ptr(), a.particle as *mut u8, 0x30);
            core::ptr::copy_nonoverlapping(self.entry.as_ptr(), a.scratch.wrapping_add(idx * fx_step::SCRATCH_ENTRY) as *mut u8, 0x20);
        }
    }
    fn same(&self, o: &Snap) -> bool {
        self.particle == o.particle && self.entry[..0x19] == o.entry[..0x19]
    }
}

fn fatal(msg: &str) -> ! {
    (FATAL.get().expect("set by init"))(msg)
}

unsafe fn run_port(single: bool, a: Args, signature: &mut u32) {
    let libs = LIBS.get().expect("set by init");
    let r = if single { unsafe { fx_step::step::<f32, _>(a, libs, signature) } } else { unsafe { fx_step::step::<f64, _>(a, libs, signature) } };
    if let Err(e) = r {
        fatal(&format!("FX step port: {e}"));
    }
}

unsafe fn run_game(a: &Args, c: &mut Snap) {
    let r = c.args(a);
    unsafe { call_step(ORIGINAL.load(Ordering::Acquire), r.scratch, r.particle, r.instance, r.def, r.dt.to_bits(), r.curves) };
}

fn describe(what: &str, a: &Args, input: &Snap, game: &Snap, port: &Snap, signature: u32) -> String {
    format!(
        "FX step port differs from the game's step ({what}, path {signature:#05x}): particle {:#x} instance {:#x} def {:#x} dt {:?} ({:#010x}); \
         input {:02x?} entry {:02x?}; game {:02x?} entry {:02x?}; port {:02x?} entry {:02x?}",
        a.particle,
        a.instance,
        a.def,
        a.dt,
        a.dt.to_bits(),
        input.particle,
        &input.entry[..0x19],
        game.particle,
        &game.entry[..0x19],
        port.particle,
        &port.entry[..0x19]
    )
}

/// Check one call: the port on a copy against the game's step on two copies; returns the port's copy.
unsafe fn check(single: bool, a: &Args, input: &Snap, signature: u32) -> Snap {
    let mut port = *input;
    let mut s = 0;
    unsafe { run_port(single, port.args(a), &mut s) };
    let (mut g1, mut g2) = (*input, *input);
    unsafe {
        run_game(a, &mut g1);
        run_game(a, &mut g2);
    }
    CHECKED.fetch_add(1, Ordering::Relaxed);
    if !g1.same(&g2) {
        SAMPLER_NOISE.fetch_add(1, Ordering::Relaxed);
    } else if !g1.same(&port) {
        fatal(&describe(if single { "24-bit" } else { "53-bit" }, a, input, &g1, &port, signature));
    }
    port
}

/// The detour's body: `1` when the port ran, `0` to run the game's step.
unsafe extern "C" fn entry(words: *const u32, scratch: usize) -> u32 {
    let cw = x87_cw();
    let mxcsr = crate::fpu::mxcsr();
    crate::fpu::note("FxStep");
    let Some(single) = fx_step::port_for(cw, mxcsr) else {
        GAME_CALLS.fetch_add(1, Ordering::Relaxed);
        GAME_CW.store(u32::from(cw), Ordering::Relaxed);
        GAME_MXCSR.store(mxcsr, Ordering::Relaxed);
        GAME_THREAD.store(thread_id(), Ordering::Relaxed);
        return 0;
    };
    let w = unsafe { core::slice::from_raw_parts(words, 5) };
    let a = Args { scratch, particle: w[0] as usize, instance: w[1] as usize, def: w[2] as usize, dt: f32::from_bits(w[3]), curves: w[4] as usize };
    PORT_CALLS.fetch_add(1, Ordering::Relaxed);

    // The port on a copy first: its path decides whether this call is checked.
    let input = unsafe { Snap::of(&a) };
    let mut port = input;
    let mut signature = 0;
    unsafe { run_port(single, port.args(&a), &mut signature) };
    if single {
        signature |= sig::SINGLE;
    }
    let n = CHECKS[signature as usize & (sig::COUNT - 1)].fetch_add(1, Ordering::Relaxed);
    if n < QUOTA {
        if n == 0 {
            NEW_PATHS.lock().unwrap_or_else(|p| p.into_inner()).push(signature);
        }
        port = unsafe { check(single, &a, &input, signature) };
        if !single {
            // The 24-bit port against the game's step at 24-bit precision, on this thread for these calls.
            set_cw(cw & !0x0300);
            unsafe { check(true, &a, &input, signature | sig::SINGLE) };
            set_cw(cw);
        }
    }
    unsafe { port.commit(&a) };
    1
}

/// Paths seen for the first time since the last call.
pub fn take_new_paths() -> Vec<u32> {
    std::mem::take(&mut *NEW_PATHS.lock().unwrap_or_else(|p| p.into_inner()))
}

/// A log line for the last call handed to the game's step, when its thread or modes differ from `seen`
/// (updated). The three values are written one by one, so a reader racing two callers can mix them.
pub fn game_call_line(seen: &mut (u32, u32, u32)) -> Option<String> {
    let now = (
        GAME_THREAD.load(Ordering::Relaxed),
        GAME_CW.load(Ordering::Relaxed),
        GAME_MXCSR.load(Ordering::Relaxed) & !crate::fpu::MXCSR_FLAGS,
    );
    if now.0 == 0 || now == *seen {
        return None;
    }
    *seen = now;
    let cw = now.1 as u16;
    Some(format!(
        "[*] mercs2_profiler: FX step runs the game's step for thread {}: x87 cw {cw:#06x} ({}, rounding {}), MXCSR {:#010x} (rounding {}, DAZ {}, FTZ {})",
        now.0,
        crate::fpu::precision(cw),
        crate::fpu::rounding(u32::from(cw >> 10)),
        now.2,
        crate::fpu::rounding(now.2 >> 13),
        (now.2 >> 6) & 1,
        (now.2 >> 15) & 1
    ))
}
