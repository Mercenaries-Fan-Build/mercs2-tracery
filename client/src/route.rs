//! Job routing: running chosen Pimp jobtypes on extra worker threads instead of on the thread that
//! dequeued them.
//!
//! The game's job loops (`0x00876400` and the wait `0x008765CF`) take a 96-byte job from a ring, point the
//! thread's TLS+0xC at it, call `handler(job[2])`, and only then read `job[1]`, the completion counter, and
//! add 1 to it when it is not null. A routed job's trampoline ([`forward`]) copies the 96 bytes, writes 0
//! over the ring copy's counter, and queues the copy: the game's loop then skips its add, and the worker
//! that runs the copy ([`run`]) points its own TLS+0xC at the copy, calls the handler, and makes the one
//! add. No transient value is ever written to a counter, so whatever reads them (the wait's
//! `fence[0] == fence[1]`, the job graph's releases) sees the same sequence as without routing, only later.
//!
//! A worker that waits on sub-jobs runs queued jobs until the wait is satisfied ([`wait_draining`]), as the
//! game's wait runs its own CPU's queues. Workers carry their own Pimp CPU index (2 and up), so every
//! per-CPU structure a routed jobtype touches must have that many slots: [`ROUTABLE`] lists the jobtypes
//! whose reads have been checked, with the highest CPU index each tolerates and the check ([`Guard`]) that
//! stands in for what the reading left open. Every build routes them: the addresses come from
//! `mercs2_formats::profiler_sites` signatures, which fail loudly on a build they do not fit.
//!
//! A routed job runs in the floating-point modes of the thread that dequeued it ([`Job::modes`]): the
//! main thread and the game's worker run in different x87 precisions, and a job's results depend on the
//! one it runs in. The worker's own modes come back after the job, so a job run inside another's nested
//! wait leaves the outer job's modes as they were.

use mercs2_formats::profiler_sites::{PoseJob, RayJobs};
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

/// The bytes of a ring element: a job and its inline parameters.
pub const JOB_BYTES: usize = 0x60;
/// The completion counter's offset in a job.
pub const FENCE_AT: usize = 4;
/// The first Pimp CPU index of an extra worker: 0 is the main thread, 1 the game's worker.
pub const FIRST_WORKER_CPU: u32 = 2;
/// The most extra workers: CPU indices 2..=9.
pub const MAX_WORKERS: u32 = 8;

/// The check a routed jobtype's jobs pass before a worker takes them; a job that fails it ends the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// The ray jobs ([`ray_check`]): each job's hit record must lie in the hit table. A ray past the
    /// table's capacity is refused by the game but still gets a job, at an index another job also has.
    RayInHitTable,
    /// The pose jobs ([`pose_check`]): no two jobs of a batch may run on one object.
    DistinctPoseObjects,
}

/// A jobtype whose code has been read for per-CPU and shared state, and the highest Pimp CPU index it
/// tolerates.
pub struct Routable {
    pub hash: u32,
    pub max_cpu: u32,
    pub guard: Guard,
    /// Where the analysis is written down.
    pub evidence: &'static str,
}

/// The jobtype of the ray jobs.
pub const RAY_JOBTYPE: u32 = 0xbd13_01ec;
/// The jobtype of the pose jobs.
pub const POSE_JOBTYPE: u32 = 0x156b_bfa2;

/// The jobtypes that may be routed. A jobtype is listed only once its code is read.
pub const ROUTABLE: &[Routable] = &[
    Routable {
        hash: POSE_JOBTYPE,
        max_cpu: FIRST_WORKER_CPU + MAX_WORKERS - 1,
        guard: Guard::DistinctPoseObjects,
        evidence: "docs/reverse_engineer/job_routing_safety_audit.md: jobs 5 and 15",
    },
    Routable {
        hash: RAY_JOBTYPE,
        max_cpu: FIRST_WORKER_CPU + MAX_WORKERS - 1,
        guard: Guard::RayInHitTable,
        evidence: "docs/reverse_engineer/job_routing_safety_audit.md: jobs 5 and 15",
    },
];

