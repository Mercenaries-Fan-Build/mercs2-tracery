//! Targeted hit capture: which of a list of exe functions run, how often per game frame, and with what
//! registers and stack arguments on their first calls.
//!
//! The capture is the ASI's other mode. When `mercs2_hits.txt` lies beside the ASI at start-up, the ASI
//! does only this: no ini, no Tracy, no sampler, no job workers, no FX or x87 detours, no overlay; the game
//! runs as it would without the profiler but for one MinHook detour per listed function. The list is one
//! function per line, `0x<va> [name]`; `#` starts a comment; at most [`MAX`] functions, no address twice.
//! The addresses are v1.0's (the decomp's): start-up refuses an exe whose RunFrame is not at `0x00630EF0`.
//!
//! Each detour is a thunk ([`thunk`]) that saves every register, the flags and the x87/SSE state, calls
//! [`record`] with the function's index and the saved registers, restores them and jumps to MinHook's
//! trampoline: the function runs with exactly the registers and stack it was called with (the agent the
//! AI's actions get in EAX included).
//!
//! A hit is counted in the bucket of the game's frame counter (`i32` at `0x011765BC`, the `frame` column of
//! the rig's `frames.tsv`), so a capture joins the rig's clock by frame number. A writer thread appends,
//! every half second, the buckets of the frames before the current one to `mercs2_hits_frames.tsv`
//! (`frame`, `va`, `calls`) and the first [`FIRST_CALLS`] calls of each function to `mercs2_hits_calls.tsv`
//! (`frame`, `va`, `caller`, `eax`, `ecx`, `edx`, `arg0`..`arg3`). Both files are truncated at start-up.

use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const LIST: &str = "mercs2_hits.txt";
pub const FRAMES: &str = "mercs2_hits_frames.tsv";
pub const CALLS: &str = "mercs2_hits_calls.tsv";
pub const FRAMES_HEADER: &str = "frame\tva\tcalls\n";
pub const CALLS_HEADER: &str = "frame\tva\tcaller\teax\tecx\tedx\targ0\targ1\targ2\targ3\n";
/// The most functions one capture hooks.
pub const MAX: usize = 512;
/// The calls of each function whose registers are written.
pub const FIRST_CALLS: u32 = 32;
/// v1.0's frame counter (`frames.tsv`'s `frame`, scene.py's clock list).
pub const FRAME_COUNTER: u32 = 0x0117_65BC;
/// v1.0's RunFrame: the build check.
pub const RUN_FRAME_V10: u32 = 0x0063_0EF0;
/// The thunk's size in bytes.
pub const THUNK_LEN: usize = 48;

/// The functions of a list file, in order: (va, name).
pub fn parse_list(text: &str) -> Result<Vec<(u32, String)>, String> {
    let mut out: Vec<(u32, String)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (va, name) = line.split_once(char::is_whitespace).map_or((line, ""), |(a, b)| (a, b.trim()));
        let hex = va.strip_prefix("0x").or_else(|| va.strip_prefix("0X")).ok_or_else(|| format!("{LIST} line {}: {va:?} is not 0x<hex>", n + 1))?;
        let va = u32::from_str_radix(hex, 16).map_err(|e| format!("{LIST} line {}: {va:?}: {e}", n + 1))?;
        if let Some(p) = out.iter().position(|(a, _)| *a == va) {
            return Err(format!("{LIST} line {}: 0x{va:08X} is listed twice (entry {})", n + 1, p + 1));
        }
        out.push((va, name.to_string()));
    }
    if out.is_empty() {
        return Err(format!("{LIST} lists no function"));
    }
    if out.len() > MAX {
        return Err(format!("{LIST} lists {} functions; at most {MAX}", out.len()));
    }
    Ok(out)
}

/// The thunk at `at` for function `index`: `pushad; pushfd; mov ebx, esp; sub esp, 0x200; and esp, -16;
/// fxsave [esp]; push ebx; push index; call record; add esp, 8; fxrstor [esp]; mov esp, ebx; popfd; popad;
/// jmp [orig]`, where `orig` holds MinHook's trampoline. `record` keeps EBX (cdecl), so EBX carries the saved
/// registers' address across the call.
pub fn thunk(at: u32, index: u32, record: u32, orig: u32) -> [u8; THUNK_LEN] {
    let mut t = [0xCCu8; THUNK_LEN];
    t[0] = 0x60; // pushad
    t[1] = 0x9C; // pushfd
    t[2..4].copy_from_slice(&[0x89, 0xE3]); // mov ebx, esp
    t[4..10].copy_from_slice(&[0x81, 0xEC, 0x00, 0x02, 0x00, 0x00]); // sub esp, 0x200
    t[10..13].copy_from_slice(&[0x83, 0xE4, 0xF0]); // and esp, -16
    t[13..17].copy_from_slice(&[0x0F, 0xAE, 0x04, 0x24]); // fxsave [esp]
    t[17] = 0x53; // push ebx
    t[18] = 0x68; // push imm32
    t[19..23].copy_from_slice(&index.to_le_bytes());
    t[23] = 0xE8; // call rel32
    t[24..28].copy_from_slice(&record.wrapping_sub(at + 28).to_le_bytes());
    t[28..31].copy_from_slice(&[0x83, 0xC4, 0x08]); // add esp, 8
    t[31..35].copy_from_slice(&[0x0F, 0xAE, 0x0C, 0x24]); // fxrstor [esp]
    t[35..37].copy_from_slice(&[0x89, 0xDC]); // mov esp, ebx
    t[37] = 0x9D; // popfd
    t[38] = 0x61; // popad
    t[39..41].copy_from_slice(&[0xFF, 0x25]); // jmp dword ptr [orig]
    t[41..45].copy_from_slice(&orig.to_le_bytes());
    t
}

