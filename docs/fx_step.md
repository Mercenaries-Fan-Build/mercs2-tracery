# `FUN_00876840`: the FXPhysics per-particle step (pc-v10), port specification

The specification `client/src/fx_step.rs` ports and `client/src/fx.rs` detours
(`mercs2_formats::profiler_sites::Site::FxStep`). Addresses are v1.0; v1.1 has the step at `0x00876A90`.

Image `pc-v10` (Ghidra sha256 `8c179a99…c7ba`). Machine code read from
`game-files/canonical/dumps/mercs2_unpacked.exe` with
`objdump -d --x86-asm-syntax=intel --start-address=0x876840 --stop-address=0x8781a0`, and the helpers
with the same command over their ranges. File offset = VA − 0x400000 for `.text`,
`.rdata` and `.data`: checked against the PE section table (section table: `.text` VA `0x401000` raw `0x1000`,
`.rdata` `0xB05000`/`0x705000`, `.data` `0xBF6000`/`0x7F6000`) and the known constants `[0xD2D898]` = 60.0,
`[0xB97EEC]` = 0.01, `[0xBA8990]` = 3.0. That file is a dump of a running process: `[0x19F9000]`
(`__sse2_available`, set by the CRT at start-up) reads 1, so `.data` values are run-time values.

Grades: **PROVEN** = read this run from the instruction bytes, a constant, the import table, or a dump.
**INFERRED** = reasoned from proven parts, not exercised. **SPECULATIVE** = guess. x87 mnemonics are
LLVM's Intel spelling, which matches the Intel SDM opcode semantics (`DE F8+i` = `fdivp st(i),st`:
st(i) ← st(i)/st0; `DE F0+i` = `fdivrp`: st(i) ← st0/st(i); `DE E0+i` = `fsubrp`: st(i) ← st0−st(i);
`DC E8+i` = `fsub st(i),st`: st(i) ← st(i)−st0). Every formula below was checked against the opcode, not
the decomp, which loses most of the x87 data flow (§9).

Notation: `B` = `esp` after the four register pushes in the prologue (`B = esp_entry − 0x1E0`). `fl(x)` =
round to IEEE single. "ext" = held in an x87 register and not stored (its precision depends on the
precision-control field, §7). `p` = particle record, `inst` = emitter instance, `def` = 0x210 emitter
definition, `R` = force record.

---

## 1. Calling convention

### 1.1 The call site (PROVEN, `FUN_00877f10` at `0x00877FE8`–`0x00878016`)

```
877fe8  fld   [ebp+0x0C]            ; FUN_00877f10 arg2 = dt (float)
877fee  mov   eax,[ebp+0x10]        ; FUN_00877f10 arg3
877ff1  push  eax                   ; -> arg5
877ff2  mov   byte [esi+ecx],1      ; caller's own "visited" byte (its alloca'd array)
877ff6  mov   ecx,[ebp+0x20]        ; ecx = FUN_00877f10 arg7 = per-CPU scratch  (this)
877ff9  shl   edx,5
877ffc  push  ecx                   ; reserves the arg4 slot ...
877ffd  mov   byte [edx+ecx+0x18],1 ; caller ALSO sets scratch[idx].alive = 1
878002  mov   edx,[ebp+0x08]        ; FUN_00877f10 arg1
878005  fstp  [esp]                 ; ... arg4 slot := dt
878008  push  edx                   ; -> arg3
878009  lea   eax,[edi-0x28]        ; particle record (edi walks the u16 at +0x28)
87800c  push  ebx                   ; -> arg2 = instance
87800d  push  eax                   ; -> arg1 = particle
87800e  call  0x876840
878013  mov   edx,[ebp+0x1C]
878016  add   esp,0x14            ; CALLER pops the 5 stack args
```

| Where | Value | Meaning | Grade / evidence |
|---|---|---|---|
| `ecx` | `0x014163E0 + cpu·0x6000` | per-CPU scratch, `this`. `cpu` = `[[fs:0x2C]][0] + 8` (TLS) | PROVEN `0x00878061`–`0x00878086` |
| `[esp+4]` arg1 | `particles + k·0x30` | the 0x30 particle record | PROVEN `0x00878009` |
| `[esp+8]` arg2 | `instBase + idx·0x810` | emitter instance; `instBase = *(ctx+0xAC)`, `idx` = the u16 at `p+0x28` of the group being stepped | PROVEN `0x00877FA6`–`0x00877FAF`, `0x008780FC`, `0x0087810E` |
| `[esp+0xC]` arg3 | `*(block+4)` | emitter definition (0x210) | PROVEN `0x00878090` (value); INFERRED that it is the 0x210 runtime emitter (every offset read is < 0x210) |
| `[esp+0x10]` arg4 | `*(float*)(record+0x18)` | `dt`, seconds, float | PROVEN `0x0087806D` → `0x0087809F` → `0x00877FE8` → `0x00878005` |
| `[esp+0x14]` arg5 | `*(record+4)` | curve table `{headers*, pool*}` | PROVEN `0x00878095`; §2.5 for what it points at |

