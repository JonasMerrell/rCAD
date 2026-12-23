//! The long request the worker is on (an interference check, an export): what it is doing, how far it is,
//! and whether it was cancelled. Other requests run without one, and none of this touches them.

use std::sync::Mutex;

use opencascade_sys::extra as ex;

static STAGE: Mutex<&'static str> = Mutex::new("");
/// The job running (0: none), and the ids asked to stop, running or not.
static IDS: Mutex<(u64, Vec<u64>)> = Mutex::new((0, vec![]));

/// What a cancelled job fails with.
pub const CANCELLED: &str = "cancelled";

/// Run `f` as job `id` (which `cancel` stops).
pub fn run<T>(id: u64, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    stage("");
    if let Ok(mut i) = IDS.lock() {
        i.0 = id;
        ex::ex_job_start(i.1.contains(&id));
    }
    // tests of cancelling: a job that takes long, and one that doesn't notice that it was cancelled
    match std::env::var("RCAD_TEST_SLOW_JOB").as_deref() {
        Ok("stuck") => std::thread::sleep(std::time::Duration::from_secs(600)),
        Ok(_) => {
            stage("Waiting");
            (0..3000).take_while(|_| !cancelled()).for_each(|_| std::thread::sleep(std::time::Duration::from_millis(20)));
        }
        _ => {}
    }
    let r = f();
    let r = if cancelled() { Err(CANCELLED.into()) } else { r };
    if let Ok(mut i) = IDS.lock() {
        i.0 = 0;
        i.1.retain(|x| *x > id); // (ids only go up)
        ex::ex_job_end();
    }
    r
}

/// Stop job `id`, also when it hasn't started yet. (From any thread.)
pub fn cancel(id: u64) {
    if let Ok(mut i) = IDS.lock() {
        i.1.push(id);
        if i.0 == id {
            ex::ex_job_cancel();
        }
    }
}

pub fn cancelled() -> bool {
    ex::ex_job_cancelled()
}

/// An error once the job is cancelled.
pub fn check() -> Result<(), String> {
    if cancelled() { Err(CANCELLED.into()) } else { Ok(()) }
}

/// The job goes on to something else.
pub fn stage(what: &'static str) {
    if let Ok(mut s) = STAGE.lock() {
        *s = what;
    }
    ex::ex_job_at(0, 0);
}

/// `done` of `total` steps of this stage are done.
pub fn at(done: usize, total: usize) {
    ex::ex_job_at(done as i32, total as i32);
}

/// The stage, and how far it is: (done, total), total 0 when that isn't known.
pub fn now() -> (&'static str, i32, i32) {
    (STAGE.lock().map(|s| *s).unwrap_or(""), ex::ex_job_done(), ex::ex_job_total())
}
