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
    // COVERAGE: the hook runs in the forked child between fork and exec, where the coverage
    // counters die with the exec; `set_nice` and `apply` are tested in process.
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

/// Lock every page of this process, now and in the future, into memory, so that none is
/// paged out and a real-time loop meets no page fault (`mlockall(MCL_CURRENT | MCL_FUTURE)`).
/// `execve(2)` drops the locks, so a launcher cannot set it for a child.
///
/// # Errors
/// The system's error when it refuses: `EPERM` without `CAP_IPC_LOCK` and a `RLIMIT_MEMLOCK`
/// too low, `ENOMEM` when the locked memory would pass that limit. `InvalidInput` off
/// Linux, which has no such call here.
pub fn lock_memory() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `mlockall` takes flags only and reads no memory of this process.
        let result = unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) };
        if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
    #[cfg(not(target_os = "linux"))]
    Err(std::io::Error::from_raw_os_error(libc::EINVAL))
}

/// Stop this process on a broken internal invariant: write `hypha: fail-stop: <reason>` to
/// standard error and abort (`SIGABRT`), with no unwinding and no destructors.
///
/// This is the defined safe reaction of hypha when its own state contradicts itself
/// (`docs/rust-style.md`, fail-stop rule): the integrator's supervisor sees the death
/// and brings the system to its safe state. Bad input is an error, never a `fail_stop`.
pub fn fail_stop(reason: &str) -> ! {
    use std::io::Write as _;
    let mut stderr = std::io::stderr().lock();
    // The process aborts next: a failed write has no one left to report to.
    let _ = writeln!(stderr, "hypha: fail-stop: {reason}");
    let _ = stderr.flush();
    std::process::abort()
}

/// Set the nice value of this process; the raw errno on a refusal.
fn set_nice(nice: c_int) -> std::io::Result<()> {
    // SAFETY: `setpriority` of this process (`who` 0) takes the value and has no other
    // precondition; `PRIO_PROCESS` has the platform's type of its `which` argument.
    let result = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, nice) };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed call is a test failure")]
mod nice_tests {
    use super::set_nice;

    #[test]
    fn the_nice_value_it_holds_is_kept_and_a_raise_needs_a_privilege() {
        // SAFETY: `getpriority` of this thread (`who` 0) has no other precondition.
        let current = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        set_nice(current).expect("the value it already has");
        // SAFETY: `geteuid` has no precondition.
        if unsafe { libc::geteuid() } != 0 && current > -20 {
            let error = set_nice(current.saturating_sub(1)).expect_err("no privilege to raise");
            assert_eq!(error.raw_os_error(), Some(libc::EACCES), "{error}");
            // SAFETY: as above.
            assert_eq!(unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }, current);
        }
    }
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
    use std::os::unix::process::ExitStatusExt as _;

    use super::{Scheduling, fail_stop, set_scheduling};

    #[test]
    fn a_fail_stop_writes_its_reason_and_aborts() {
        if std::env::var_os("HYPHA_FAIL_STOP_PROBE").is_some() {
            fail_stop("the probe's invariant broke");
        }
        let output = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "process::tests::a_fail_stop_writes_its_reason_and_aborts",
                "--exact",
                "--nocapture",
            ])
            .env("HYPHA_FAIL_STOP_PROBE", "1")
            .output()
            .expect("the probe runs");
        assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("hypha: fail-stop: the probe's invariant broke"), "{stderr}");
    }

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
    use super::{death_signal_hook, parent_is, set_parent_death_signal};

    /// The parent-death signal of this thread, 0 for none.
    fn death_signal() -> libc::c_int {
        let mut signal: libc::c_int = -1;
        // SAFETY: `PR_GET_PDEATHSIG` stores one `int` through the pointer, a live local.
        let status = unsafe { libc::prctl(libc::PR_GET_PDEATHSIG, &raw mut signal) };
        assert_eq!(status, 0, "PR_GET_PDEATHSIG");
        signal
    }

    #[test]
    fn the_pre_exec_step_sets_the_signal_then_checks_the_parent() {
        // SAFETY: `getppid` has no precondition and cannot fail.
        let parent = unsafe { libc::getppid() };
        // SIGWINCH is ignored by default: no harm if the parent ends during the test.
        death_signal_hook(parent, libc::SIGWINCH).expect("the parent is the parent");
        assert_eq!(death_signal(), libc::SIGWINCH);
        // The signal is set first, then the parent is checked: a changed parent refuses.
        let error = death_signal_hook(parent.wrapping_add(1), 0).expect_err("another parent");
        assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
        assert_eq!(death_signal(), 0, "the earlier call's signal was replaced before the check");
    }

    #[test]
    fn a_signal_number_the_kernel_refuses_fails_the_pre_exec_step() {
        // SAFETY: `getppid` has no precondition and cannot fail.
        let parent = unsafe { libc::getppid() };
        let before = death_signal();
        let error = death_signal_hook(parent, 1000).expect_err("no such signal");
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        assert_eq!(death_signal(), before, "a refused number changes nothing");
    }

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