`record` is the 32-byte ring record `FUN_008780D0` copies out (`0x00878139`–`0x0087814B`, `rep movsd` ×8);
`block = record[0]`. `FUN_00877F10`'s own arguments, in order, are `([block+4], dt, [record+4], &count,
[block+0x20], &{instBase, idx}, scratch)` (PROVEN, push order `0x0087808C`–`0x008780A2`).

`FUN_00876840` has exactly one caller (corpus: callers `0x00877F10`, site `0x0087800E`). PROVEN.

### 1.2 What the callee assumes and leaves

| Item | Behaviour | Grade / evidence |
|---|---|---|
| Inputs in registers | only `ecx`. `eax`, `edx` are overwritten before any read (`0x0087687F`, `0x0087688C`) | PROVEN |
| x87 stack on entry | must be empty: the function reaches 8 live slots (e.g. the mass-curve lerp: `x,0,−99,60,a01` + `v1,pV,pT`) | PROVEN by stack trace |
| x87 stack on exit | empty | PROVEN (`0x00877E5D`, `0x00877EA4` are the last pops) |
| Callee-saved `ebx ebp esi edi` | pushed in the prologue, popped at `0x00877EE5`–`0x00877EE8` before the tail jump | PROVEN |
| Return | `jmp 0x0040B1B0` at `0x00877EEF` (tail call). `0x0040B1B0` ends in a plain `ret`, so **the caller pops**, matching `add esp,0x14`. `eax` = scratch entry pointer, `ecx` = particle pointer; the caller ignores both (`0x00878013` reloads `edx`, `0x00878019` reloads `ecx`) | PROVEN |
| XMM0–XMM6 | clobbered (helpers use up to `xmm6`, `0x00401576`) | PROVEN |
| x87 control word, MXCSR | not written (no `fldcw`, `ldmxcsr`, `_controlfp` in the function or its helpers) | PROVEN for this function and its helpers |

**ABI for a detour.** `ecx` + 5 stack args + caller cleanup is not any standard Rust ABI:
`extern "thiscall"` is callee-pop (`ret 0x14`) and would unbalance the caller's `add esp,0x14`;
`extern "fastcall"` also expects `edx`. The detour needs a naked shim that forwards `ecx` and the five
stack words to a `cdecl`/`C` function and returns with a plain `ret`. Any call to the MinHook trampoline
(the original) must use the same shim shape. INFERRED from the PROVEN convention.

---

## 2. Inputs

### 2.1 Particle record `p` (0x30 bytes, AoS)

| Offset | Type | Meaning | Read at | Grade |
|---|---|---|---|---|
| +0x00 | f32×3 | position | `0x0087716E` (attractor), `0x0087764C` (vortex), `0x00877695` (vortex local, TransformCoord), `0x00877CDD` (blasts), `0x00877ECE` (integration) | PROVEN |
| +0x0C | f32×3 | velocity | `0x008776A7` (TransformNormal), `0x00877BF8` (cross), `0x00877DA7` (length), `0x00877DF5`, `0x00877E78` | PROVEN |
| +0x18 | f32 | age, seconds | `0x00876893`, `0x00877E89` | PROVEN |
| +0x1C | f32 | age01 | written only (§4) | PROVEN |
| +0x20 | u8 | random byte `r` | `0x00876981`, `0x008779A5` | PROVEN |
| +0x21 | u8 | flipbook frame counter | `0x00877E8C` | PROVEN |
| +0x24 | f32 | life, seconds | `0x0087689E` | PROVEN |
| +0x28 | u16 | instance index `idx` | `0x0087687F` | PROVEN |

Not read: `+0x22..0x23`, `+0x2A..0x2F`. PROVEN (no other `ebx`/`[esp+0x1E4]`-based offsets in the function).

### 2.2 Emitter definition `def` (0x210)

Six per-particle factor attributes, each 0x14 bytes: `+0 value f32, +4 curve index u32, +8 flag byte,
+0xC var f32`. Only flag bits `0x04` (has curve) and `0x02` (resampled) are tested.

| Attribute | value | curve idx | flags | var | Read at | Grade |
|---|---|---|---|---|---|---|
| mass | +0x160 | +0x164 | +0x168 | +0x16C | `0x00876AE9`, `0x00876902`/`0x0087692D`, `0x008768D6`, `0x008769A7` | PROVEN |
| attractor factor (`0x10831673`) | +0x174 | +0x178 | +0x17C | +0x180 | `0x008773BF`/`0x008775C4`, `0x00877243`/`0x00877264`/`0x00877448`/`0x00877469`, `0x00877223`/`0x0087742C`, `0x008773DD`/`0x008775E0` | PROVEN |
| vortex factor (`0x720F22F8`) | +0x188 | +0x18C | +0x190 | +0x194 | `0x00877994`/`0x00877BA7`, `0x0087782A`/`0x00877852`/`0x00877A3D`/`0x00877A65`, `0x0087780E`/`0x00877A21`, `0x008779D1`/`0x00877C11` | PROVEN |
| `forcedrag` | +0x19C | +0x1A0 | +0x1A4 | +0x1A8 | `0x00877140`, `0x00876F94`/`0x00876FC1`, `0x00876F82`, `0x0087701A` | PROVEN |
| `forcewind` | +0x1B0 | +0x1B4 | +0x1B8 | +0x1BC | `0x00876C78`, `0x008769CF`/`0x00876AF8`, `0x00876989`, `0x00876B4B` | PROVEN |
| `forcegravity` | +0x1C4 | +0x1C8 | +0x1CC | +0x1D0 | `0x00876E6A`, `0x00876CE3`/`0x00876D0F`, `0x00876CCF`, `0x00876E98` | PROVEN |
| flipbook wrap | +0x204 (u8) | | | | `0x00877EA7` | PROVEN |

Attribute names are from `particle_sim_units.md` §1 (not re-derived here).

### 2.3 Emitter instance `inst` (stride 0x810)

| Offset | Type | Meaning | Read at | Grade |
|---|---|---|---|---|
| +0x804 | u32 | bits 0–3 force count `nF`; bits 4–7 blast count `nB` | `0x008768A5`, `0x00877CA3` | PROVEN |
| +0x20 + i·0xC0 | 0xC0 | force record `R`, i < nF | `0x00876CB4`, `0x00876CBE` | PROVEN |
| +0x620 + j·0x14 | f32×3 | blast centre, j < nB | `0x00877CD8` (`esi−0xC`, `esi` starts at `+0x62C`) | PROVEN |
| +0x62C + j·0x14 | f32 | blast radius | `0x00877CF9`, `0x00877D16` | PROVEN |
| +0x630 + j·0x14 | f32 | blast strength | `0x00877D26` | PROVEN |

There is no bound on `nF`: `0x20 + 8·0xC0 = 0x620` is where the blast array starts, so a count above 8
would read blast data as forces (INFERRED; the writer `FUN_0048A820` was not read for its cap).

### 2.4 Force record `R` = `inst + 0x20 + i·0xC0`

| Offset | Type | Meaning | Used by | Grade |
|---|---|---|---|---|
| +0x00 | D3DXMATRIX | local→world | vortex local, final `TransformNormal` (`0x008777FF`) | PROVEN (pointer passed); meaning from the doc |
| +0x40 | D3DXMATRIX | world→local | vortex local, `TransformCoord(pos)`, `TransformNormal(vel)` (`0x00877688`) | PROVEN (pointer passed); meaning from the doc |
| +0x80 | f32×3 | origin | attractor, vortex (`0x00877166`, `0x00877642`) | PROVEN |
| +0x8C | f32×3 | direction | wind (`0x00876F12`) | PROVEN |
| +0xA4 | u32 | type 0..4; > 4 is skipped | `0x00876CB4`, `ja 0x00877C75` | PROVEN |
| +0xA8 | f32 | amplitude | all types | PROVEN |
| +0xAC | f32 | range | attractor, vortex local | PROVEN |
| +0xB0 | f32 | decay | attractor, vortex local | PROVEN |
| +0xB4 | f32 | radial | vortex | PROVEN |
| +0xB8 | u8 | local (≠ 0) | attractor, vortex | PROVEN |

Jump table at `0x00877EF4` (read from the file): type 0 → `0x00876F10`, 1 → `0x00876CCF`, 2 → `0x00876F82`,
3 → `0x0087714F`, 4 → `0x0087762B`. PROVEN. The code's behaviour per case gives the names wind, gravity,
drag, attractor, vortex (§3.4).

`R` is built by `FUN_0048A820` once per frame (`particle_sim_units.md` §5). `R+0xA8` already holds the
effective amplitude: for drag the `ampl·r²·π` product, for wind the value derived from the world wind.
This function does not read the wind global or any FRCE body value. PROVEN for this function (no other
absolute reads than those in §2.6).

### 2.5 Curve table (`arg5`)

| Address | Type | Meaning | Grade |
|---|---|---|---|
| `[curves+0]` | ptr | header array, 16 bytes per curve | PROVEN (`0x0087693A` `add eax,[ecx]`) |
| `[curves+4]` | ptr | float pool | PROVEN (`0x0087691F`, `0x00876940`) |
| `hdr + idx·16 + 0` | i32 | `n` = float count; key count `K = n/2` (signed, truncating: `cdq; sub; sar`) | PROVEN `0x0087694B`–`0x00876950` |
| `hdr + idx·16 + 4` | i32 | start index into the pool, in floats | PROVEN `0x00876914`, `0x00876943` |
| `hdr + idx·16 + 8 .. +0xF` | | not read | PROVEN |

Linear curves are `K` keys of `{f32 time, f32 value}` at `pool + 4·start`. Resampled curves are read as a
plain float array at `pool + 4·start` (100 samples assumed; nothing bounds it, §3.2).

**What `arg5` points at, from the dumps** (PROVEN, `mercs2_probe dump-read` of
`20261021_chris-jacobs-mid-mission.dmp`, ring records at `0x01583500 + i·0x20`, and for both dumps §8):
for all 35 records in the two dumps,
`[record+4] − 0x40` holds the vtable `0x00BAC1D8`, so `arg5 = E + 0x40` for an effect object `E`. In all
35, `E+0x40` and `E+0x44` are **0**: the table is empty. `E+0x20` (the emitter-time linear table) and `E+0x60` (the age table) hold
`{headers, pool, n, cap, n, cap}`, often populated. This agrees with `particle_sim_units.md`: "`0x493620`
into `+0x40` (particle-age linear, empty in retail)". Consequence: a factor slot with flag bit `0x04` set
would dereference a null header array (`0x0087693A` reads `[idx·16 + 4]`) and fault. See §6, Q1, and the
dump scan in §8.

### 2.6 Globals and constants

| Address | Section | Value | Use | Grade |
|---|---|---|---|---|
| `0x00D2D898` | `.data` | 60.0 | linear-curve x = `a01·60` | PROVEN (value). No absolute-address store (`fstp/fst/mov/movss/movq [0xD2D898]`) in `.text` (a byte scan of `.text`); no `DAT_00d2d898 =` in the pc-v10 decomp. Not exhaustive (indirect stores) |
| `0x00BEAEE0` | `.rdata` | −99.0 | resampled index `start − trunc(a01·−99)` | PROVEN |
| `0x00DFDB5C` | `.data` | −1.0 | gravity direction y | PROVEN (value); same store scan as above, none found |
| `0x00B9B690` | `.rdata` | 0.0 | x of the vec3 sets | PROVEN |
| `0x00BEA948` | `.rdata` | 255.0 (f64) | `U` | PROVEN |
| `0x00BEA940` | `.rdata` | 0.5 (f64) | `U` | PROVEN |
| `0x00BEA990` | `.rdata` | 1.0 (f64) | softening, drag denominator | PROVEN |
| `0x00BEB450` | `.rdata` | 5.0 (f64) | vortex radial | PROVEN |
| `0x00B9B664` | `.rdata` | 1.0 (f32) | normalize `1/len` | PROVEN |
| `0x019F9000` | `.data` | 1 | `__sse2_available`, picks `cvttsd2si` in `__ftol2_sse` | PROVEN (value, `0x009EE780`) |

### 2.7 Helpers (all PROVEN from their bytes)

| Address | Inputs | Computes | Notes |
|---|---|---|---|
| `0x00401760` set3 | `eax`=out, `xmm0`=x, `[esp+4]`=y, `[esp+8]`=z | out = (x,y,z) | `ret 8` |
| `0x00401780` copy3 | `eax`=dst, `ecx`=src | dst = src via `fld m32`/`fstp m32` ×3 | x87 copy: an SNaN comes out as a QNaN |
| `0x00407A60` scale3 | `eax`=out, `ecx`=a, `xmm0`=s | out = a·s, `mulss` ×3 | |
| `0x0040B440` add3 | `[esp+4]`=out, `edx`=a, `ecx`=b | out = a + b, `addss` | caller pops |
| `0x004015D0` sub3 | `[esp+4]`=out, `edx`=a, `ecx`=b | out = a − b, `subss` | caller pops |
| `0x00401540` cross | `[esp+4]`=out, `ecx`=a, `edx`=b | out = **b × a** = `(a.z·b.y−a.y·b.z, a.x·b.z−b.x·a.z, b.x·a.y−a.x·b.y)`, `mulss`/`subss` | caller pops |
| `0x004016E0` len3 | `eax`=v | `s = fl(fl(fl(x·x)+fl(y·y))+fl(z·z))` (SSE), then `fsqrt` (x87) → st0, **not rounded to float** | |
| `0x00401630` normalize | `edi`=in, `esi`=out | `L = fsqrt(s)` as above, stored `fl(L)`; if `L == 0` (ordered): out = 0; else `k = 1.0f/fl(L)` (`divss`), out = in·k (`mulss`) | NaN `L` takes the divide path |
| `0x00401720` | `[esp+4]`=f32 | st0 = `fsqrt(f)` | |
| `0x00466000` powf | `xmm0`=base, `xmm1`=exp (f32) | `fl(__libm_sse2_pow((double)base, (double)exp))` | IAT `0x00B052BC` = `MSVCR80.dll!__libm_sse2_pow` |
| `0x009EE780` `__ftol2_sse` | st0 | `fstp qword` (round to f64) then `cvttsd2si`: truncation toward 0; NaN/overflow → `0x80000000` | with `[0x19F9000]` ≠ 0 |
| `0x0096BC70` | stdcall (out, v, M) | `D3DXVec3TransformCoord` | IAT `0x00B05654`, import table read |
| `0x0096BC76` | stdcall (out, v, M) | `D3DXVec3TransformNormal` | IAT `0x00B05658` |
| `0x0040B1B0` bounds | `eax`=entry, `ecx`=point | for each axis: `if p > max` (comiss, unordered = no) `max = p`; then `if min > p` `min = p` | plain `ret` |

---

## 3. The computation

### 3.1 Prologue (`0x00876840`–`0x008768F2`)

```
inc   = (0.0 < dt) ? 1 : 0                        // fcom at 0x00876849; NaN dt -> 0
scratch[p.idx].alive (byte at +0x18) = 1          // 0x00876888
entry = scratch + p.idx*0x20                      // kept at [B+0x7C] for the tail call
a01   = fl(p.age / p.life)                        // x87 fdiv, rounded once
p.age01 = a01                                     // 0x008768C1 (first write to p)
nF    = inst[+0x804] & 0xF
F     = (0,0,0)       // [B+0x40]
c     = 0.0           // [B+0x3C] drag coefficient
wsum  = 0.0           // [B+0x4C]
```

`life == 0` with `age == 0` gives `a01 = NaN` and stores it. `age > life` never reaches here: the caller's
kill pass (`0x00877F32`–`0x00877F56`) swap-removes every particle with `life < age` first. PROVEN.

### 3.2 Factor lookup `S(attr)` (six copies, one per attribute)

```
base(attr):
  if !(flags & 4): return attr.value                         // no curve
  hdr = headers[attr.curveIdx]
  if flags & 2:                                              // "resampled"
      i = trunc_toward_zero( a01 * -99.0 )                   // x87 product, __ftol2_sse
      return pool[hdr.start - i]                             // no lerp, no clamp
  x = fl(a01 * 60.0)                                         // [0xD2D898]
  K = hdr.n / 2                                              // C signed division
  keys = pool + hdr.start                                    // {t, v} pairs
  if K <= 0: return 0.0
  if K == 1: return keys[0].v
  pT = 0.0; pV = keys[0].v
  for i in 0..K:
      if x < keys[i].t:                                      // fcom, ordered-less only
          return fl( pV + ((x - pT) * (keys[i].v - pV)) / (keys[i].t - pT) )   // all ext, one rounding
      pT = keys[i].t; pV = keys[i].v
  return pV                                                  // = keys[K-1].v, held
