# Job routing

The profiler can run chosen Pimp jobtypes on extra worker threads (`job_workers`, `route_jobtypes` in
`mercs2_profiler.ini`) instead of on the thread that dequeued them. `client/src/route.rs` holds the logic,
`client/src/pool.rs` the Windows side. Addresses below are v1.0 (`mercs2_unpacked.exe` layout); the profiler
finds them through `mercs2_formats::profiler_sites`.

## What a routed job sees

- **Its job.** The worker runs a copy of the 96-byte ring element, points its TLS `+0xC` at it, and makes the
  one completion add. The ring copy's counter is zeroed, so the game's loop skips its add.
- **Its CPU index.** Workers are Pimp CPUs 2 to 9. Every per-CPU structure the jobtype touches must hold that
  many entries (`Routable::max_cpu`).
- **Its floating-point modes.** The x87 control word and MXCSR of the thread that dequeued it. The main
  thread runs at 53-bit precision and the game's worker at 24-bit, and results depend on the mode. The
  worker's own modes come back after the job.
- **Havok thread memory.** Before its first job, each worker calls the game's attach `0x4132A0`
  (`Site::ThreadAttach`), which the game itself calls on its main thread only. The worker then checks that
  the arena and monitor TLS slots (index globals `0xDFE750`, `0xDFE754`) are set.
- **SecuROM VM contexts.** v1.0 runs part of the ray-cast constructor in the SecuROM VM, which has 10
  contexts per process. The main thread, the game's worker and 8 extra workers make 10. An 11th thread waits
  for a free context.

## Routable jobtypes

Every build routes them. The addresses come from `mercs2_formats::profiler_sites` signatures, and a build
they do not fit fails at start-up naming the site. The analysis is in
`docs/reverse_engineer/job_routing_safety_audit.md` in the notes repo, for v1.0 and v1.1.

| jobtype | handler | what it does | check before routing |
|---|---|---|---|
| `0x156BBFA2` | `0x46A320` (`Site::PoseJob`) | job `i` calls `objects[i]->vtbl[+0x24](&records[i], &outputs[i])`, a model's pose for the frame | `i`'s object differs from every earlier object of the batch |
| `0xBD1301EC` | `0x40B130` | one ray cast; writes its own 0x80-byte result | the job's hit record lies inside its manager's hit table |

Why each check is there:

- **Pose jobs.** Records and outputs are per index, but two indices could hold one object. The object pool is
  keyed by entity, and `0xBAB0F0` objects are always freshly allocated. The 32 reusable objects at `0xE90678`
  (vtable `0xBAC3B8`) are also pose objects, and their bulk release `0x495A30` frees them without clearing
  their pool records. Two jobs on one object would race.
- **Ray jobs.** The game refuses a ray past its 512-record table but still counts it in its batch. The next
  batch then reuses indices past the table, so two jobs share a record, and the expected count falls below
  the jobs pushed: the wait can return while ray jobs still run. The table's bounds are the ray submit's
  operands (`Site::RayJobsArm`); the job's manager is its fence minus the counter's offset.

A failed check ends the game with a message naming the jobs and addresses.

Not covered by a check: while routed pose jobs run, the main thread keeps calling the remaining objects'
submit methods (`+0x20`: `0x474F70`, `0x495610`, `0x4A70E0`, `0x4AC6C0`), and their stores were not
classified against what the running jobs read. A conflict there would show as wrong poses, not as an error.

## Plots

`rays`: the frame's ray count, read from the expected count beside the last ray job's fence. It shows with or
without routing.
