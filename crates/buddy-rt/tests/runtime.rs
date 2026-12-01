//! The scheduler's driver and pool with real threads: one outcome per job
//! whatever the job does, limits held, panics caught, shutdown joined.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use buddy_adb::Ctl;
use buddy_rt::{
    CancelReason, Class, ExitPolicy, JobError, JobId, JobSpec, JobState, Limits, Outcome, Runtime,
};
use crossbeam_channel::{Receiver, unbounded};

fn legacy(label: &'static str) -> JobSpec {
    JobSpec::new(label, Class::Legacy)
}

/// Waits (a test thread) until `f` holds.
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn outcomes(rx: &Receiver<(JobId, Outcome)>, n: usize) -> BTreeMap<JobId, Vec<Outcome>> {
    let mut m: BTreeMap<JobId, Vec<Outcome>> = BTreeMap::new();
    for _ in 0..n {
        let (id, o) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("an outcome");
        m.entry(id).or_default().push(o);
    }
    // (and nothing more comes)
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    m
}

#[test]
fn every_job_ends_once_panics_included() {
    let rt = Runtime::start(Limits::default(), None).unwrap();
    let s = rt.scheduler();
    let (tx, rx) = unbounded();
    let mut ids = Vec::new();
    for i in 0..300u32 {
        let tx = tx.clone();
        let id = s.submit_fn(
            legacy("test.mixed"),
            move |_| match i % 3 {
                0 => Ok(()),
                1 => Err(JobError::Failed("no".into())),
                _ => panic!("job {i} with private text"),
            },
            move |id, o| tx.send((id, o)).unwrap(),
        );
        ids.push(id);
    }
    let got = outcomes(&rx, 300);
    assert_eq!(got.len(), 300);
    for (n, id) in ids.iter().enumerate() {
        let o = &got[id];
        assert_eq!(o.len(), 1);
        match (n % 3, &o[0]) {
            (0, Ok(())) | (1, Err(JobError::Failed(_))) => {}
            (2, Err(JobError::Panicked { at })) => {
                assert!(at.contains("runtime.rs:"), "{at}");
                assert!(!at.contains("private"));
            }
            other => panic!("{other:?}"),
        }
    }
    until("published", || s.table().finished == 300);
    let t = s.table();
    assert_eq!(t.panicked, 100);
    assert!(t.pool_live >= 1 && t.pool_live <= 32, "{}", t.pool_live);
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}

#[test]
fn the_global_limit_holds() {
    let mut l = Limits::default();
    l.global[Class::Legacy.index()] = 3;
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    let now = Arc::new(AtomicU32::new(0));
    let high = Arc::new(AtomicU32::new(0));
    let (go_tx, go) = unbounded::<()>();
    let (tx, rx) = unbounded();
    for _ in 0..10 {
        let (now, high, go, tx) = (now.clone(), high.clone(), go.clone(), tx.clone());
        s.submit_fn(
            legacy("test.limit"),
            move |_| {
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                high.fetch_max(n, Ordering::SeqCst);
                let _ = go.recv_timeout(Duration::from_secs(10));
                now.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            },
            move |id, o| tx.send((id, o)).unwrap(),
        );
    }
    until("three running", || {
        let t = s.table();
        t.running == 3 && t.queued == 7
    });
    let t = s.table();
    assert_eq!(
        t.rows
            .iter()
            .filter(|r| r.state == JobState::Queued)
            .count(),
        7
    );
    for _ in 0..10 {
        go_tx.send(()).unwrap();
    }
    let got = outcomes(&rx, 10);
    assert!(got.values().all(|o| o == &vec![Ok(())]));
    assert_eq!(high.load(Ordering::SeqCst), 3);
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}

#[test]
fn a_thread_that_cannot_start_is_a_failure() {
    let rt = Runtime::start(Limits::default(), None).unwrap();
    let s = rt.scheduler();
    s.fail_next_dispatch("test.nothread");
    let (tx, rx) = unbounded();
    let t2 = tx.clone();
    s.submit_fn(
        legacy("test.nothread"),
        |_| Ok(()),
        move |i, o| tx.send((i, o)).unwrap(),
    );
    s.submit_fn(
        legacy("test.nothread"),
        |_| Ok(()),
        move |i, o| t2.send((i, o)).unwrap(),
    );
    let got = outcomes(&rx, 2);
    let mut v: Vec<_> = got.into_values().flatten().collect();
    v.sort_by_key(|o| o.is_ok());
    assert!(matches!(&v[0], Err(JobError::SpawnFailed(e)) if e.contains("thread")));
    assert_eq!(v[1], Ok(()), "only the next one");
    drop(rt);
}

#[test]
fn streams_get_a_thread_of_their_own() {
    let l = Limits {
        pool_max: 1,
        ..Limits::default()
    };
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    let (tx, rx) = unbounded();
    let (go_tx, go) = unbounded::<()>();
    for _ in 0..3 {
        let go = go.clone();
        let tx = tx.clone();
        s.submit_fn(
            JobSpec::new("test-stream", Class::Stream),
            move |_| {
                assert_eq!(std::thread::current().name(), Some("buddy-test-stream"));
                let _ = go.recv_timeout(Duration::from_secs(10));
                Ok(())
            },
            move |i, o| tx.send((i, o)).unwrap(),
        );
    }
    until("three streams", || s.table().streams == 3);
    // (the pool's one thread is free for other work)
    let h = s.submit(legacy("test.other"), |_| Ok(5));
    until("pool work", || h.try_result().is_some_and(|r| r == Ok(5)));
    drop(go_tx);
    let got = outcomes(&rx, 3);
    assert!(got.values().all(|o| o == &vec![Ok(())]));
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}