/// The entry of a routable jobtype.
pub fn routable(hash: u32) -> Option<&'static Routable> {
    ROUTABLE.iter().find(|r| r.hash == hash)
}

/// The field of a ray job: its first parameter pair `{size, pointer}`, the ray's hit record.
const RAY_RECORD_SIZE_AT: usize = 0x1c;
const RAY_RECORD_AT: usize = 0x20;

/// Check one ray job (`job`): its fence is its manager's ray counter, so `fence - r.counter` is the manager,
/// and its hit record must lie whole in the manager's hit table. The game refuses a ray at the table's
/// capacity but still counts it in its batch, so the next batch's rays reuse indices and land past the
/// table; their jobs would write where other jobs write, and the wait for them returns early.
pub fn ray_check(job: &[u8; JOB_BYTES], r: RayJobs) -> Result<(), String> {
    let word = |at: usize| u32::from_le_bytes(job[at..at + 4].try_into().expect("4 bytes"));
    let fence = word(FENCE_AT);
    let manager = fence.wrapping_sub(r.counter);
    let (size, record) = (word(RAY_RECORD_SIZE_AT), word(RAY_RECORD_AT));
    let (start, end) = (manager.wrapping_add(r.table), manager.wrapping_add(r.table_end));
    if record < start || record.checked_add(size).is_none_or(|e| e > end) {
        return Err(format!(
            "a ray job's hit record {record:#x} ({size:#x} bytes) is not inside its manager's hit table {start:#x}..{end:#x} \
             (manager {manager:#x} from the fence {fence:#x}): the game's ray table was full this frame, so two ray jobs \
             share a record and the wait for them can return while they still run"
        ));
    }
    Ok(())
}

/// Check one pose job, job `i` of its batch: `object(k)` reads the batch's object `k`. The job's object must
/// differ from every earlier job's; the earlier ones were all stored before job `i` was queued.
pub fn pose_check(i: u32, p: PoseJob, object: impl Fn(u32) -> u32) -> Result<(), String> {
    let mine = object(i);
    for k in 0..i {
        if object(k) == mine {
            return Err(format!(
                "pose jobs {k} and {i} of one batch run on the same object {mine:#x} (array {:#x}): routed, they would run on it at once",
                p.objects
            ));
        }
    }
    Ok(())
}

/// Check a configuration: every routed jobtype is in [`ROUTABLE`] and tolerates the highest CPU index of
/// `workers` workers, and routing has workers to route to.
pub fn check(workers: u32, routed: &[u32]) -> Result<(), String> {
    if workers > MAX_WORKERS {
        return Err(format!("job_workers = {workers}; at most {MAX_WORKERS}"));
    }
    if workers == 0 && !routed.is_empty() {
        return Err("route_jobtypes names jobtypes but job_workers = 0 leaves no thread to run them".into());
    }
    let top = FIRST_WORKER_CPU + workers.saturating_sub(1);
    for &h in routed {
        let r = ROUTABLE.iter().find(|r| r.hash == h).ok_or_else(|| format!("jobtype {h:#010x} has not been checked for routing (route::ROUTABLE)"))?;
        if workers > 0 && top > r.max_cpu {
            return Err(format!(
                "jobtype {h:#010x} tolerates Pimp CPU indices up to {} ({}); job_workers = {workers} uses up to {top}",
                r.max_cpu, r.evidence
            ));
        }
    }
    Ok(())
}

/// A routed job: its slot (for its zone), handler, argument, a copy of its 96 bytes, and the floating-point
/// modes it runs in: the x87 control word and MXCSR of the thread that dequeued it.
pub struct Job {
    pub slot: usize,
    pub handler: usize,
    pub arg: usize,
    pub bytes: [u8; JOB_BYTES],
    pub modes: (u16, u32),
}