#[cfg(all(test, target_os = "linux"))]
#[expect(clippy::expect_used, reason = "a failed call is a test failure")]
mod scheduling_tests {
    use super::Policy;
    use super::linux::apply;

    /// The CPUs this thread may run on.
    fn affinity() -> libc::cpu_set_t {
        // SAFETY: an all-zero `cpu_set_t` is the empty set.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::cpu_set_t>();
        // SAFETY: `set` is writable for its whole size; pid 0 is this thread.
        let status = unsafe { libc::sched_getaffinity(0, size, &raw mut set) };
        assert_eq!(status, 0, "sched_getaffinity");
        set
    }

    fn cpu_count(set: &libc::cpu_set_t) -> i32 {
        // SAFETY: `set` is a whole `cpu_set_t`.
        unsafe { libc::CPU_COUNT(set) }
    }

    #[test]
    fn nothing_to_apply_is_ok() {
        apply(None, None).expect("nothing");
    }

    #[test]
    fn the_default_policy_applies_and_a_real_time_policy_without_a_priority_is_refused() {
        apply(Some(Policy::Other), None).expect("SCHED_OTHER at priority 0");
        // A real-time policy needs a priority of 1 to 99: the kernel checks that before any
        // privilege, so the refusal is the same under every user.
        for policy in [Policy::Fifo(0), Policy::RoundRobin(0), Policy::Fifo(100)] {
            let error = apply(Some(policy), None).expect_err("a priority out of range");
            assert_eq!(error.raw_os_error(), Some(libc::EINVAL), "{policy:?}");
        }
    }

    #[test]
    fn a_cpu_set_narrows_the_calling_thread_and_an_empty_one_is_refused() {
        let original = affinity();
        let capacity = usize::try_from(libc::CPU_SETSIZE).expect("a positive set size");
        let first = (0..capacity)
            // SAFETY: `cpu` is below the capacity of the set.
            .find(|&cpu| unsafe { libc::CPU_ISSET(cpu, &original) })
            .expect("a thread runs on at least one CPU");
        // SAFETY: an all-zero `cpu_set_t` is the empty set.
        let mut one: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        // SAFETY: `first` is below the capacity of the set.
        unsafe { libc::CPU_SET(first, &mut one) };
        apply(None, Some(&one)).expect("one allowed CPU");
        assert_eq!(cpu_count(&affinity()), 1);
        // SAFETY: an all-zero `cpu_set_t` is the empty set.
        let empty: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        let error = apply(None, Some(&empty)).expect_err("no CPU");
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        assert_eq!(cpu_count(&affinity()), 1, "a refused set changes nothing");
        apply(None, Some(&original)).expect("restore");
        assert_eq!(cpu_count(&affinity()), cpu_count(&original));
    }
}

#[cfg(test)]
mod lock_memory_tests {
    use super::lock_memory;

    #[test]
    #[cfg(not(target_os = "linux"))]
    #[expect(clippy::expect_used, reason = "a test asserts the refusal")]
    fn locking_memory_is_refused_off_linux() {
        let error = lock_memory().expect_err("no mlockall here");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// With no allowance to lock memory the call is refused, `ENOMEM` for a limit of zero
    /// and `EPERM` for a kernel that checks the privilege first; a process with
    /// `CAP_IPC_LOCK` is not bound by the limit and locks. The test process locks its own
    /// memory and ends with it: nextest runs each test in a process of its own.
    #[test]
    #[cfg(target_os = "linux")]
    fn locking_memory_without_an_allowance_is_refused_with_the_systems_error() {
        let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `none` is a whole `rlimit` that lives through the call.
        let lowered = unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &raw const none) };
        assert_eq!(lowered, 0, "setrlimit lowers the limit of this process");
        match lock_memory() {
            Ok(()) => {}
            Err(error) => {
                let errno = error.raw_os_error();
                assert!(
                    errno == Some(libc::ENOMEM) || errno == Some(libc::EPERM),
                    "a refusal is ENOMEM or EPERM: {error}"
                );
            }
        }
    }
}
