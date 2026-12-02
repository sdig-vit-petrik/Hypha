//! What a supervisor sets up in a child process before it runs: a signal when the parent
//! dies (Linux only: other systems have no parent-death signal), and the child's scheduling
//! (`set_scheduling`, #369).

use std::os::raw::c_int;
#[cfg(target_os = "linux")]
use std::os::raw::c_ulong;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

#[cfg(target_os = "linux")]
/// The signal numbers Linux defines, real-time signals aside: 1 (SIGHUP) to 31 (SIGSYS).
const SIGNALS: std::ops::RangeInclusive<c_int> = 1..=31;

#[cfg(target_os = "linux")]
/// Make the child that `command` spawns get `signal` when this process dies; the spawn
/// fails with `ESRCH` when this process died first.
///
/// # Errors
/// `InvalidInput` for a number that is not a signal.
pub fn set_parent_death_signal(command: &mut Command, signal: c_int) -> std::io::Result<()> {
    if !SIGNALS.contains(&signal) {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    let parent = libc::pid_t::try_from(std::process::id())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::ESRCH))?;
    let hook = move || death_signal_hook(parent, signal);
    // SAFETY: the hook makes only async-signal-safe calls and allocates nothing.
    unsafe { command.pre_exec(hook) };
    Ok(())
}

#[cfg(target_os = "linux")]
/// The pre-exec step: ask for `signal` at the parent's death, then check the parent.
fn death_signal_hook(parent: libc::pid_t, signal: c_int) -> std::io::Result<()> {
    let number = c_ulong::from(signal.unsigned_abs());
    // SAFETY: `PR_SET_PDEATHSIG` takes the signal number as its one argument and sets
    // an attribute of this process alone.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, number) } != 0 {
        // No allocation in the forked child: the raw errno.
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `getppid` has no precondition and cannot fail.
    parent_is(parent, unsafe { libc::getppid() })
}

#[cfg(target_os = "linux")]
/// `Ok` when `actual` is `parent`. An error makes the spawn fail before exec.
fn parent_is(parent: libc::pid_t, actual: libc::pid_t) -> std::io::Result<()> {
    if actual == parent {
        return Ok(());
    }
    // No allocation in the forked child: a raw errno, not a formatted message.
    Err(std::io::Error::from_raw_os_error(libc::ESRCH))
}

/// How the child of a unit is scheduled (#369). `None` and empty leave the default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scheduling {
    /// The nice value, -20 (first) to 19 (last), `setpriority`.
    pub nice: Option<i32>,
    /// The scheduling policy and its priority, `sched_setscheduler`. Linux only.
    pub policy: Option<Policy>,
    /// The CPUs the child may run on, `sched_setaffinity`. Linux only.
    pub cpus: Vec<usize>,
}

/// A scheduling policy of Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// `SCHED_OTHER`, the default time sharing.
    Other,
    /// `SCHED_FIFO` at a priority of 1 to 99.
    Fifo(c_int),
    /// `SCHED_RR` at a priority of 1 to 99.
    RoundRobin(c_int),
}