U = 2.0 * (0.5 - r / 255.0)                                  // ext; r = p.r as int
S(attr) = fl( fl(attr.var * U) + base(attr) )
```

Evidence: mass copy `0x008768D6`–`0x00876AF3` (search `0x00876A0B`–`0x00876AE4`, the lerp at
`0x00876AC1`–`0x00876AE0`), `U` at `0x00876991`–`0x008769A3`, `S` at `0x008769A7`–`0x008769BB`. The other
five copies are the same instruction pattern (§2.2 addresses). PROVEN.

- The 4-way unrolled loop (`0x00876A0E`–`0x00876A7B`) and the tail loop (`0x00876A81`–`0x00876A9F`) together
  are exactly the `for` above. PROVEN.
- A NaN `x` never compares less, so it returns the last key. PROVEN (`test ah,5; jnp`).
- Resampled index with a NaN `a01`: `cvttsd2si` gives `0x80000000`; `4·(start − 0x80000000)` wraps to
  `4·start`, so it reads sample 0. PROVEN arithmetic (32-bit effective address).
- `a01` ∈ [0,1] gives `i` ∈ [0,99]: index 99 is read at `a01 = 1`. There is no lerp to the next sample and
  no cap, unlike the render-time evaluator `FUN_00490D90` (`particle_sim_units.md` §3). PROVEN for this
  function.
- `U` is computed in x87 from `fild` and two f64 constants. It is kept on the stack (and as f64 at
  `[B+0x58]`), never rounded to float. It is recomputed identically in the vortex-local branch
  (`0x008779BB`).

Evaluated once per particle before the force loop: **S_mass** (`[B+0x50]`) and **S_wind** (`[B+0x30]`).
The other four are evaluated inside their force case, once per force of that type. PROVEN.

### 3.3 Force loop (`0x00876CA3`–`0x00877C8C`), for i in 0..nF in order

`R = inst + 0x20 + i·0xC0`; `type = R.type`; `type > 4` → nothing.

**Type 0, wind** (`0x00876F10`):
```
F    = F + R.dir * fl(R.ampl * S_wind)          // scale3 then add3 (SSE f32)
wsum = fl( fsqrt(R.ampl) + wsum )               // sqrt ext, sum ext, one rounding
```

**Type 1, gravity** (`0x00876CCF`):
```
g = S(gravity)
s = fl(g * R.ampl)                               // 0x00876EBB: S rounded, then the product rounded
F = F + ((0.0, [0xDFDB5C]=-1.0, 0.0) * s) * S_mass   // two scale3 (SSE), then add3
```
All three components are multiplied literally (`0·s·m` can be NaN or −0). PROVEN `0x00876E70`–`0x00876F04`.

**Type 2, drag** (`0x00876F82`):
```
d = S(drag)
c = fl( d * R.ampl + c )                         // product NOT rounded before the add (0x00877030-0x0087703E)
```

**Type 3, attractor** (`0x0087714F`):
```
dv = p.pos - R.origin                            // sub3, SSE
r  = fl(len3(dv))
if R.local != 0:
    if R.range < r: skip                         // ordered compare; NaN r or range does NOT skip
    t = fl(r / R.range)
    if 0.0 < R.decay or 0.0 == R.decay:          // decay >= 0, ordered
        f = powf(fl(1.0 - t), R.decay)
    else:                                        // decay < 0 or NaN
        f = powf(t, fl(-R.decay))
    a = fl(f * R.ampl)
    S = S(attractor)
    k = fl( (S * a) / ((r*r)*r + 1.0) )          // all ext