/// What `pushfd` after `pushad` leaves, from the lowest address: flags, EDI, ESI, EBP, ESP (as it was at
/// the call: it points at the return address), EBX, EDX, ECX, EAX.
pub struct Saved {
    pub eax: u32,
    pub ecx: u32,
    pub edx: u32,
    /// The return address and the first four stack words above it.
    pub stack: [u32; 5],
}

/// The counts and first calls not yet written.
#[derive(Default)]
pub struct State {
    pub vas: Vec<u32>,
    frames: BTreeMap<(i32, u32), u32>,
    calls_seen: Vec<u32>,
    calls: String,
}

impl State {
    pub fn new(vas: Vec<u32>) -> State {
        let n = vas.len();
        State { vas, frames: BTreeMap::new(), calls_seen: vec![0; n], calls: String::new() }
    }

    pub fn hit(&mut self, index: usize, frame: i32, s: &Saved) {
        let Some(&va) = self.vas.get(index) else { return };
        *self.frames.entry((frame, va)).or_default() += 1;
        if self.calls_seen[index] < FIRST_CALLS {
            self.calls_seen[index] += 1;
            let k = s.stack;
            let _ = writeln!(
                self.calls,
                "{frame}\t0x{va:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}\t0x{:08X}",
                k[0], s.eax, s.ecx, s.edx, k[1], k[2], k[3], k[4]
            );
        }
    }

    /// The rows of every frame before `current` (whose counts are final), and the calls recorded; both
    /// leave the state.
    pub fn drain(&mut self, current: i32) -> (String, String) {
        let keep = self.frames.split_off(&(current, 0));
        let done = std::mem::replace(&mut self.frames, keep);
        let mut rows = String::new();
        for ((f, va), n) in done {
            let _ = writeln!(rows, "{f}\t0x{va:08X}\t{n}");
        }
        (rows, std::mem::take(&mut self.calls))
    }
}