/// Make the child that `command` spawns run with `scheduling`, set in the child before it
/// runs. A refusal (no privilege for a nice below 0 or a real-time policy, a CPU the system
/// does not have) fails the spawn with the system's error, and the child does not run.
///
/// # Errors
/// `InvalidInput` for a policy or a CPU the platform does not have.
pub fn set_scheduling(command: &mut Command, scheduling: &Scheduling) -> std::io::Result<()> {
    let nice = scheduling.nice;
    #[cfg(target_os = "linux")]
    let (policy, cpus) = (scheduling.policy, linux::cpu_set(&scheduling.cpus)?);
    #[cfg(not(target_os = "linux"))]
    if scheduling.policy.is_some() || !scheduling.cpus.is_empty() {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    let hook = move || {
        if let Some(nice) = nice {
            set_nice(nice)?;
        }
        #[cfg(target_os = "linux")]
        linux::apply(policy, cpus.as_ref())?;
        Ok(())
    };
    // SAFETY: the hook makes only async-signal-safe calls (setpriority, sched_setscheduler,
    // sched_setaffinity) on values built before the fork, and allocates nothing.
    unsafe { command.pre_exec(hook) };
    Ok(())
}

/// Set the nice value of this process; the raw errno on a refusal.
fn set_nice(nice: c_int) -> std::io::Result<()> {
    // SAFETY: `setpriority` of this process (`who` 0) takes the value and has no other
    // precondition; `PRIO_PROCESS` has the platform's type of its `which` argument.
    let result = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::Policy;

    /// The CPU set of `cpus`, built before the fork; `None` for an empty list.
    pub(super) fn cpu_set(cpus: &[usize]) -> std::io::Result<Option<libc::cpu_set_t>> {
        if cpus.is_empty() {
            return Ok(None);
        }
        // SAFETY: an all-zero `cpu_set_t` is the empty set.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let capacity = std::mem::size_of::<libc::cpu_set_t>().saturating_mul(8);
        for &cpu in cpus {
            if cpu >= capacity {
                return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
            }
            // SAFETY: `cpu` is below the capacity of the set, checked above.
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
        Ok(Some(set))
    }

    /// In the child before exec: the policy, then the CPU set.
    pub(super) fn apply(
        policy: Option<Policy>,
        cpus: Option<&libc::cpu_set_t>,
    ) -> std::io::Result<()> {
        if let Some(policy) = policy {
            let (code, priority) = match policy {
                Policy::Other => (libc::SCHED_OTHER, 0),
                Policy::Fifo(priority) => (libc::SCHED_FIFO, priority),
                Policy::RoundRobin(priority) => (libc::SCHED_RR, priority),
            };
            let param = libc::sched_param { sched_priority: priority };
            // SAFETY: `param` lives through the call; pid 0 is this process.
            if unsafe { libc::sched_setscheduler(0, code, &raw const param) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        if let Some(set) = cpus {
            let size = std::mem::size_of::<libc::cpu_set_t>();
            // SAFETY: `set` is a whole `cpu_set_t` and its size is passed; pid 0 is this process.
            if unsafe { libc::sched_setaffinity(0, size, set) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a test asserts the refusal")]
mod tests {
    use super::{Scheduling, set_scheduling};

    #[test]
    fn a_child_runs_at_the_nice_value_and_a_refused_one_does_not_run() {
        let lowered = Scheduling { nice: Some(7), ..Scheduling::default() };
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "ps -o ni= -p $$"]);
        set_scheduling(&mut command, &lowered).expect("a nice value");
        let output = command.output().expect("the child runs");
        let nice: i32 = String::from_utf8_lossy(&output.stdout).trim().parse().expect("ps");
        assert_eq!(nice, 7, "the child runs at nice 7");
        // Raising needs a privilege a test does not have; under root it is allowed.
        let raised = Scheduling { nice: Some(-5), ..Scheduling::default() };
        let mut command = std::process::Command::new("/usr/bin/true");
        set_scheduling(&mut command, &raised).expect("a nice value");
        // SAFETY: `geteuid` has no precondition.
        if unsafe { libc::geteuid() } != 0 {
            let error = command.status().expect_err("no privilege to raise");
            assert_eq!(error.raw_os_error(), Some(libc::EACCES), "{error}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_runs_on_its_cpu_set_and_a_missing_cpu_is_refused() {
        let pinned = Scheduling { cpus: vec![0], ..Scheduling::default() };
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "grep Cpus_allowed_list /proc/self/status"]);
        set_scheduling(&mut command, &pinned).expect("a CPU set");
        let output = command.output().expect("the child runs");
        let line = String::from_utf8_lossy(&output.stdout);
        assert_eq!(line.split_whitespace().last(), Some("0"), "{line}");
        let beyond = Scheduling { cpus: vec![1 << 20], ..Scheduling::default() };
        let mut command = std::process::Command::new("/bin/true");
        let error = set_scheduling(&mut command, &beyond).expect_err("no such CPU");
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_policy_or_a_cpu_set_is_refused_where_linux_alone_has_it() {
        let policy = Scheduling { policy: Some(super::Policy::Fifo(10)), ..Scheduling::default() };
        let mut command = std::process::Command::new("/usr/bin/true");
        let error = set_scheduling(&mut command, &policy).expect_err("Linux only");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[expect(clippy::expect_used, reason = "a test asserts the refusal")]
mod death_signal_tests {
    use super::{parent_is, set_parent_death_signal};

    #[test]
    fn a_node_started_after_its_supervisor_died_does_not_run() {
        let supervisor = 4_000_000;
        assert!(parent_is(supervisor, supervisor).is_ok());
        let error = parent_is(supervisor, 1).expect_err("the parent changed");
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
    }

    #[test]
    fn a_number_that_is_no_signal_is_refused() {
        for number in [0, -1, 32, 64] {
            let mut command = std::process::Command::new("true");
            let error = set_parent_death_signal(&mut command, number).expect_err("no signal");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "signal {number}");
        }
        let mut command = std::process::Command::new("true");
        assert!(set_parent_death_signal(&mut command, libc::SIGTERM).is_ok());
    }
}