else:
    S = S(attractor)
    k = fl( (S * R.ampl) / (r*r + 1.0) )         // no range, no falloff
F = F + dv * k                                   // scale3, add3
```
PROVEN `0x0087714F`–`0x00877427` (local), `0x0087742C`–`0x00877626` (non-local). The softening is the
f64 1.0 at `0xBEA990`.

**Type 4, vortex** (`0x0087762B`):
```
dv = p.pos - R.origin
r  = fl(len3(dv))
if R.local != 0:
    if R.range < r: skip                          // fcompp at 0x0087767B
    xl = D3DXVec3TransformCoord(p.pos, &R.m40)    // 0x00877695
    vl = D3DXVec3TransformNormal(p.vel, &R.m40)   // 0x008776A7
    t  = fl(r / R.range); f = falloff as attractor
    a  = fl(f * R.ampl)
    W  = (a, 0.0, 0.0)                            // set3
    n  = normalize((0.0, xl.y, xl.x))             // z gets xl.x
    Rv = n * fl(R.radial * 5.0)
    G  = D3DXVec3TransformNormal((W x vl) + Rv, &R.m00)     // cross(out, a=vl, b=W) = W x vl
    S  = S(vortex)
    F  = F + G * S
else:
    S  = S(vortex)
    n  = normalize(dv)
    q  = (dv x p.vel) + n * R.radial              // cross(out, a=vel, b=dv) = dv x vel
    k  = fl( (S * R.ampl) / ((r*r)*r + 1.0) )     // r*r from the f64 copy of r: same value
    F  = F + q * k