#[cfg(all(windows, target_arch = "x86"))]
pub mod os {
    //! The thunks, the hooks and the writer thread.
    use super::*;
    use mercs2_formats::mod_runtime as rt;
    use std::io::Write;
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
        VirtualAlloc, VirtualQuery,
    };

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();

    fn frame() -> i32 {
        unsafe { core::ptr::read_volatile(FRAME_COUNTER as *const i32) }
    }

    /// Called by every thunk with its function's index and the saved registers (see [`Saved`]).
    unsafe extern "C" fn record(index: u32, saved: *const u32) {
        let r = unsafe { core::slice::from_raw_parts(saved, 9) };
        let esp = r[4] as *const u32;
        let stack = unsafe { [*esp, *esp.add(1), *esp.add(2), *esp.add(3), *esp.add(4)] };
        let s = Saved { eax: r[8], ecx: r[7], edx: r[6], stack };
        if let Some(m) = STATE.get() {
            let mut st = m.lock().unwrap_or_else(|e| e.into_inner());
            st.hit(index as usize, frame(), &s);
        }
    }

    fn executable(va: u32) -> bool {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { core::mem::zeroed() };
        let n = unsafe { VirtualQuery(va as *const _, &mut mbi, core::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        n != 0 && mbi.State == MEM_COMMIT && [PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY].contains(&(mbi.Protect & 0xFF))
    }

    fn append(path: &Path, text: &str) -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new().append(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        f.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Hook every listed function and start the writer; `log` writes one line of the ASI's log, `fatal`
    /// ends the process with a reason (a writer that cannot write ends the capture).
    pub fn start(dir: &Path, list: Vec<(u32, String)>, log: fn(&str), fatal: fn(&str) -> !) -> Result<(), String> {
        for (va, name) in &list {
            if !executable(*va) {
                return Err(format!("{LIST}: 0x{va:08X} {name} is not in executable memory"));
            }
        }
        let frames = dir.join(FRAMES);
        let calls = dir.join(CALLS);
        std::fs::write(&frames, FRAMES_HEADER).map_err(|e| format!("{}: {e}", frames.display()))?;
        std::fs::write(&calls, CALLS_HEADER).map_err(|e| format!("{}: {e}", calls.display()))?;
        if STATE.set(Mutex::new(State::new(list.iter().map(|(v, _)| *v).collect()))).is_err() {
            return Err("the hit capture started twice".into());
        }
        let origs: &'static [AtomicUsize] = Box::leak((0..list.len()).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>().into_boxed_slice());
        let code = unsafe { VirtualAlloc(core::ptr::null(), list.len() * THUNK_LEN, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as *mut u8;
        if code.is_null() {
            return Err(format!("VirtualAlloc for {} thunks failed: {}", list.len(), std::io::Error::last_os_error()));
        }
        for (i, (va, name)) in list.iter().enumerate() {
            let at = unsafe { code.add(i * THUNK_LEN) };
            let t = thunk(at as u32, i as u32, record as *const () as usize as u32, origs[i].as_ptr() as u32);
            unsafe { core::ptr::copy_nonoverlapping(t.as_ptr(), at, THUNK_LEN) };
            unsafe { rt::hook_attach(*va as *mut _, at.cast(), Some(&origs[i]), name)? };
            log(&format!("[*] mercs2_profiler: hits: 0x{va:08X} {name} hooked"));
        }
        std::thread::Builder::new()
            .name("mercs2_profiler hits".into())
            .spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let (rows, first) = {
                    let mut st = STATE.get().expect("set above").lock().unwrap_or_else(|e| e.into_inner());
                    st.drain(frame())
                };
                if let Err(e) = append(&frames, &rows).and_then(|_| append(&calls, &first)) {
                    fatal(&format!("hits: writing the capture: {e}"));
                }
            })
            .map_err(|e| format!("could not start the hits writer: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_parse_and_refuse() {
        let l = parse_list("# heli\n0x00630EF0 RunFrame\n0x548fc0 HeliIdle  # +0x20\n\n0x0054AEB0\n").unwrap();
        assert_eq!(l, vec![(0x630EF0, "RunFrame".into()), (0x548FC0, "HeliIdle".into()), (0x54AEB0, String::new())]);
        assert!(parse_list("0x1 a\n0x1 b\n").unwrap_err().contains("twice"));
        assert!(parse_list("548fc0\n").unwrap_err().contains("not 0x<hex>"));
        assert!(parse_list("# none\n").unwrap_err().contains("no function"));
    }

    #[test]
    fn thunk_bytes() {
        let t = thunk(0x1000, 7, 0x2000, 0x3000);
        assert_eq!(
            t[..45],
            [
                0x60, 0x9C, 0x89, 0xE3, 0x81, 0xEC, 0x00, 0x02, 0x00, 0x00, 0x83, 0xE4, 0xF0, 0x0F, 0xAE, 0x04, 0x24, 0x53,
                0x68, 7, 0, 0, 0, 0xE8, 0xE4, 0x0F, 0, 0, 0x83, 0xC4, 0x08, 0x0F, 0xAE, 0x0C, 0x24, 0x89, 0xDC, 0x9D, 0x61,
                0xFF, 0x25, 0, 0x30, 0, 0,
            ]
        );
        assert!(t[45..].iter().all(|&b| b == 0xCC));
        // call rel32 lands on record: 0x1000 + 28 + 0xFE4 = 0x2000.
        assert_eq!(0x1000u32 + 28 + u32::from_le_bytes([0xE4, 0x0F, 0, 0]), 0x2000);
    }

    #[test]
    fn frames_drain_when_final_and_calls_stop_at_the_cap() {
        let mut s = State::new(vec![0x630EF0, 0x54AEB0]);
        let saved = Saved { eax: 0xA, ecx: 0xC, edx: 0xD, stack: [0x500000, 1, 2, 3, 4] };
        s.hit(0, 10, &saved);
        s.hit(1, 10, &saved);
        s.hit(1, 10, &saved);
        s.hit(0, 11, &saved);
        let (rows, calls) = s.drain(11);
        assert_eq!(rows, "10\t0x0054AEB0\t2\n10\t0x00630EF0\t1\n");
        assert_eq!(calls.lines().count(), 4);
        assert!(calls.starts_with("10\t0x00630EF0\t0x00500000\t0x0000000A\t0x0000000C\t0x0000000D\t0x00000001"));
        let (rows, calls) = s.drain(12);
        assert_eq!((rows.as_str(), calls.as_str()), ("11\t0x00630EF0\t1\n", ""));
        for _ in 0..FIRST_CALLS + 5 {
            s.hit(1, 12, &saved);
        }
        let (_, calls) = s.drain(13);
        assert_eq!(calls.lines().count() as u32, FIRST_CALLS - 2);
    }
}