impl Job {
    pub fn fence(&self) -> u32 {
        u32::from_le_bytes(self.bytes[FENCE_AT..FENCE_AT + 4].try_into().expect("4 bytes"))
    }
}

/// The routed jobs not yet taken by a worker.
pub struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

impl Queue {
    pub const fn new() -> Self {
        Queue { jobs: Mutex::new(VecDeque::new()), ready: Condvar::new() }
    }

    pub fn push(&self, j: Job) {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).push_back(j);
        self.ready.notify_one();
    }

    pub fn try_pop(&self) -> Option<Job> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).pop_front()
    }

    /// The next job, waiting for one.
    pub fn pop(&self) -> Job {
        let mut q = self.jobs.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(j) = q.pop_front() {
                return j;
            }
            q = self.ready.wait(q).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub fn len(&self) -> usize {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

/// What running a job needs from the thread: the game's per-thread "current job" (TLS+0xC), the call, and
/// the completion add.
pub trait Env {
    fn set_current_job(&self, job: *mut u8);
    /// # Safety
    /// `handler` must be a job handler.
    unsafe fn call(&self, handler: usize, arg: usize);
    fn complete(&self, fence: u32);
    fn yield_now(&self);
    /// This thread's x87 control word and MXCSR.
    fn modes(&self) -> (u16, u32);
    fn set_modes(&self, modes: (u16, u32));
}

/// The ring element at `slot_bytes` (the one the dequeuing loop points TLS+0xC at).
///
/// # Safety
/// `slot_bytes` must point at a live ring element of [`JOB_BYTES`] bytes.
pub unsafe fn job_bytes(slot_bytes: *const u8) -> [u8; JOB_BYTES] {
    let mut bytes = [0u8; JOB_BYTES];
    unsafe { core::ptr::copy_nonoverlapping(slot_bytes, bytes.as_mut_ptr(), JOB_BYTES) };
    bytes
}

/// Queue the job at `slot_bytes` (the ring element the dequeuing loop points TLS+0xC at) for a worker, to
/// run in `modes`, and null the ring element's completion counter so the loop does not add to it.
///
/// # Safety
/// `slot_bytes` must point at a live ring element of [`JOB_BYTES`] bytes.
pub unsafe fn forward(q: &Queue, slot_bytes: *mut u8, slot: usize, handler: usize, arg: usize, modes: (u16, u32)) {
    let bytes = unsafe { job_bytes(slot_bytes) };
    unsafe { slot_bytes.add(FENCE_AT).cast::<u32>().write_unaligned(0) };
    q.push(Job { slot, handler, arg, bytes, modes });
}

/// Run a routed job on this thread: the job's copy is the current job while its handler runs in the job's
/// modes, then the thread's own modes come back and the job's counter gets the add.
///
/// # Safety
/// `j.handler` must be a job handler.
pub unsafe fn run(env: &impl Env, mut j: Job) {
    let own = env.modes();
    env.set_modes(j.modes);
    env.set_current_job(j.bytes.as_mut_ptr());
    unsafe { env.call(j.handler, j.arg) };
    env.set_current_job(core::ptr::null_mut());
    env.set_modes(own);
    let fence = j.fence();
    if fence != 0 {
        env.complete(fence);
    }
}

/// Wait on a worker until `done()`, running queued jobs meanwhile.
///
/// # Safety
/// Every queued job's handler must be a job handler.
pub unsafe fn wait_draining(env: &impl Env, q: &Queue, done: impl Fn() -> bool) {
    while !done() {
        match q.try_pop() {
            Some(j) => unsafe { run(env, j) },
            None => env.yield_now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn a_configuration_routes_only_checked_jobtypes_within_their_cpu_range() {
        assert!(check(1, &[]).is_ok());
        assert!(check(0, &[]).is_ok());
        assert!(check(9, &[]).unwrap_err().contains("at most 8"));
        assert!(check(0, &[0x1234]).unwrap_err().contains("no thread"));
        assert!(check(1, &[0xecae_d415]).unwrap_err().contains("not been checked"));
        assert!(check(8, &[POSE_JOBTYPE, RAY_JOBTYPE]).is_ok(), "both tolerate every worker");
    }

    /// A ray job of the manager at `manager` (offsets of the retail build) with its hit record at `record`.
    fn ray_job(manager: u32, record: u32) -> [u8; JOB_BYTES] {
        let mut j = [0u8; JOB_BYTES];
        j[FENCE_AT..FENCE_AT + 4].copy_from_slice(&(manager + 0x5c8b0).to_le_bytes());
        j[RAY_RECORD_SIZE_AT..RAY_RECORD_SIZE_AT + 4].copy_from_slice(&0x110u32.to_le_bytes());
        j[RAY_RECORD_AT..RAY_RECORD_AT + 4].copy_from_slice(&record.to_le_bytes());
        j
    }

    #[test]
    fn a_ray_job_past_the_hit_table_fails_its_check() {
        let r = RayJobs { count: 0x20008, counter: 0x5c8b0, table: 0x32060, table_end: 0x54060 };
        let m = 0x2023_7f20;
        assert!(ray_check(&ray_job(m, m + 0x32060), r).is_ok(), "index 0");
        assert!(ray_check(&ray_job(m, m + 0x32060 + 0x1ff * 0x110), r).is_ok(), "index 511, the last");
        let e = ray_check(&ray_job(m, m + 0x32060 + 0x200 * 0x110), r).unwrap_err();
        assert!(e.contains("hit record 0x2028bf80 (0x110 bytes) is not inside its manager's hit table 0x20269f80..0x2028bf80"), "{e}");
        assert!(e.contains("manager 0x20237f20 from the fence 0x202947d0"), "{e}");
        assert!(ray_check(&ray_job(m, m + 0x3205f), r).is_err(), "before the table");
        assert!(ray_check(&ray_job(m, 0xffff_fff0), r).is_err(), "a record whose end wraps");
    }

    #[test]
    fn a_pose_batch_with_one_object_twice_fails_at_the_second_job() {
        let p = PoseJob { objects: 0xe8b280, records: 0xe8c220, outputs: 0x127cec0 };
        let objs = [0x100, 0x200, 0x300, 0x200];
        let at = |k: u32| objs[k as usize];
        for i in 0..3 {
            assert!(pose_check(i, p, at).is_ok(), "job {i}");
        }
        let e = pose_check(3, p, at).unwrap_err();
        assert!(e.contains("pose jobs 1 and 3 of one batch run on the same object 0x200 (array 0xe8b280)"), "{e}");
    }

    #[test]
    fn a_routed_job_runs_in_its_modes_and_the_worker_gets_its_own_back() {
        struct ModesEnv(std::cell::RefCell<Vec<(u16, u32)>>, std::cell::Cell<(u16, u32)>);
        impl Env for ModesEnv {
            fn set_current_job(&self, _: *mut u8) {}
            unsafe fn call(&self, _: usize, _: usize) {
                self.0.borrow_mut().push(self.1.get());
            }
            fn complete(&self, _: u32) {}
            fn yield_now(&self) {}
            fn modes(&self) -> (u16, u32) {
                self.1.get()
            }
            fn set_modes(&self, m: (u16, u32)) {
                self.1.set(m);
            }
        }
        let env = ModesEnv(Default::default(), std::cell::Cell::new((0x007f, 0x1f80)));
        let job = Job { slot: 0, handler: 0, arg: 0, bytes: [0; JOB_BYTES], modes: (0x027f, 0x1f80) };
        unsafe { run(&env, job) };
        assert_eq!(*env.0.borrow(), [(0x027f, 0x1f80)], "the handler ran in the dequeuing thread's modes");
        assert_eq!(env.1.get(), (0x007f, 0x1f80), "the worker's own modes are back");
    }

    /// The model's handlers: each job records how many times it ran.
    static RAN: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];
    unsafe extern "C" fn handler(arg: usize) {
        RAN[arg].fetch_add(1, Ordering::SeqCst);
        if arg % 3 == 0 {
            std::thread::yield_now();
        }
    }

    /// Fences addressed by id (the 32-bit game stores a pointer; ids keep the model 64-bit clean):
    /// `[done, expected]`, and every value `done` ever took.
    struct Fences {
        pairs: Vec<[AtomicU32; 2]>,
        seen: Mutex<Vec<Vec<u32>>>,
    }

    struct ModelEnv(Arc<Fences>);
    impl Env for ModelEnv {
        fn set_current_job(&self, _: *mut u8) {}
        unsafe fn call(&self, h: usize, arg: usize) {
            let f: unsafe extern "C" fn(usize) = unsafe { core::mem::transmute(h) };
            unsafe { f(arg) }
        }
        fn complete(&self, fence: u32) {
            let id = fence as usize - 1;
            let now = self.0.pairs[id][0].fetch_add(1, Ordering::SeqCst) + 1;
            self.0.seen.lock().unwrap()[id].push(now);
        }
        fn yield_now(&self) {
            std::thread::yield_now();
        }
        fn modes(&self) -> (u16, u32) {
            (0x027f, 0x1f80)
        }
        fn set_modes(&self, _: (u16, u32)) {}
    }

    /// The game's dispatch, modelled: point at the slot, call the table entry (here: route every second job,
    /// run the rest), then read the slot's counter and add when it is not null.
    #[test]
    fn routed_jobs_complete_their_fence_exactly_once() {
        const JOBS: usize = 60;
        const GROUPS: usize = 6;
        let fences = Arc::new(Fences {
            pairs: (0..GROUPS).map(|_| [AtomicU32::new(0), AtomicU32::new((JOBS / GROUPS) as u32)]).collect(),
            seen: Mutex::new(vec![Vec::new(); GROUPS]),
        });
        let q = Arc::new(Queue::new());
        let workers: Vec<_> = (0..3)
            .map(|_| {
                let (q, f) = (q.clone(), fences.clone());
                std::thread::spawn(move || {
                    let env = ModelEnv(f.clone());
                    // Each worker waits for every group, draining the queue, as a nested wait would.
                    for g in 0..GROUPS {
                        unsafe {
                            wait_draining(&env, &q, || f.pairs[g][0].load(Ordering::SeqCst) == f.pairs[g][1].load(Ordering::SeqCst))
                        };
                    }
                })
            })
            .collect();
        let env = ModelEnv(fences.clone());
        for job in 0..JOBS {
            let mut ring = [0u8; JOB_BYTES];
            let fence = (job % GROUPS + 1) as u32;
            ring[FENCE_AT..FENCE_AT + 4].copy_from_slice(&fence.to_le_bytes());
            ring[8..12].copy_from_slice(&(job as u32).to_le_bytes());
            if job % 2 == 0 {
                unsafe { forward(&q, ring.as_mut_ptr(), 0, handler as unsafe extern "C" fn(usize) as usize, job, (0x027f, 0x1f80)) };
            } else {
                unsafe { handler(job) };
            }
            let after = u32::from_le_bytes(ring[FENCE_AT..FENCE_AT + 4].try_into().unwrap());
            if after != 0 {
                env.complete(after);
            }
        }
        for w in workers {
            w.join().unwrap();
        }
        for (j, r) in RAN.iter().take(JOBS).enumerate() {
            assert_eq!(r.load(Ordering::SeqCst), 1, "job {j} ran once");
        }
        let seen = fences.seen.lock().unwrap();
        for (g, s) in seen.iter().enumerate() {
            let expected = (JOBS / GROUPS) as u32;
            assert_eq!(s.len() as u32, expected, "group {g}: one add per job");
            assert!(s.iter().all(|&v| v <= expected), "group {g} never passes expected: {s:?}");
            assert_eq!(*s.iter().max().unwrap(), expected, "group {g} reaches expected");
        }
        assert_eq!(q.len(), 0);
    }
}
