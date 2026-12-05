//! A port of the FX physics per-particle step (`mercs2_formats::profiler_sites::Site::FxStep`,
//! `FUN_00876840` in v1.0), working in place on the game's own records. `docs/fx_step.md` is the
//! specification; section numbers below refer to it.
//!
//! The step keeps some intermediates on the x87 stack unrounded, at the calling thread's precision, and
//! rounds others to `f32` where it stores them. [`Ext`] is the type of the unrounded values: `f64` matches
//! 53-bit precision and `f32` matches 24-bit, both rounding to nearest, for every magnitude this code can
//! reach (no intermediate leaves `f32` range). Everything the game computes with SSE (the vec3 helpers) is
//! `f32` in both. `pow` and the D3DX transforms are the game's own functions ([`Libs`]).
//!
//! The step writes, in order: the instance's alive flag in the per-CPU scratch, `age01`, the velocity,
//! the age, the flipbook frame, the position, then the scratch's per-axis maximum and minimum.

use core::ops::{Add, Div, Mul, Sub};

/// The type of the values the step keeps on the x87 stack unrounded.
pub trait Ext: Copy + PartialOrd + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Div<Output = Self> {
    /// A float loaded onto the stack (`fld dword`): exact.
    fn of(x: f32) -> Self;
    /// A constant the step loads (`fld qword` or `fld dword`); every one is exact in `f32`.
    fn k(x: f64) -> Self;
    /// A store to a float (`fstp dword`), rounding to nearest.
    fn round(self) -> f32;
    fn sqrt(self) -> Self;
    /// A store to a double (`fstp qword`), as `__ftol2_sse` does before it truncates.
    fn to_f64(self) -> f64;
}

/// Take one of a path's checks: `Some(n)` for its `n`th (from 0) while fewer than `quota` were taken, then
/// `None` for good.
pub fn take_check(counter: &core::sync::atomic::AtomicU16, quota: u16) -> Option<u16> {
    use core::sync::atomic::Ordering::Relaxed;
    counter.fetch_update(Relaxed, Relaxed, |n| (n < quota).then_some(n + 1)).ok()
}

/// Which port a thread's modes allow: `Some(false)` the `f64` port (x87 53-bit), `Some(true)` the `f32` port
/// (x87 24-bit); both need the x87 and MXCSR rounding to nearest and MXCSR's DAZ and FTZ clear. `None` runs
/// the game's step.
pub fn port_for(cw: u16, mxcsr: u32) -> Option<bool> {
    // MXCSR: rounding bits 13..14, DAZ bit 6, FTZ bit 15. x87: rounding bits 10..11, precision 8..9.
    if mxcsr & 0xe040 != 0 || cw & 0x0c00 != 0 {
        return None;
    }
    match (cw >> 8) & 3 {
        2 => Some(false),
        0 => Some(true),
        _ => None,
    }
}

impl Ext for f64 {
    #[inline(always)]
    fn of(x: f32) -> Self {
        f64::from(x)
    }
    #[inline(always)]
    fn k(x: f64) -> Self {
        x
    }
    #[inline(always)]
    fn round(self) -> f32 {
        self as f32
    }
    #[inline(always)]
    fn sqrt(self) -> Self {
        f64::sqrt(self)
    }
    #[inline(always)]
    fn to_f64(self) -> f64 {
        self
    }
}

impl Ext for f32 {
    #[inline(always)]
    fn of(x: f32) -> Self {
        x
    }
    #[inline(always)]
    fn k(x: f64) -> Self {
        x as f32
    }
    #[inline(always)]
    fn round(self) -> f32 {
        self
    }
    #[inline(always)]
    fn sqrt(self) -> Self {
        f32::sqrt(self)
    }
    #[inline(always)]
    fn to_f64(self) -> f64 {
        f64::from(self)
    }
}

