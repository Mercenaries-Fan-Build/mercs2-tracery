# The x87 helpers `SqrtF32` and `CopyVec3`

Two small x87 helpers sit under the particle integrator (job 21), RenderFrame (job 12), RenderUpdate
(job 10) and the animation jobs. The profiler ASI detours both (`client/src/x87.rs`) with code that
returns the same bits, so the game computes nothing differently. Addresses are v1.0
(`v10-cracked-pmcbb`, image `pc-v10`); v1.1 has `SqrtF32` at the same address and `CopyVec3` at
`0x004017B0`.

## The helpers

| Site | Body | Callers |
|---|---|---|
| `SqrtF32` (`0x00401740`) | `push ebp; mov ebp,esp; and esp,-8; fld dword [ebp+8]; fsqrt; mov esp,ebp; pop ebp; ret`: `float (float)`, result in `ST0` | 597 call sites |
| `CopyVec3` (`0x00401780`) | `fld dword [ecx+k]; fstp dword [eax+k]` for `k = 0, 4, 8`, then `ret`: three floats from `[ECX]` to `[EAX]` | 19 call sites, particles and animation |

Neither writes a general-purpose or XMM register, and callers rely on that: `0x00401760` beside them
takes a float in `XMM0`. The detours keep every register but `EFLAGS`. `SqrtF32`'s body writes
`EFLAGS` itself; each of `CopyVec3`'s 19 call sites sets `EFLAGS` before it next reads them.

## What the detours compute

`fsqrt` rounds to the calling thread's x87 precision and rounding controls, and the game's threads
differ: the main thread runs at 53-bit precision and briefly at 64-bit, the second Pimp worker
(started at `FUN_00876400`) at 24-bit, all rounding to nearest. `SqrtF32` reads the x87 control word
and MXCSR on every call:

| Modes | Root |
|---|---|
| 24-bit precision, both rounding to nearest, DAZ clear | `sqrtss` |
| 53-bit precision, both rounding to nearest, DAZ clear | `cvtss2sd; sqrtsd` |
| anything else | the game's body |

Each SSE root is the correctly rounded root `fsqrt` gives in that mode; a float's root is never
denormal and never overflows, and its NaNs load into `ST0` as the ones `fsqrt` leaves. Directed
rounding goes to the game's body because under Rosetta 2 the emulated `fsqrt` returns `0x055f0321`'s
exact root `0xeef0 · 2^-74` one unit in the last place high at 24-bit precision rounding up.

`CopyVec3` copies with integer moves in the helper's order (each load before its store) and sets a
NaN's quiet bit, which is what `fld; fstp` does to a signaling NaN; every other value goes through
`fld; fstp` unchanged.

## The self-test

Before it attaches any detour, the ASI runs the game's two bodies and the detours side by side on
its start-up thread and ends the game (`fatal`) on any difference:

- `SqrtF32`: 23 special values (zeros, denormals, normal extremes, infinities, quiet and signaling
  NaNs of both signs, negatives) and every 16411th float pattern, in 18 modes: every precision at
  every rounding, the x87 and MXCSR roundings apart, and DAZ. All 80 bits of `ST0` are compared, and
  the calls of each mode must take the path the table above names.
- `CopyVec3`: the same patterns three at a time, into a separate buffer and one float onto itself.

That is 4.7 million `SqrtF32` calls; it takes 1.2 to 4 s under CrossOver on Apple silicon, in
parallel with the game's own start-up.

## What the log and Tracy show

- `x87 helpers: the detours match the game's bodies bit for bit on …`: the self-test passed.
- `FPU modes of thread N in RunFrame|JobWait: …`: a thread's modes, when first seen and when they
  change at those sites (`client/src/fpu.rs`).
- `SqrtF32 runs the game's fsqrt for thread N: …`: the thread and modes of the latest call the
  detour handed to the game's body, logged by RunFrame when they change.
- `frame N: SqrtF32 calls to the game's fsqrt since start: …`, every 1000 frames, and the Tracy plot
  `SqrtF32 calls to the game's fsqrt` per frame.

## Site table

| Site | What the ASI takes from it |
|---|---|
| `SqrtF32` (`0x00401740`) | detoured; the trampoline runs the game's body for the modes above |
| `CopyVec3` (`0x00401780`) | detoured |

Both resolve by byte pattern (`mercs2_formats::profiler_sites`), so the ASI needs no per-build
addresses.