```
PROVEN `0x0087762B`–`0x00877A1C` (local), `0x00877A21`–`0x00877C6A` (non-local). In the local branch
`S` multiplies after the transform and `R.ampl` enters only through `W`.

### 3.4 Blasts (`0x00877C9C`–`0x00877D85`), for j in 0..nB

```
dv = p.pos - center_j                            // sub3
r  = fl(len3(dv))
if radius_j < r: skip                            // ordered; r == radius is included
q  = fl(r / radius_j)
m  = fl( strength_j * (1.0 - q) )
k  = fl( (m * S_wind) / ((r*r)*r + 1.0) )        // all ext
F  = F + dv * k
```
Runs whenever `nB > 0`, whatever force types the instance has. PROVEN. (`particle_sim_units.md` §5 says
blasts exist only for effects with a wind force; if so, that is enforced by whoever sets bits 4–7, not
here.)

### 3.5 Drag finish and integration (`0x00877D87`–`0x00877EDA`)

```
if 0.0 < wsum:  c = fl(wsum * c)                 // test ah,0x41: NaN, 0, negative -> unchanged
speed = fl(len3(p.vel))                          // [B+0x30]
if S_mass < (c * dt) * speed:                    // product ext, unrounded; ordered
    c = fl( S_mass / (dt * speed) )              // ext product, one rounding