/// The game functions the step calls that are not plain arithmetic.
pub trait Libs {
    /// `__libm_sse2_pow`, which `FUN_00466000` calls on the two floats widened to doubles.
    fn pow(&self, x: f64, y: f64) -> f64;
    /// `D3DXVec3TransformCoord(out, v, m)`.
    fn transform_coord(&self, v: V3, m: usize) -> V3;
    /// `D3DXVec3TransformNormal(out, v, m)`.
    fn transform_normal(&self, v: V3, m: usize) -> V3;
}

pub type V3 = [f32; 3];

/// The step's arguments (§1): `ECX` and the five stack words.
#[derive(Clone, Copy, Debug)]
pub struct Args {
    pub scratch: usize,
    pub particle: usize,
    pub instance: usize,
    pub def: usize,
    pub dt: f32,
    pub curves: usize,
}

/// Particle record offsets (§2.1).
pub mod p {
    pub const POS: usize = 0x00;
    pub const VEL: usize = 0x0c;
    pub const AGE: usize = 0x18;
    pub const AGE01: usize = 0x1c;
    pub const RANDOM: usize = 0x20;
    pub const FRAME: usize = 0x21;
    pub const LIFE: usize = 0x24;
    pub const INDEX: usize = 0x28;
}

/// The six factor attributes of the emitter definition (§2.2), each `{value f32, curve u32, flags u8, var f32}`.
pub mod attr {
    pub const MASS: usize = 0x160;
    pub const ATTRACTOR: usize = 0x174;
    pub const VORTEX: usize = 0x188;
    pub const DRAG: usize = 0x19c;
    pub const WIND: usize = 0x1b0;
    pub const GRAVITY: usize = 0x1c4;
    pub const WRAP: usize = 0x204;
}

/// The instance (§2.3) and its force records (§2.4).
pub mod inst {
    pub const COUNTS: usize = 0x804;
    pub const FORCES: usize = 0x20;
    pub const FORCE_STRIDE: usize = 0xc0;
    pub const BLASTS: usize = 0x620;
    pub const BLAST_STRIDE: usize = 0x14;
    pub const M00: usize = 0x00;
    pub const M40: usize = 0x40;
    pub const ORIGIN: usize = 0x80;
    pub const DIR: usize = 0x8c;
    pub const TYPE: usize = 0xa4;
    pub const AMPL: usize = 0xa8;
    pub const RANGE: usize = 0xac;
    pub const DECAY: usize = 0xb0;
    pub const RADIAL: usize = 0xb4;
    pub const LOCAL: usize = 0xb8;
}

/// The per-CPU scratch entry of an instance index (§4): `{min xyz, max xyz, alive u8 at +0x18}`.
pub const SCRATCH_ENTRY: usize = 0x20;
pub const SCRATCH_ALIVE: usize = 0x18;
/// The linear curves' time scale (`[0x00D2D898]`) and the gravity direction's y (`[0x00DFDB5C]`): `.data`
/// values with no store in `.text` (§2.6).
const CURVE_TIME_SCALE: f32 = 60.0;
const GRAVITY_Y: f32 = -1.0;

/// Which branches a step ran, for the verifier's per-path quota. One bit per force type that ran, then
/// local attractor, local vortex, blasts, linear curve, resampled curve.
pub mod sig {
    pub const LOCAL_ATTRACTOR: u32 = 1 << 5;
    pub const LOCAL_VORTEX: u32 = 1 << 6;
    pub const BLASTS: u32 = 1 << 7;
    pub const LINEAR_CURVE: u32 = 1 << 8;
    pub const RESAMPLED_CURVE: u32 = 1 << 9;
    /// Set by the caller for the 24-bit path.
    pub const SINGLE: u32 = 1 << 10;
    /// Distinct signatures.
    pub const COUNT: usize = 1 << 11;
}

