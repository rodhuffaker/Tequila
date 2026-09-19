use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::event::Event;
use crate::process::{Process, Thread};

fn d() -> Arc<Dispatcher> {
    Dispatcher::new()
}

const MS: fn(u64) -> Duration = Duration::from_millis;

fn any(
    objects: &[&dyn Waitable],
    timeout: Option<Duration>,
    waiter: u32,
    disp: &Dispatcher,
) -> WaitOutcome {
    disp.wait(objects, false, timeout, waiter)
}

// ---- events ---------------------------------------------------------------

#[test]
fn a_signaled_manual_event_satisfies_every_wait_and_stays_signaled() {
    let disp = d();
    let e = Event::new(disp.clone(), true, true);
    for _ in 0..3 {
        assert_eq!(any(&[&e], Some(MS(0)), 1, &disp), WaitOutcome::Signaled(0));
    }
    e.reset();
    assert_eq!(any(&[&e], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
}

#[test]
fn an_auto_reset_event_releases_exactly_one_wait_per_signal() {
    let disp = d();
    let e = Event::new(disp.clone(), false, true);
    assert_eq!(any(&[&e], Some(MS(0)), 1, &disp), WaitOutcome::Signaled(0));
    assert_eq!(
        any(&[&e], Some(MS(0)), 1, &disp),
        WaitOutcome::Timeout,
        "consumed"
    );
    e.set();
    assert_eq!(any(&[&e], Some(MS(0)), 2, &disp), WaitOutcome::Signaled(0));
}

#[test]
fn a_blocked_wait_wakes_when_another_thread_signals() {
    let disp = d();
    let e = Arc::new(Event::new(disp.clone(), true, false));
    let waiter = {
        let (disp, e) = (disp.clone(), e.clone());
        thread::spawn(move || any(&[&*e], None, 1, &disp))
    };
    thread::sleep(MS(30));
    e.set();
    assert_eq!(waiter.join().unwrap(), WaitOutcome::Signaled(0));
}

#[test]
fn many_waiters_on_an_auto_reset_event_are_released_one_at_a_time() {
    let disp = d();
    let e = Arc::new(Event::new(disp.clone(), false, false));
    let released = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..5)
        .map(|i| {
            let (disp, e, released) = (disp.clone(), e.clone(), released.clone());
            thread::spawn(move || {
                let r = any(&[&*e], Some(MS(2000)), i + 1, &disp);
                if r == WaitOutcome::Signaled(0) {
                    released.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    thread::sleep(MS(50));
    assert_eq!(released.load(Ordering::SeqCst), 0);
    for expected in 1..=5 {
        e.set();
        let deadline = Instant::now() + MS(2000);
        while released.load(Ordering::SeqCst) < expected && Instant::now() < deadline {
            thread::sleep(MS(2));
        }
        assert_eq!(
            released.load(Ordering::SeqCst),
            expected,
            "one release per set"
        );
        thread::sleep(MS(20));
        assert_eq!(released.load(Ordering::SeqCst), expected, "and no more");
    }
    for t in threads {
        t.join().unwrap();
    }
}

// ---- timeouts -------------------------------------------------------------

#[test]
fn timeouts_are_honored_and_zero_polls() {
    let disp = d();
    let e = Event::new(disp.clone(), true, false);
    let start = Instant::now();
    assert_eq!(any(&[&e], Some(MS(60)), 1, &disp), WaitOutcome::Timeout);
    let elapsed = start.elapsed();
    assert!(elapsed >= MS(55) && elapsed < MS(500), "{elapsed:?}");
    let start = Instant::now();
    assert_eq!(any(&[&e], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
    assert!(start.elapsed() < MS(50));
    let start = Instant::now();
    assert!(disp.sleep(MS(40)));
    assert!(start.elapsed() >= MS(38));
}

// ---- wait-any and wait-all -------------------------------------------------

#[test]
fn wait_any_takes_the_first_signaled_in_list_order_and_only_that_one() {
    let disp = d();
    let a = Event::new(disp.clone(), false, false);
    let b = Event::new(disp.clone(), false, true);
    let c = Event::new(disp.clone(), false, true);
    assert_eq!(
        any(&[&a, &b, &c], Some(MS(0)), 1, &disp),
        WaitOutcome::Signaled(1)
    );
    assert!(!b.is_signaled(), "b was consumed");
    assert!(c.is_signaled(), "c was not");
    assert_eq!(
        any(&[&a, &b, &c], Some(MS(0)), 1, &disp),
        WaitOutcome::Signaled(2)
    );
}

#[test]
fn wait_all_needs_every_object_at_once_and_consumes_none_until_then() {
    let disp = d();
    let a = Arc::new(Event::new(disp.clone(), false, true)); // auto-reset, already signaled
    let b = Arc::new(Event::new(disp.clone(), false, false));
    // Only `a` is signaled: the wait must time out and must NOT consume `a`.
    assert_eq!(
        disp.wait(&[&*a, &*b], true, Some(MS(30)), 1),
        WaitOutcome::Timeout
    );
    assert!(a.is_signaled(), "a partial wait-all consumed a signal");

    let waiter = {
        let (disp, a, b) = (disp.clone(), a.clone(), b.clone());
        thread::spawn(move || disp.wait(&[&*a, &*b], true, Some(MS(2000)), 1))
    };
    thread::sleep(MS(30));
    b.set();
    assert_eq!(waiter.join().unwrap(), WaitOutcome::Signaled(0));
    assert!(
        !a.is_signaled() && !b.is_signaled(),
        "both auto-reset events were consumed together"
    );
}

// ---- mutexes ---------------------------------------------------------------

#[test]
fn a_mutex_is_owned_recursive_and_released_only_by_its_owner() {
    let disp = d();
    let m = KernelMutex::new(disp.clone(), None);
    assert_eq!(m.owner(), None);
    assert_eq!(any(&[&m], Some(MS(0)), 7, &disp), WaitOutcome::Signaled(0));
    assert_eq!((m.owner(), m.recursion_count()), (Some(7), 1));
    assert_eq!(
        any(&[&m], Some(MS(0)), 7, &disp),
        WaitOutcome::Signaled(0),
        "the owner may re-acquire"
    );
    assert_eq!(m.recursion_count(), 2);
    assert_eq!(
        any(&[&m], Some(MS(0)), 8, &disp),
        WaitOutcome::Timeout,
        "another thread may not"
    );
    assert_eq!(m.release(8), Err(NotOwner));
    m.release(7).unwrap();
    assert_eq!(m.owner(), Some(7), "still held once");
    m.release(7).unwrap();
    assert_eq!(m.owner(), None);
    assert_eq!(any(&[&m], Some(MS(0)), 8, &disp), WaitOutcome::Signaled(0));
    assert_eq!(m.release(7), Err(NotOwner));
}

#[test]
fn an_initially_owned_mutex_belongs_to_its_creator() {
    let disp = d();
    let m = KernelMutex::new(disp.clone(), Some(3));
    assert_eq!((m.owner(), m.recursion_count()), (Some(3), 1));
    assert_eq!(any(&[&m], Some(MS(0)), 4, &disp), WaitOutcome::Timeout);
    m.release(3).unwrap();
    assert_eq!(any(&[&m], Some(MS(0)), 4, &disp), WaitOutcome::Signaled(0));
}

#[test]
fn a_mutex_abandoned_by_its_owner_reports_abandoned_once_and_is_then_normal() {
    let disp = d();
    let m = Arc::new(KernelMutex::new(disp.clone(), None));
    assert_eq!(any(&[&*m], Some(MS(0)), 5, &disp), WaitOutcome::Signaled(0));

    let waiter = {
        let (disp, m) = (disp.clone(), m.clone());
        thread::spawn(move || any(&[&*m], Some(MS(2000)), 6, &disp))
    };
    thread::sleep(MS(30));
    disp.thread_exited(5); // thread 5 ends still owning it
    assert_eq!(waiter.join().unwrap(), WaitOutcome::Abandoned(0));
    assert_eq!(m.owner(), Some(6), "the waiter owns it now");
    m.release(6).unwrap();
    assert_eq!(
        any(&[&*m], Some(MS(0)), 9, &disp),
        WaitOutcome::Signaled(0),
        "no longer abandoned"
    );
}

#[test]
fn a_mutex_gives_real_mutual_exclusion() {
    let disp = d();
    let m = Arc::new(KernelMutex::new(disp.clone(), None));
    // A deliberately non-atomic read-modify-write, safe only under the mutex.
    let counter = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (1..=8u32)
        .map(|id| {
            let (disp, m, counter) = (disp.clone(), m.clone(), counter.clone());
            thread::spawn(move || {
                for _ in 0..500 {
                    assert!(matches!(
                        any(&[&*m], None, id, &disp),
                        WaitOutcome::Signaled(0)
                    ));
                    let v = counter.load(Ordering::Relaxed);
                    counter.store(v + 1, Ordering::Relaxed);
                    m.release(id).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(counter.load(Ordering::SeqCst), 4000);
}

// ---- semaphores ------------------------------------------------------------

#[test]
fn a_semaphore_counts_and_refuses_to_exceed_its_maximum() {
    let disp = d();
    assert!(
        Semaphore::new(disp.clone(), 3, 2).is_none(),
        "initial above maximum"
    );
    assert!(Semaphore::new(disp.clone(), 0, 0).is_none(), "maximum zero");
    let s = Semaphore::new(disp.clone(), 1, 3).unwrap();
    assert_eq!(any(&[&s], Some(MS(0)), 1, &disp), WaitOutcome::Signaled(0));
    assert_eq!(any(&[&s], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
    assert_eq!(s.release(2), Ok(0));
    assert_eq!(s.release(2), Err(TooManyPosts), "2 + 2 > 3");
    assert_eq!(s.count(), 2, "a failed release changes nothing");
    assert_eq!(s.release(1), Ok(2));
    for _ in 0..3 {
        assert_eq!(any(&[&s], Some(MS(0)), 1, &disp), WaitOutcome::Signaled(0));
    }
    assert_eq!(any(&[&s], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
}

#[test]
fn producers_and_consumers_on_a_semaphore_lose_nothing() {
    let disp = d();
    let s = Arc::new(Semaphore::new(disp.clone(), 0, 1000).unwrap());
    let consumed = Arc::new(AtomicUsize::new(0));
    let consumers: Vec<_> = (1..=4u32)
        .map(|id| {
            let (disp, s, consumed) = (disp.clone(), s.clone(), consumed.clone());
            thread::spawn(move || {
                while any(&[&*s], Some(MS(300)), id, &disp) == WaitOutcome::Signaled(0) {
                    consumed.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for _ in 0..200 {
        s.release(1).unwrap();
        if consumed.load(Ordering::SeqCst).is_multiple_of(7) {
            thread::yield_now();
        }
    }
    for t in consumers {
        t.join().unwrap();
    }
    assert_eq!(consumed.load(Ordering::SeqCst), 200);
}

// ---- threads and processes -------------------------------------------------

#[test]
fn a_thread_object_is_signaled_when_it_exits_and_reports_its_code() {
    let disp = d();
    let t = Arc::new(Thread::new(11, disp.clone()));
    assert_eq!(t.exit_code(), crate::STILL_ACTIVE);
    assert_eq!(any(&[&*t], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
    let waiter = {
        let (disp, t) = (disp.clone(), t.clone());
        thread::spawn(move || any(&[&*t], None, 1, &disp))
    };
    thread::sleep(MS(20));
    t.exit(42);
    assert_eq!(waiter.join().unwrap(), WaitOutcome::Signaled(0));
    assert_eq!((t.exit_code(), t.is_exited()), (42, true));
    assert_eq!(
        any(&[&*t], Some(MS(0)), 1, &disp),
        WaitOutcome::Signaled(0),
        "and stays signaled"
    );
}

#[test]
fn a_thread_created_suspended_runs_only_after_resume() {
    let disp = d();
    let t = Arc::new(Thread::with_suspend_count(12, disp.clone(), 1));
    let started = Arc::new(AtomicUsize::new(0));
    let host = {
        let (t, started) = (t.clone(), started.clone());
        thread::spawn(move || {
            assert!(t.wait_until_running());
            started.store(1, Ordering::SeqCst);
        })
    };
    thread::sleep(MS(40));
    assert_eq!(started.load(Ordering::SeqCst), 0);
    assert_eq!(t.resume(), 1, "the previous suspend count");
    host.join().unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(t.resume(), 0, "resuming a running thread does nothing");
}

#[test]
fn the_process_object_is_signaled_only_at_exit() {
    let disp = d();
    let p = Process::new(1, disp.clone());
    assert_eq!(any(&[&p], Some(MS(0)), 1, &disp), WaitOutcome::Timeout);
    p.exit(3);
    assert_eq!(any(&[&p], Some(MS(0)), 1, &disp), WaitOutcome::Signaled(0));
    assert_eq!(p.exit_code(), 3);
}

// ---- shutdown --------------------------------------------------------------

#[test]
fn shutdown_wakes_every_waiter_and_sleeper_and_every_later_wait() {
    let disp = d();
    let e = Arc::new(Event::new(disp.clone(), true, false));
    let waiters: Vec<_> = (0..4)
        .map(|i| {
            let (disp, e) = (disp.clone(), e.clone());
            thread::spawn(move || {
                if i % 2 == 0 {
                    any(&[&*e], None, i + 1, &disp) == WaitOutcome::Shutdown
                } else {
                    !disp.sleep(Duration::from_secs(60))
                }
            })
        })
        .collect();
    thread::sleep(MS(30));
    let start = Instant::now();
    disp.shutdown();
    for w in waiters {
        assert!(w.join().unwrap());
    }
    assert!(start.elapsed() < MS(1000));
    assert!(disp.is_shutdown());
    // Even a wait that could be satisfied stops: the process is ending.
    e.set();
    assert_eq!(any(&[&*e], Some(MS(0)), 1, &disp), WaitOutcome::Shutdown);
    assert!(!disp.sleep(MS(1)));
    assert!(!disp.wait_for(|| true));
}