F  = F - (p.vel * c) * speed                     // scale3, scale3, sub3 (SSE)
h  = fl( (dt / S_mass) / (((c * dt) / S_mass) + 1.0) )      // all ext
p.vel = p.vel + F * h                            // scale3, add3, copy3 -> write
p.age = fl(p.age + dt)                           // write
p.frame = (u8)(((int)p.frame + inc) % (int)def.wrap)        // idiv; write
p.pos = p.pos + p.vel * dt                       // new velocity; scale3 (xmm0 = dt), add3, copy3 -> write
tail-jump bounds(entry, &p.pos)
```
`F·h` uses the rounded `h`; the position step uses the stored (rounded) new velocity: semi-implicit Euler.
`def.wrap == 0` executes `idiv` by zero: #DE, a crash (`0x00877EAF`). PROVEN.

### 3.6 Rounding map (port fidelity)

| Quantity | Kept as | Evidence |
|---|---|---|
| `a01`, `x = a01·60`, every `S`, `r` (all forces/blasts), `t`, `fl(1−t)`, falloff, `a`, `k`, `s` (gravity), `speed`, `h`, `c` after each update, `wsum`, lerp result | rounded to f32 (stored then reloaded) | `fstp m32` at each site above |
| `U` | ext, and an f64 copy | `0x008769A3`, `0x008779CD` |
| `var·U` | rounded to f32 before `+ base` | e.g. `0x008769AF` |
| lerp numerator, denominator, quotient | ext, one rounding at the end | `0x00876AC1`–`0x00876AE0` |
| `fsqrt` results inside `wsum`, the `r³+1` and `r²+1` denominators, `(S·a)` numerators, the drag clamp product, `h`'s sub-terms | ext | §3.3–3.5 |
| drag `d·ampl` before `+ c` | ext | `0x00877034` |
| resampled `a01·−99` before truncation | ext, then f64 in `__ftol2_sse` | `0x00876908`, `0x009EE792` |
| vec3 helpers, `1/len` in normalize, `len3`'s sum of squares | SSE f32 | §2.7 |
| `pow` | f64 inside, f32 result | `0x00466016`–`0x00466023` |

---

## 4. Outputs, in program order

| # | Address written | Value | At | Grade |
|---|---|---|---|---|
| 1 | `scratch + idx·0x20 + 0x18` (u8) | 1 (also written by the caller at `0x00877FFD`) | `0x00876888` | PROVEN |
| 2 | `p+0x1C` | `a01` | `0x008768C1` | PROVEN |
| 3 | `p+0x0C..0x14` | new velocity (x87 copy, x then y then z) | `0x00877E84` → `0x00401780` | PROVEN |
| 4 | `p+0x18` | `fl(age + dt)` | `0x00877EA4` | PROVEN |
| 5 | `p+0x21` (u8) | `(frame + inc) % wrap` | `0x00877EBA` | PROVEN |
| 6 | `p+0x00..0x08` | new position (x87 copy) | `0x00877EDA` → `0x00401780` | PROVEN |
| 7 | `scratch + idx·0x20 + 0x0C/0x10/0x14` | per-axis max with the new position | `0x0040B1BA`, `0x0040B1CA`, `0x0040B1DA` | PROVEN |
| 8 | `scratch + idx·0x20 + 0x00/0x04/0x08` | per-axis min with the new position | `0x0040B1EC`, `0x0040B1FF`, `0x0040B213` | PROVEN |

Everything else written is the function's own stack frame. Nothing else in `p`, `inst`, `def`, the curve
table or any global is written. PROVEN (every memory-destination instruction in `0x00876840`–`0x00877EEF`
targets `esp`-relative slots except the eight rows above).

The scratch entry layout `{min.xyz +0, max.xyz +0xC, alive u8 +0x18}` per instance index, 0x20 bytes,
0x300 entries per CPU block of 0x6000, is INFERRED from these writes; who resets it each frame and who merges
the per-CPU copies into `0x0140A5F8` is not in this function (open, `particle_sim_units.md` §11).

---

## 5. What a detour at this hook point cannot reproduce exactly, and non-determinism

1. **x87 precision.** Results depend on the x87 precision-control field at run time, which this function
   inherits. `IDirect3D9::CreateDevice` is called with `BehaviorFlags = 0x44` or `0x24`
   (`FUN_00754E90`, decomp: `(-(uint)((bVar2 & 0x10) != 0) & 0xffffffe0) + 0x44`), i.e. `HARDWARE_ or
   SOFTWARE_VERTEXPROCESSING | MULTITHREADED`, **without `D3DCREATE_FPU_PRESERVE` (0x2)**. PROVEN (decomp
   of the call; the flag arithmetic). Documented D3D9 behaviour is to set 24-bit precision on the thread
   that creates the device. **Measured under CrossOver (Wine on Rosetta 2), 2026-12-04:** the profiler's
   `fpu` log reads the main thread, which runs every FXPhysics job, at control word `0x027F` (53-bit,
   nearest) in RunFrame and JobWait, and briefly `0x037F` (64-bit) between them; the game's second Pimp
   worker reads `0x007F` (24-bit). PROVEN for that platform. On Windows hardware the main thread's
   precision is not measured (open, Q2); the detour reads the control word on every call and runs the port
   only at 53- or 24-bit, rounding to nearest.
   - At PC = 24 every x87 result is rounded to a 24-bit significand with a 15-bit exponent. An SSE f32 port
     with the same operation order then matches bit for bit, except where an intermediate leaves the f32
     exponent range (overflow to inf, or a subnormal that x87 keeps normal and rounds twice on store).
     INFERRED.
   - At PC = 53 the "ext" cells of §3.6 need f64 arithmetic to match. INFERRED.
   - This also decides the resampled index: `a01·99` is exact in ≥ 31 bits; at PC = 24 it is rounded to
     24 bits before truncation, which can move `trunc` across an integer. INFERRED.
   - A second consumer on the Pimp worker (an idea in the audit, §8 there) would run on a thread whose
     precision D3D did not set: its results could differ from the main thread's. INFERRED.
2. **D3DX.** `D3DXVec3TransformCoord/Normal` pick a CPU-specific path inside `d3dx9_36.dll`; their rounding
   is not visible from this image. Calling the same IAT entries (`0x00B05654`, `0x00B05658`) from the port
   reproduces them exactly. Only the local-vortex branch uses them.
3. **`pow`.** `__libm_sse2_pow` (IAT `0x00B052BC`) takes and returns doubles in `xmm0`/`xmm1`, not a C ABI
   a Rust `extern` can declare; a port either calls it through an asm shim (exact) or uses its own `powf`
   (not bit-exact). Only local attractors and local vortices use it.
4. **`fsqrt` vs `sqrtss`.** `len3` sums in SSE f32 and takes the root in x87; at PC = 24, `fsqrt` of an
   f32 rounds to the same f32 as `sqrtss` (INFERRED); at PC = 53/64 the root is kept wider wherever it is
   not stored (`wsum`, the softening denominators use the stored `r`, so only `wsum` keeps a wide root).
5. **x87 copies.** `copy3` turns an SNaN into a QNaN; a port that copies with integer or SSE moves keeps the
   SNaN. Edge case only.
6. **`idiv` by a zero `wrap`** faults (#DE). A port must either fault the same way or define something
   else; the original has no defined result.
7. **Null curve table.** A set has-curve bit on any factor slot with the empty `E+0x40` table faults in the
   original (§2.5).
8. **State outside the function that the port must leave alone:** the caller's visited array and its
   `&{instBase, idx}` pair (written by `FUN_00877F10`, not here); the alive flag is written twice (caller and
   callee), so a port of the callee alone keeps the caller's write.

**Non-determinism.** None inside the function: no RNG (all variance comes from the stored `r`), no clock
read (only the `dt` argument), no thread or timing dependence. The only ambient inputs are the x87
control word (item 1), MXCSR rounding/FTZ/DAZ for the SSE helpers (not set here; unread who sets them), and
the `.data` globals `0xD2D898` (60.0) and `0xDFDB5C` (−1.0), for which no store was found. `dt` itself is a
variable frame time (`particle_sim_units.md` §2).

---

## 6. Cross-check against `particle_sim_units.md` and `fx_sim.rs`

| Claim | Doc / port says | Machine code | Verdict |
|---|---|---|---|
| Per-particle factors | `S = value + var·U` (§5) | `value` is replaced by a curve read keyed on the particle's `a01` when flag bit 4 is set: linear at `fl(a01·60)`, or resampled sample `pool[start + trunc(99·a01)]` | Doc and `fx_sim::Factor` omit the curve. Harmless only if the bit is never set in retail (§2.5, §8, Q1) |
| Resampled read | "index `99·age01`, linear between samples, capped 99" (§3, `FUN_00490D90`; `fx_sim::Resampled::at` lerps and clamps) | No lerp, no cap, truncation of the x87 product | Differs (for this function) |
| `a01` with `life == 0` | `fx_sim`: 1.0 | `0/0` = NaN, stored to `p+0x1C` | Differs |
| Frame update | doc: `(frame + (dt > 0)) % wrap`; `fx_sim`: `+1`, skipped when `wrap == 0` | doc form; `wrap == 0` faults | Doc agrees; `fx_sim` differs at `wrap == 0` and `dt <= 0` (it returns early on `dt <= 0`, so only the `wrap` case matters) |
| Range test | `fx_sim`: `r <= range` | skip iff `range < r` (ordered) | Same except NaN |
| Drag | doc: `ampl·r²·π` built by `FUN_0048A820`; `fx_sim` folds it per step | reads `R+0xA8` as the coefficient | Agrees (different data model) |
| Wind | doc: from the global at `0xE7ADFC` | reads `R+0x8C`, `R+0xA8` only | Agrees: the global is read by the rebuild, not here |
| Blasts | doc: only for effects with a wind force | applied whenever `nB > 0` | Not a contradiction; the gate is elsewhere |
| Integration, drag clamp, `wsum`, attractor/vortex forms, `U`, softening 1.0, `x'.x` in Z, gravity `(0,−1,0)·ampl·S·m` | doc §5–6, `fx_sim` | as in §3 | Agree |
| Kill before step | doc and `fx_sim` | done by the caller (`0x00877F32`) | Agree |
| Precision | `fx_sim` uses f32 throughout | x87 with ambient PC (§5.1) | Matches only at PC = 24 |