#[inline(always)]
unsafe fn rf(a: usize) -> f32 {
    unsafe { (a as *const f32).read_unaligned() }
}
#[inline(always)]
unsafe fn ru32(a: usize) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}
#[inline(always)]
unsafe fn ri32(a: usize) -> i32 {
    unsafe { (a as *const i32).read_unaligned() }
}
/// A pointer field: 4 bytes in the game; the platform's width, so the host tests can build records.
const PTR: usize = core::mem::size_of::<usize>();
#[inline(always)]
unsafe fn rp(a: usize) -> usize {
    unsafe { (a as *const usize).read_unaligned() }
}
#[inline(always)]
unsafe fn ru8(a: usize) -> u8 {
    unsafe { (a as *const u8).read() }
}
#[inline(always)]
unsafe fn rv3(a: usize) -> V3 {
    unsafe { [rf(a), rf(a + 4), rf(a + 8)] }
}
#[inline(always)]
unsafe fn wf(a: usize, v: f32) {
    unsafe { (a as *mut f32).write_unaligned(v) }
}

/// `x87 fld; fstp` of a float: a signaling NaN comes out quieted (`FUN_00401780`).
#[inline(always)]
fn x87_copy(x: f32) -> f32 {
    let b = x.to_bits();
    if b & 0x7fff_ffff > 0x7f80_0000 { f32::from_bits(b | 0x0040_0000) } else { x }
}

