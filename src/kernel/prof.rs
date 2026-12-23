//! Where a rebuild, export or interference check spends its time, on stderr when `CAD_TIME` is set:
//! exclusive wall time per kind of work (booleans, validity checks, meshing, naming, …), see `ExProf` in
//! extra.hxx. `tools/bench/kernel_bench.py` sums it up.

use opencascade_sys::extra as ex;

pub fn on() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("CAD_TIME").is_some());
    *ON
}

/// Charges the time until it is dropped to `what` (less what scopes inside it take).
pub struct Scope(bool);

pub fn scope(what: &str) -> Scope {
    if on() {
        ex::ex_prof_push(what);
    }
    Scope(on())
}

impl Drop for Scope {
    fn drop(&mut self) {
        if self.0 {
            ex::ex_prof_pop();
        }
    }
}

/// Print what was measured since the last report: `[time] <what> <wall s> <CPU s> | <part>=<s>/<count> …`.
pub fn report(what: &str, wall: std::time::Duration, cpu0: f64) {
    if !on() {
        return;
    }
    let parts: Vec<String> = ex::ex_prof_take()
        .lines()
        .filter_map(|l| {
            // "<name> <seconds> <count>", the name may have spaces
            let mut w = l.rsplitn(3, ' ');
            let (n, s, name) = (w.next()?, w.next()?.parse::<f64>().ok()?, w.next()?);
            (s >= 0.0005).then(|| format!("{}={s:.3}/{n}", name.replace(' ', "_")))
        })
        .collect();
    eprintln!("[time] {what} {:.3} {:.3} | {}", wall.as_secs_f64(), cpu() - cpu0, parts.join(" "));
}

/// CPU seconds this process has used, on every thread (0 where that isn't known).
pub fn cpu() -> f64 {
    #[cfg(target_os = "linux")]
    if on() {
        // utime and stime: fields 14 and 15, counted after the name in brackets
        let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let f: Vec<f64> = s.rsplit(')').next().unwrap_or("").split_whitespace().skip(11).take(2).filter_map(|v| v.parse().ok()).collect();
        return f.iter().sum::<f64>() / 100.0;
    }
    0.0
}