---

## 7. Open questions, and the read that settles each

| # | Question | Read that settles it |
|---|---|---|
| Q1 | Can any factor slot (`def+0x168/0x17C/0x190/0x1A4/0x1B8/0x1CC`) have flag bit `0x04` set in retail, given the `E+0x40` table is empty? Not in the 35 live emitters of two dumps (§8); unknown for the rest of the content | Static: read `FUN_00492AF0`'s call sites of `0x00493620` (the `+0x40` loader) and which attributes reach them; data: scan every EFCT ATRB curve flag of those six hashes across the shipped WADs |
| Q2 | The x87 precision-control value on the thread that runs FXPhysics | Live: one `fnstcw` read at `0x00876840` entry (a probe, not a debugger session), or read the control word from a thread context in a full-memory dump of the main thread |
| Q3 | MXCSR (FTZ/DAZ/rounding) on that thread | Same probe: `stmxcsr` at entry |
| Q4 | Bit-exact behaviour of `D3DXVec3TransformCoord/Normal` (does `TransformCoord` divide by `w` with `divss` or a reciprocal?) | Disassemble `d3dx9_36.dll` (the version the game loads); or avoid the question by calling the IAT entries |
| Q5 | Maximum force count per instance (layout fits 8) and blast count (doc: 4) | Static: `FUN_0048A820` (force rebuild) and the writer of `+0x804` bits 4–7 (`FUN_004B0D30` per the doc) |
| Q6 | Whether `def.wrap` (`+0x204`) can be 0 (never in the 35 live emitters, §8) | Static: `0x00493020` (`wrap = byte(scale·n)`, doc §1) for `scale·n` < 1 or a multiple of 256; data: scan `scale` and frame counts |
| Q7 | Who resets the scratch `min/max/alive` each frame and merges the per-CPU copies | Static: `FUN_0082C190`, `FUN_0082C990`, `FUN_0082CFE0`; or a HW-write watch on `0x0140A5F8` |
| Q8 | That `arg3 = [block+4]` is the same 0x210 object `particle_sim_units.md` documents (only the offsets agree) | Static: the block constructor (`FUN_0082D040` FXAlloc path) |
| Q9 | Whether retail data can reach `life == 0` (NaN `a01`, §3.1); none of 7,845 live particles had it (§8) | Static: `0x0048C81B` clamps life to ≥ 0 (doc §1), so 0 is reachable when `life + lifevar·(1−2u) ≤ 0`; a data scan of `life`/`lifevar` pairs settles whether it happens |
| Q10 | Attractor, local vortex and blast paths were never seen live (§8) | A dump or probe capture in a scene with those effects (an explosion for blasts per the doc's `FUN_004B0D30`); compare one particle's step against §3 |

---

## 8. Dump scan of the live definitions

A walk of the FXPhysics ring (`*(0x01585500)` → records at `base + 0x20·(i+1)`, count at
`base+0x18`) read, for each record, the block, `def`, the curve table, every particle and every
instance its particles reference, from the minidump's Memory64 list; its first read was checked
byte-for-byte against `mercs2_probe dump-read … 0x01583500 32`.
All PROVEN for these two dumps (`20261021_chris-jacobs-{mid-mission,flying-winch}.dmp`), 35 records,
7,845 particles, 253 instance references:

| Check | Result |
|---|---|
| `arg5` table | every record: `[curves−0x40]` = vtable `0x00BAC1D8`, headers = 0, pool = 0 (empty `E+0x40` table) |
| Factor flags (`+0x168 … +0x1CC`) | only values 0 and 1 seen; bit `0x04` (has curve) never set, so every lookup takes the `value` path |
| `def.wrap` (`+0x204`) | 1, 2, 4, 9, 14, 15, 21, 28, 30, 64, 90, 240; never 0 |
| `life == 0` / NaN `age01` | 0 / 0 particles |
| Force types seen | 0 wind, 1 gravity, 2 drag, 4 vortex (all non-local). No attractor (3), no local vortex |
| Forces per instance | max 5 |
| Blasts (`+0x804` bits 4–7) | 0 in every instance |
| `dt` (`record+0x18`) | 0.02136 (mid-mission), 0.01619 (flying-winch); same for every record of a run |

So in these scenes the live path is: no curve reads, wind, gravity, drag, non-local vortex, integration.
The `pow`, D3DX, attractor, local-vortex, blast and curve-lookup paths are unexercised by this data and
rest on the static reading alone.

---

## 9. Where the Ghidra decomp misleads

- It types the function `__thiscall` with five stack parameters, which implies callee cleanup; the code
  returns through `FUN_0040B1B0`'s plain `ret` and the caller pops (§1).
- It drops the x87 data flow: the resampled branch shows `FUN_009ee780()` with no index use, the force
  cases show bare `FUN_00407a60()` calls with no scalar, and `local_178` (the frame increment) is reused
  for a falloff temporary. None of the formulas in §3 can be read from it.
- It labels `0x00466000` with no arguments; the arguments are in `xmm0`/`xmm1` (§2.7).