#[inline(always)]
fn scale3(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline(always)]
fn add3(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline(always)]
fn sub3(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
/// `FUN_00401540(out, a, b)`: `b × a`.
#[inline(always)]
fn cross(a: V3, b: V3) -> V3 {
    [a[2] * b[1] - a[1] * b[2], a[0] * b[2] - b[0] * a[2], b[0] * a[1] - a[0] * b[1]]
}
/// `FUN_004016E0`: the sum of squares in `f32`, the root on the x87 stack.
#[inline(always)]
fn len3<E: Ext>(v: V3) -> E {
    E::of(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}
/// `FUN_00401630`: zero for a zero length (ordered), else `v · (1 / fl(len))`.
#[inline(always)]
fn normalize<E: Ext>(v: V3) -> V3 {
    let l = len3::<E>(v).round();
    if l == 0.0 { [0.0; 3] } else { scale3(v, 1.0 / l) }
}

/// `cvttsd2si`: truncation toward zero; NaN or out of range gives `0x80000000`.
#[inline(always)]
fn cvttsd2si(x: f64) -> i32 {
    if x.is_nan() || x >= 2147483648.0 || x <= -2147483649.0 { i32::MIN } else { x as i32 }
}

/// A factor attribute's value for this particle (§3.2): `fl(fl(var · U) + base)`.
#[inline(always)]
unsafe fn factor<E: Ext>(def: usize, at: usize, a01: f32, u: E, curves: usize, signature: &mut u32) -> f32 {
    let value = unsafe { rf(def + at) };
    let flags = unsafe { ru8(def + at + 8) };
    let var = unsafe { rf(def + at + 0xc) };
    let base = if flags & 4 == 0 {
        value
    } else {
        let curve = unsafe { ru32(def + at + 4) } as usize;
        let hdr = unsafe { rp(curves) }.wrapping_add(curve.wrapping_mul(16));
        let pool = unsafe { rp(curves + PTR) };
        let start = unsafe { ri32(hdr + 4) };
        if flags & 2 != 0 {
            *signature |= sig::RESAMPLED_CURVE;
            let i = cvttsd2si((E::of(a01) * E::k(-99.0)).to_f64());
            // `[pool + 4·(start − i)]`, the offset in 32-bit arithmetic.
            let off = (start.wrapping_sub(i) as u32).wrapping_mul(4);
            unsafe { rf(pool.wrapping_add(off as usize)) }
        } else {
            *signature |= sig::LINEAR_CURVE;
            let x = (E::of(a01) * E::of(CURVE_TIME_SCALE)).round();
            let k = unsafe { ri32(hdr) } / 2;
            let keys = pool.wrapping_add((start as u32).wrapping_mul(4) as usize);
            if k <= 0 {
                0.0
            } else if k == 1 {
                unsafe { rf(keys + 4) }
            } else {
                let (mut pt, mut pv) = (0.0f32, unsafe { rf(keys + 4) });
                let mut out = None;
                for i in 0..k as usize {
                    let (t, v) = unsafe { (rf(keys + 8 * i), rf(keys + 8 * i + 4)) };
                    if x < t {
                        out = Some((E::of(pv) + ((E::of(x) - E::of(pt)) * (E::of(v) - E::of(pv))) / (E::of(t) - E::of(pt))).round());
                        break;
                    }
                    pt = t;
                    pv = v;
                }
                out.unwrap_or(pv)
            }
        }
    };
    (E::of((E::of(var) * u).round()) + E::of(base)).round()
}

/// The falloff `pow` of an attractor or local vortex (§3.3).
#[inline(always)]
fn falloff<E: Ext, L: Libs>(libs: &L, r: f32, range: f32, decay: f32) -> f32 {
    let t = (E::of(r) / E::of(range)).round();
    if 0.0 < decay || decay == 0.0 {
        (libs.pow(f64::from((E::k(1.0) - E::of(t)).round()), f64::from(decay))) as f32
    } else {
        // `fchs` then a store: exact.
        (libs.pow(f64::from(t), f64::from(-decay))) as f32
    }
}

/// Run one step. `Err` only where the game's code divides by zero (a flipbook wrap of 0), which would
/// fault in the game.
///
/// # Safety
/// Every address in `a`, and every address the records point at, must be readable and the particle and
/// scratch entry writable, as for the game's own step.
pub unsafe fn step<E: Ext, L: Libs>(a: Args, libs: &L, signature: &mut u32) -> Result<(), String> {
    let pt = a.particle;
    let dt = a.dt;
    let inc: i32 = if 0.0 < dt { 1 } else { 0 };
    let idx = unsafe { (pt.wrapping_add(p::INDEX) as *const u16).read_unaligned() } as usize;
    let entry = a.scratch.wrapping_add(idx * SCRATCH_ENTRY);
    unsafe { (entry.wrapping_add(SCRATCH_ALIVE) as *mut u8).write(1) };
    let (age, life) = unsafe { (rf(pt + p::AGE), rf(pt + p::LIFE)) };
    let a01 = (E::of(age) / E::of(life)).round();
    unsafe { wf(pt + p::AGE01, a01) };
    let counts = unsafe { ru32(a.instance + inst::COUNTS) };
    let n_forces = (counts & 0xf) as usize;
    let n_blasts = ((counts >> 4) & 0xf) as usize;

    let r = unsafe { ru8(pt + p::RANDOM) };
    let u = E::k(2.0) * (E::k(0.5) - E::of(f32::from(r)) / E::k(255.0));
    let pos = unsafe { rv3(pt + p::POS) };
    let vel = unsafe { rv3(pt + p::VEL) };
    let s_mass = unsafe { factor::<E>(a.def, attr::MASS, a01, u, a.curves, signature) };
    let s_wind = unsafe { factor::<E>(a.def, attr::WIND, a01, u, a.curves, signature) };

    let mut f: V3 = [0.0; 3];
    let mut c = 0.0f32;
    let mut wsum = 0.0f32;
    for i in 0..n_forces {
        let rec = a.instance + inst::FORCES + i * inst::FORCE_STRIDE;
        let ty = unsafe { ru32(rec + inst::TYPE) };
        if ty > 4 {
            continue;
        }
        *signature |= 1 << ty;
        let ampl = unsafe { rf(rec + inst::AMPL) };
        match ty {
            0 => {
                let dir = unsafe { rv3(rec + inst::DIR) };
                f = add3(f, scale3(dir, (E::of(ampl) * E::of(s_wind)).round()));
                wsum = (E::of(ampl).sqrt() + E::of(wsum)).round();
            }
            1 => {
                let g = unsafe { factor::<E>(a.def, attr::GRAVITY, a01, u, a.curves, signature) };
                let s = (E::of(g) * E::of(ampl)).round();
                f = add3(f, scale3(scale3([0.0, GRAVITY_Y, 0.0], s), s_mass));
            }
            2 => {
                let d = unsafe { factor::<E>(a.def, attr::DRAG, a01, u, a.curves, signature) };
                c = (E::of(d) * E::of(ampl) + E::of(c)).round();
            }
            3 => {
                let dv = sub3(pos, unsafe { rv3(rec + inst::ORIGIN) });
                let rr = len3::<E>(dv).round();
                let k = if unsafe { ru8(rec + inst::LOCAL) } != 0 {
                    *signature |= sig::LOCAL_ATTRACTOR;
                    let range = unsafe { rf(rec + inst::RANGE) };
                    if range < rr {
                        continue;
                    }
                    let fo = falloff::<E, L>(libs, rr, range, unsafe { rf(rec + inst::DECAY) });
                    let am = (E::of(fo) * E::of(ampl)).round();
                    let s = unsafe { factor::<E>(a.def, attr::ATTRACTOR, a01, u, a.curves, signature) };
                    ((E::of(s) * E::of(am)) / ((E::of(rr) * E::of(rr)) * E::of(rr) + E::k(1.0))).round()
                } else {
                    let s = unsafe { factor::<E>(a.def, attr::ATTRACTOR, a01, u, a.curves, signature) };
                    ((E::of(s) * E::of(ampl)) / (E::of(rr) * E::of(rr) + E::k(1.0))).round()
                };
                f = add3(f, scale3(dv, k));
            }
            _ => {
                let dv = sub3(pos, unsafe { rv3(rec + inst::ORIGIN) });
                let rr = len3::<E>(dv).round();
                let radial = unsafe { rf(rec + inst::RADIAL) };
                if unsafe { ru8(rec + inst::LOCAL) } != 0 {
                    *signature |= sig::LOCAL_VORTEX;
                    let range = unsafe { rf(rec + inst::RANGE) };
                    if range < rr {
                        continue;
                    }
                    let xl = libs.transform_coord(pos, rec + inst::M40);
                    let vl = libs.transform_normal(vel, rec + inst::M40);
                    let fo = falloff::<E, L>(libs, rr, range, unsafe { rf(rec + inst::DECAY) });
                    let am = (E::of(fo) * E::of(ampl)).round();
                    let w: V3 = [am, 0.0, 0.0];
                    let n = normalize::<E>([0.0, xl[1], xl[0]]);
                    let rv = scale3(n, (E::of(radial) * E::k(5.0)).round());
                    let g = libs.transform_normal(add3(cross(vl, w), rv), rec + inst::M00);
                    let s = unsafe { factor::<E>(a.def, attr::VORTEX, a01, u, a.curves, signature) };
                    f = add3(f, scale3(g, s));
                } else {
                    let s = unsafe { factor::<E>(a.def, attr::VORTEX, a01, u, a.curves, signature) };
                    let n = normalize::<E>(dv);
                    let q = add3(cross(vel, dv), scale3(n, radial));
                    let k = ((E::of(s) * E::of(ampl)) / ((E::of(rr) * E::of(rr)) * E::of(rr) + E::k(1.0))).round();
                    f = add3(f, scale3(q, k));
                }
            }
        }
    }

    for j in 0..n_blasts {
        *signature |= sig::BLASTS;
        let b = a.instance + inst::BLASTS + j * inst::BLAST_STRIDE;
        let dv = sub3(pos, unsafe { rv3(b) });
        let rr = len3::<E>(dv).round();
        let radius = unsafe { rf(b + 0xc) };
        if radius < rr {
            continue;
        }
        let q = (E::of(rr) / E::of(radius)).round();
        let m = (E::of(unsafe { rf(b + 0x10) }) * (E::k(1.0) - E::of(q))).round();
        let k = ((E::of(m) * E::of(s_wind)) / ((E::of(rr) * E::of(rr)) * E::of(rr) + E::k(1.0))).round();
        f = add3(f, scale3(dv, k));
    }

    if 0.0 < wsum {
        c = (E::of(wsum) * E::of(c)).round();
    }
    let speed = len3::<E>(vel).round();
    if E::of(s_mass) < (E::of(c) * E::of(dt)) * E::of(speed) {
        c = (E::of(s_mass) / (E::of(dt) * E::of(speed))).round();
    }
    f = sub3(f, scale3(scale3(vel, c), speed));
    let h = ((E::of(dt) / E::of(s_mass)) / ((E::of(c) * E::of(dt)) / E::of(s_mass) + E::k(1.0))).round();
    let v_new = add3(vel, scale3(f, h)).map(x87_copy);
    for (k, v) in v_new.iter().enumerate() {
        unsafe { wf(pt + p::VEL + 4 * k, *v) };
    }
    unsafe { wf(pt + p::AGE, (E::of(age) + E::of(dt)).round()) };
    let wrap = i32::from(unsafe { ru8(a.def + attr::WRAP) });
    if wrap == 0 {
        return Err(format!("the emitter definition {:#x} has a flipbook wrap of 0, which the game's step divides by", a.def));
    }
    let frame = i32::from(unsafe { ru8(pt + p::FRAME) });
    unsafe { (pt.wrapping_add(p::FRAME) as *mut u8).write(((frame + inc) % wrap) as u8) };
    // From the velocity as stored.
    let p_new = add3(pos, scale3(v_new, dt)).map(x87_copy);
    for (k, v) in p_new.iter().enumerate() {
        unsafe { wf(pt + p::POS + 4 * k, *v) };
    }
    for k in 0..3 {
        let max = entry + 0xc + 4 * k;
        if p_new[k] > unsafe { rf(max) } {
            unsafe { wf(max, p_new[k]) };
        }
    }
    for k in 0..3 {
        let min = entry + 4 * k;
        if unsafe { rf(min) } > p_new[k] {
            unsafe { wf(min, p_new[k]) };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `powf` in `f64`, and transforms that ignore the matrix.
    struct HostLibs;
    impl Libs for HostLibs {
        fn pow(&self, x: f64, y: f64) -> f64 {
            x.powf(y)
        }
        fn transform_coord(&self, v: V3, _m: usize) -> V3 {
            v
        }
        fn transform_normal(&self, v: V3, _m: usize) -> V3 {
            v
        }
    }

    /// The records one step reads and writes, in their own buffers.
    struct World {
        particle: Vec<u8>,
        def: Vec<u8>,
        instance: Vec<u8>,
        scratch: Vec<u8>,
        headers: Vec<u8>,
        pool: Vec<u8>,
        curves: Vec<u8>,
    }

    fn put_f(b: &mut [u8], at: usize, v: f32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put_u(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn get_f(b: &[u8], at: usize) -> f32 {
        f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    impl World {
        /// One particle of instance index 1 at rest at the origin, age 1 of life 4, mass 1, wrap 4.
        fn new() -> World {
            let mut w = World {
                particle: vec![0; 0x30],
                def: vec![0; 0x210],
                instance: vec![0; 0x810],
                scratch: vec![0; 2 * SCRATCH_ENTRY],
                headers: vec![0; 0x40],
                pool: vec![0; 0x400],
                curves: vec![0; 2 * PTR],
            };
            w.particle[p::INDEX] = 1;
            put_f(&mut w.particle, p::AGE, 1.0);
            put_f(&mut w.particle, p::LIFE, 4.0);
            w.particle[p::RANDOM] = 127;
            put_f(&mut w.def, attr::MASS, 1.0);
            w.def[attr::WRAP] = 4;
            for k in 0..3 {
                put_f(&mut w.scratch, SCRATCH_ENTRY + 4 * k, f32::MAX);
                put_f(&mut w.scratch, SCRATCH_ENTRY + 0xc + 4 * k, f32::MIN);
            }
            w
        }
        fn force(&mut self, i: usize, ty: u32, ampl: f32) -> usize {
            let rec = inst::FORCES + i * inst::FORCE_STRIDE;
            put_u(&mut self.instance, rec + inst::TYPE, ty);
            put_f(&mut self.instance, rec + inst::AMPL, ampl);
            let n = u32::from_le_bytes(self.instance[inst::COUNTS..inst::COUNTS + 4].try_into().unwrap());
            put_u(&mut self.instance, inst::COUNTS, (n & !0xf) | (i as u32 + 1));
            rec
        }
        fn run<E: Ext>(&mut self, dt: f32) -> Result<u32, String> {
            let (h, pl) = (self.headers.as_ptr() as usize, self.pool.as_ptr() as usize);
            self.curves[..PTR].copy_from_slice(&h.to_le_bytes());
            self.curves[PTR..].copy_from_slice(&pl.to_le_bytes());
            let a = Args {
                scratch: self.scratch.as_mut_ptr() as usize,
                particle: self.particle.as_mut_ptr() as usize,
                instance: self.instance.as_ptr() as usize,
                def: self.def.as_ptr() as usize,
                dt,
                curves: self.curves.as_ptr() as usize,
            };
            let mut s = 0;
            unsafe { step::<E, _>(a, &HostLibs, &mut s) }.map(|()| s)
        }
        fn v3(&self, at: usize) -> V3 {
            [get_f(&self.particle, at), get_f(&self.particle, at + 4), get_f(&self.particle, at + 8)]
        }
    }

    #[test]
    fn gravity_falls_by_semi_implicit_euler_and_the_bookkeeping_follows() {
        for single in [false, true] {
            let mut w = World::new();
            put_f(&mut w.def, attr::GRAVITY, 1.0);
            w.force(0, 1, 9.75);
            let s = if single { w.run::<f32>(0.5) } else { w.run::<f64>(0.5) }.unwrap();
            assert_eq!(s, 1 << 1, "only gravity ran");
            // F = (0, −9.75, 0), h = dt/m = 0.5: v = (0, −4.875, 0), x = v·dt.
            assert_eq!(w.v3(p::VEL), [0.0, -4.875, 0.0]);
            assert_eq!(w.v3(p::POS), [0.0, -2.4375, 0.0]);
            assert_eq!(get_f(&w.particle, p::AGE), 1.5);
            assert_eq!(get_f(&w.particle, p::AGE01), 0.25);
            assert_eq!(w.particle[p::FRAME], 1);
            assert_eq!(w.scratch[SCRATCH_ENTRY + SCRATCH_ALIVE], 1);
            assert_eq!(get_f(&w.scratch, SCRATCH_ENTRY + 4), -2.4375, "min y");
            assert_eq!(get_f(&w.scratch, SCRATCH_ENTRY + 0xc + 4), -2.4375, "max y");
        }
    }

    #[test]
    fn the_frame_wraps_and_a_zero_step_does_not_advance_it() {
        let mut w = World::new();
        w.particle[p::FRAME] = 3;
        w.run::<f64>(0.25).unwrap();
        assert_eq!(w.particle[p::FRAME], 0);
        w.run::<f64>(0.0).unwrap();
        assert_eq!(w.particle[p::FRAME], 0);
    }

    #[test]
    fn a_zero_wrap_is_refused_where_the_game_divides_by_it() {
        let mut w = World::new();
        w.def[attr::WRAP] = 0;
        assert!(w.run::<f64>(0.25).unwrap_err().contains("flipbook wrap of 0"));
    }

    #[test]
    fn drag_is_clamped_to_what_stops_the_particle_in_one_step() {
        let mut w = World::new();
        put_f(&mut w.particle, p::VEL, 2.0);
        put_f(&mut w.def, attr::DRAG, 1.0);
        w.force(0, 2, 1000.0);
        w.run::<f64>(0.5).unwrap();
        // c = min(1000, m/(speed·dt) = 1): F = −v·c·speed = (−4,0,0), h = 0.5/(1·0.5/1 + 1) = 1/3.
        let v = w.v3(p::VEL)[0];
        assert_eq!(v, 2.0 + (-4.0f32) * ((0.5f64 / 1.5) as f32));
    }

    #[test]
    fn a_linear_curve_interpolates_at_age01_times_60() {
        let mut w = World::new();
        // Gravity's base from curve 1: keys (0, 1) and (60, 3); a01 = 0.25, x = 15: 1.5.
        w.def[attr::GRAVITY + 8] = 4;
        put_u(&mut w.def, attr::GRAVITY + 4, 1);
        put_u(&mut w.headers, 16, 4);
        put_u(&mut w.headers, 16 + 4, 2);
        for (i, v) in [0.0f32, 1.0, 60.0, 3.0].into_iter().enumerate() {
            put_f(&mut w.pool, 4 * (2 + i), v);
        }
        w.force(0, 1, 1.0);
        let s = w.run::<f64>(1.0).unwrap();
        assert_eq!(s & sig::LINEAR_CURVE, sig::LINEAR_CURVE);
        assert_eq!(w.v3(p::VEL)[1], -1.5);
    }

    #[test]
    fn a_resampled_curve_reads_sample_trunc_99_age01_without_a_lerp() {
        let mut w = World::new();
        w.def[attr::GRAVITY + 8] = 4 | 2;
        put_u(&mut w.headers, 4, 10);
        // a01 = 0.25: trunc(−24.75) = −24, sample 10 + 24.
        for i in 0..100 {
            put_f(&mut w.pool, 4 * (10 + i), i as f32);
        }
        w.force(0, 1, 1.0);
        let s = w.run::<f64>(1.0).unwrap();
        assert_eq!(s & sig::RESAMPLED_CURVE, sig::RESAMPLED_CURVE);
        assert_eq!(w.v3(p::VEL)[1], -24.0);
    }

    #[test]
    fn the_written_floats_are_x87_copies() {
        let mut w = World::new();
        put_u(&mut w.particle, p::VEL + 4, 0x7f80_0001);
        w.run::<f64>(0.0).unwrap();
        assert_eq!(get_f(&w.particle, p::VEL + 4).to_bits() & 0x7fc0_0000, 0x7fc0_0000, "quieted");
    }

    #[test]
    fn a_path_is_checked_quota_times_and_never_again() {
        let c = core::sync::atomic::AtomicU16::new(0);
        assert_eq!(take_check(&c, 64), Some(0));
        for n in 1..64 {
            assert_eq!(take_check(&c, 64), Some(n));
        }
        // Well past a u16's range of calls.
        for _ in 0..70_000 {
            assert_eq!(take_check(&c, 64), None);
        }
    }

    #[test]
    fn the_modes_pick_the_port() {
        assert_eq!(port_for(0x027f, 0x1f80), Some(false));
        assert_eq!(port_for(0x007f, 0x1fac), Some(true), "sticky flags do not matter");
        assert_eq!(port_for(0x037f, 0x1f80), None, "64-bit");
        assert_eq!(port_for(0x0a7f, 0x1f80), None, "x87 rounding up");
        assert_eq!(port_for(0x027f, 0x1fc0), None, "DAZ");
        assert_eq!(port_for(0x027f, 0x9f80), None, "FTZ");
        assert_eq!(port_for(0x027f, 0x3f80), None, "MXCSR rounding down");
    }

    #[test]
    fn truncation_matches_cvttsd2si() {
        assert_eq!(cvttsd2si(-24.75), -24);
        assert_eq!(cvttsd2si(f64::NAN), i32::MIN);
        assert_eq!(cvttsd2si(3.0e10), i32::MIN);
    }
}