#[test]
fn a_deadline_reaches_the_calls_and_a_stuck_job_is_written_off() {
    let l = Limits {
        pool_max: 1,
        cancel_grace: Duration::from_millis(50),
        abandon_grace: Duration::from_millis(150),
        ..Limits::default()
    };
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    // a job whose calls see its deadline (the ambient scope)
    let h = s.submit(
        legacy("test.deadline").deadline(Duration::from_millis(100)),
        |cx| {
            let ctl = Ctl::timeout(Duration::from_secs(60));
            assert_eq!(ctl.deadline, cx.deadline);
            while !ctl.expired() {
                std::thread::sleep(Duration::from_millis(1));
            }
            cx.check()?;
            Ok(())
        },
    );
    until("timed out", || {
        h.try_result().is_some_and(|r| r == Err(JobError::TimedOut))
    });
    // a job that ignores everything: cancelled, then written off
    let (stuck_tx, stuck) = unbounded::<()>();
    let started = Instant::now();
    let h = s.submit(
        legacy("test.stuck").deadline(Duration::from_millis(100)),
        move |_| {
            let _ = stuck.recv_timeout(Duration::from_secs(20));
            Ok(())
        },
    );
    let next = s.submit(legacy("test.next"), |_| Ok("ran"));
    let mut r = None;
    until("written off", || {
        r = h.try_result();
        r.is_some()
    });
    assert_eq!(r, Some(Err(JobError::TimedOut)));
    assert!(started.elapsed() < Duration::from_secs(5));
    until("a replacement ran the next job", || {
        next.try_result().is_some_and(|r| r == Ok("ran"))
    });
    until("counted", || s.table().abandoned == 1);
    drop(stuck_tx);
    until("came back", || s.table().abandoned == 0);
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}

#[test]
fn shutdown_cancels_and_joins_but_leaves_detached_work() {
    let mut l = Limits::default();
    l.global[Class::Legacy.index()] = 1;
    let rt = Runtime::start(l, None).unwrap();
    let s = rt.scheduler();
    let (tx, rx) = unbounded();
    let t1 = tx.clone();
    // running: its calls see the shutdown at once
    s.submit_fn(
        legacy("test.running"),
        |_| {
            let ctl = Ctl::until_cancelled();
            while !ctl.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(JobError::Cancelled(CancelReason::Shutdown))
        },
        move |i, o| t1.send((i, o)).unwrap(),
    );
    let t2 = tx.clone();
    s.submit_fn(
        legacy("test.queued"),
        |_| Ok(()),
        move |i, o| t2.send((i, o)).unwrap(),
    );
    let detached = Arc::new(AtomicU32::new(0));
    let d = detached.clone();
    let t3 = tx.clone();
    s.submit_fn(
        JobSpec::new("test-detached", Class::Stream).on_exit(ExitPolicy::Detach),
        move |cx| {
            std::thread::sleep(Duration::from_millis(200));
            d.store(1 + cx.cancel.is_cancelled() as u32, Ordering::SeqCst);
            Ok(())
        },
        move |i, o| t3.send((i, o)).unwrap(),
    );
    until("running", || s.table().running == 2);
    let t = Instant::now();
    let report = rt.shutdown_and_join(Duration::from_secs(2));
    assert!(report.clean(), "{report:?}");
    assert!(t.elapsed() < Duration::from_secs(2));
    assert_eq!(
        detached.load(Ordering::SeqCst),
        1,
        "a detached job is not cancelled"
    );
    let got: Vec<Outcome> = outcomes(&rx, 3).into_values().flatten().collect();
    assert_eq!(
        got.iter()
            .filter(|o| **o == Err(JobError::Cancelled(CancelReason::Shutdown)))
            .count(),
        2
    );
    assert!(got.contains(&Ok(())));
    // after the shutdown: refused at once, never lost
    let (tx, rx) = unbounded();
    s.submit_fn(
        legacy("test.late"),
        |_| Ok(()),
        move |i, o| tx.send((i, o)).unwrap(),
    );
    let (_, o) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(o, Err(JobError::Stopped | JobError::Cancelled(_))),
        "{o:?}"
    );
}

#[test]
fn a_handle_cancels_and_reports() {
    let rt = Runtime::start(Limits::default(), None).unwrap();
    let s = rt.scheduler();
    let h = s.submit(legacy("test.cancel"), |cx| -> Result<(), JobError> {
        loop {
            cx.check()?;
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    std::thread::sleep(Duration::from_millis(20));
    assert!(h.try_result().is_none());
    h.cancel();
    assert_eq!(
        h.wait(Duration::from_secs(5)),
        Some(Err(JobError::Cancelled(CancelReason::User)))
    );
    assert!(rt.shutdown_and_join(Duration::from_secs(2)).clean());
}
