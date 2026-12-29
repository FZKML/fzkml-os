//! The scheduling policy, on the host: fixed cases for each rule, and
//! random operations against a simple model.

use fzkml_sched::{Error, Join, NEVER, SLICE_TICKS, Scheduler, State, Switch, ThreadId, Wait};

type Sched = Scheduler<16, 1>;
const CPU: usize = 0;

/// A scheduler whose boot thread has priority `p`, and its two first threads.
fn boot(p: u8) -> (Sched, ThreadId, ThreadId) {
    let mut s = Sched::new();
    let (main, idle) = s.start_cpu(CPU, p, 0).unwrap();
    (s, main, idle)
}

fn spawn(s: &mut Sched, priority: u8) -> ThreadId {
    let t = s.create(CPU, priority).unwrap();
    s.start(t).unwrap();
    t
}

fn slice(s: &mut Sched) {
    for _ in 0..SLICE_TICKS {
        s.tick(CPU, 0);
    }
}

#[test]
fn equals_take_turns_of_one_slice() {
    let (mut s, a, _) = boot(5);
    let (b, c) = (spawn(&mut s, 5), spawn(&mut s, 5));
    assert!(!s.resched_needed(CPU));
    for (from, to) in [(a, b), (b, c), (c, a), (a, b)] {
        for _ in 1..SLICE_TICKS {
            s.tick(CPU, 0);
            assert!(!s.resched_needed(CPU));
        }
        s.tick(CPU, 0);
        assert!(s.resched_needed(CPU));
        assert_eq!(s.schedule(CPU, 0), Some(Switch { from, to }));
        assert!(!s.resched_needed(CPU));
    }
    assert_eq!(s.counters(a).unwrap().preemptions, 2);
}

#[test]
fn a_higher_priority_preempts_and_costs_no_turn() {
    let (mut s, a, _) = boot(5);
    let b = spawn(&mut s, 5);
    s.tick(CPU, 0);
    let high = spawn(&mut s, 6);
    assert!(s.resched_needed(CPU));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, high);
    // Its slice ends, but nobody of its priority is waiting.
    slice(&mut s);
    assert_eq!(s.schedule(CPU, 0), None);
    s.exit(CPU).unwrap();
    // `a` goes on, before `b`, with the nine ticks it had left.
    assert_eq!(s.schedule(CPU, 0).unwrap().to, a);
    for _ in 1..SLICE_TICKS {
        assert!(!s.resched_needed(CPU));
        s.tick(CPU, 0);
    }
    assert_eq!(s.schedule(CPU, 0).unwrap().to, b);
}

#[test]
fn a_lower_priority_waits() {
    let (mut s, main, idle) = boot(5);
    let low = spawn(&mut s, 4);
    slice(&mut s);
    assert_eq!(s.schedule(CPU, 0), None);
    s.yield_now(CPU);
    assert_eq!(s.schedule(CPU, 0), None, "yielded to a lower priority");
    assert!(s.block(CPU, Wait::Park, NEVER, 0));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, low);
    assert!(s.block(CPU, Wait::Park, NEVER, 0));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, idle);
    assert_eq!(s.schedule(CPU, 0), None);
    s.wake(main).unwrap();
    assert!(s.resched_needed(CPU));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, main);
}

#[test]
fn sleepers_wake_in_deadline_order() {
    let (mut s, main, idle) = boot(9);
    let ts = [30, 10, 20, 10].map(|deadline| {
        let t = spawn(&mut s, 10);
        assert_eq!(s.schedule(CPU, 0).unwrap().to, t);
        assert!(s.block(CPU, Wait::Sleep, deadline, 0));
        assert_eq!(s.schedule(CPU, 0).unwrap().to, main);
        t
    });
    assert!(s.block(CPU, Wait::Park, NEVER, 0));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, idle);
    s.tick(CPU, 9);
    assert!(!s.resched_needed(CPU));
    s.tick(CPU, 25);
    // Equal deadlines wake in the order the threads slept.
    for t in [ts[1], ts[3], ts[2]] {
        assert_eq!(s.schedule(CPU, 25).unwrap().to, t);
        assert!(s.timed_out(CPU));
        s.exit(CPU).unwrap();
    }
    assert_eq!(s.schedule(CPU, 25).unwrap().to, idle);
    assert_eq!(s.state(ts[0]), Ok(State::Blocked(Wait::Sleep)));
    // Only the deadline ends a sleep; the wake is kept for a later park.
    s.wake(ts[0]).unwrap();
    assert_eq!(s.schedule(CPU, 25), None);
    s.tick(CPU, 30);
    assert_eq!(s.schedule(CPU, 30).unwrap().to, ts[0]);
    assert!(!s.block(CPU, Wait::Park, NEVER, 30));
    assert!(!s.timed_out(CPU));
}

#[test]
fn a_wake_is_never_lost() {
    let (mut s, main, idle) = boot(5);
    s.wake(main).unwrap();
    s.wake(main).unwrap();
    assert!(
        !s.block(CPU, Wait::Park, NEVER, 0),
        "the early wake was lost"
    );
    assert!(s.block(CPU, Wait::Park, 50, 0), "wakes added up");
    assert_eq!(s.schedule(CPU, 0).unwrap().to, idle);
    s.wake(main).unwrap();
    assert_eq!(s.schedule(CPU, 1).unwrap().to, main);
    assert!(!s.timed_out(CPU));
    // The deadline went with the wake.
    s.tick(CPU, 60);
    assert_eq!(s.state(main), Ok(State::Running));
    assert!(!s.block(CPU, Wait::Sleep, 60, 60), "slept past a deadline");
}

#[test]
fn join_returns_the_final_counters() {
    let (mut s, main, idle) = boot(5);
    let t = spawn(&mut s, 5);
    assert_eq!(s.join(CPU, main), Err(Error::WrongState));
    assert_eq!(s.join(CPU, t), Ok(Join::Blocked));
    assert_eq!(s.schedule(CPU, 100).unwrap().to, t);
    assert_eq!(s.join(CPU, main), Ok(Join::Blocked));
    // Both wait for each other: only the idle thread is left.
    assert_eq!(s.schedule(CPU, 130).unwrap().to, idle);

    let (mut s, main, _) = boot(5);
    let t = spawn(&mut s, 5);
    s.join(CPU, t).unwrap();
    s.schedule(CPU, 100);
    s.exit(CPU).unwrap();
    assert_eq!(s.take_exited(), None, "reclaimed while on its stack");
    assert_eq!(s.schedule(CPU, 130).unwrap().to, main);
    assert_eq!(s.take_exited(), None, "reclaimed before the join");
    let Ok(Join::Exited(c)) = s.join(CPU, t) else {
        panic!("not exited");
    };
    assert_eq!((c.runs, c.run_ns), (1, 30));
    assert_eq!(s.take_exited(), Some(t));
    assert_eq!(s.take_exited(), None);
    s.release(t).unwrap();
    assert_eq!(s.join(CPU, t), Ok(Join::Gone));
    assert_eq!(s.wake(t), Err(Error::Stale));
    // The slot is reused under another ID.
    let u = spawn(&mut s, 5);
    assert_eq!(u.index(), t.index());
    assert_ne!(u, t);
}

#[test]
fn only_one_thread_joins() {
    let (mut s, _, _) = boot(5);
    let t = spawn(&mut s, 1);
    let j = spawn(&mut s, 6);
    assert_eq!(s.schedule(CPU, 0).unwrap().to, j);
    assert_eq!(s.join(CPU, t), Ok(Join::Blocked));
    s.schedule(CPU, 0);
    assert_eq!(s.join(CPU, t), Err(Error::WrongState), "two joiners");
}

#[test]
fn set_priority_moves_threads() {
    let (mut s, main, idle) = boot(5);
    let t = spawn(&mut s, 4);
    s.set_priority(t, 6).unwrap();
    assert!(s.resched_needed(CPU));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, t);
    s.set_priority(t, 4).unwrap();
    assert!(s.resched_needed(CPU));
    assert_eq!(s.schedule(CPU, 0).unwrap().to, main);
    assert_eq!(s.priority(t), Ok(4));
    assert_eq!(s.set_priority(idle, 9), Err(Error::WrongState));
}

#[test]
fn refusals() {
    let (mut s, main, idle) = boot(5);
    assert_eq!(s.start_cpu(CPU, 5, 0), Err(Error::WrongState));
    assert_eq!(s.start(main), Err(Error::WrongState));
    assert_eq!(s.release(main), Err(Error::WrongState));
    let made: Vec<_> = (0..14).map(|_| s.create(CPU, 1).unwrap()).collect();
    assert_eq!(s.create(CPU, 1), Err(Error::TableFull));
    assert_eq!(s.threads(), 16);
    for t in made {
        s.release(t).unwrap();
        assert_eq!(s.start(t), Err(Error::Stale));
    }
    s.block(CPU, Wait::Park, NEVER, 0);
    assert_eq!(s.schedule(CPU, 0).unwrap().to, idle);
    assert!(
        !s.block(CPU, Wait::Park, NEVER, 0),
        "the idle thread blocked"
    );
    assert_eq!(s.exit(CPU), Err(Error::WrongState));
    s.yield_now(CPU);
    assert_eq!(s.schedule(CPU, 0), None);
}

#[test]
fn cpus_do_not_share_queues() {
    let mut s = Scheduler::<8, 2>::new();
    let (a, _) = s.start_cpu(0, 5, 0).unwrap();
    let (b, _) = s.start_cpu(1, 5, 0).unwrap();
    let t = s.create(1, 9).unwrap();
    s.start(t).unwrap();
    assert!(!s.resched_needed(0) && s.resched_needed(1));
    assert_eq!(s.schedule(0, 0), None);
    assert_eq!(s.schedule(1, 0), Some(Switch { from: b, to: t }));
    assert_eq!((s.current(0), s.current(1)), (Some(a), Some(t)));
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// Random spawns, sleeps, parks, wakes, priority changes, exits and ticks.
/// After every decision: the running thread has the highest priority of all
/// runnable ones, no sleeper is overdue, and no thread is lost.
#[test]
fn random_operations_keep_the_policy() {
    let steps: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4000)
        * 25;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut s, main, idle) = boot(3);
    let mut live = vec![main];
    // The deadline of each sleeping or parked thread, as asked for.
    let mut deadline = std::collections::HashMap::new();
    let mut now = 0;
    for step in 0..steps {
        let current = s.current(CPU).unwrap();
        let pick = live[rng.below(live.len() as u64) as usize];
        match rng.below(12) {
            0 | 1 if live.len() < 14 => live.push(spawn(&mut s, rng.below(6) as u8 * 50)),
            2 if current != idle => {
                let d = now + rng.below(40);
                if s.block(CPU, Wait::Sleep, d, now) {
                    deadline.insert(current, d);
                }
            }
            3 if current != idle => {
                let d = if rng.below(2) == 0 { NEVER } else { now + 25 };
                if s.block(CPU, Wait::Park, d, now) {
                    deadline.insert(current, d);
                }
            }
            4 | 5 => s.wake(pick).unwrap(),
            6 => s.set_priority(pick, rng.below(6) as u8 * 50).unwrap(),
            7 if current != idle && live.len() > 1 => {
                s.exit(CPU).unwrap();
                live.retain(|t| *t != current);
            }
            8 => s.yield_now(CPU),
            _ => {
                now += 1;
                s.tick(CPU, now);
            }
        }
        let blocked_or_gone = s.state(current) != Ok(State::Running);
        if blocked_or_gone || s.resched_needed(CPU) || rng.below(4) == 0 {
            s.schedule(CPU, now);
        }
        while let Some(t) = s.take_exited() {
            s.release(t).unwrap();
        }
        let running = s.current(CPU).unwrap();
        assert_eq!(s.state(running), Ok(State::Running), "step {step}");
        assert_eq!(s.threads(), live.len() + 1, "step {step}");
        let mut best = None;
        for t in &live {
            match s.state(*t).unwrap() {
                State::Ready => best = best.max(Some(s.priority(*t).unwrap())),
                State::Running => assert_eq!(*t, running),
                State::Blocked(_) => assert!(deadline[t] > now, "step {step}: overdue"),
                other => panic!("step {step}: {other:?}"),
            }
        }
        if !s.resched_needed(CPU) {
            if running == idle {
                assert_eq!(best, None, "step {step}: idle with work to do");
            } else {
                assert!(best <= Some(s.priority(running).unwrap()), "step {step}");
            }
        }
    }
}

#[test]
fn a_pair_that_hands_over_takes_one_turn_together() {
    let (mut s, a, _) = boot(5);
    let (b, c) = (spawn(&mut s, 5), spawn(&mut s, 5));
    // `a` and `b` wake and wait for each other all the time, a tick apart,
    // and `c` only computes.
    let mut now = 0;
    let mut ran = [0_u32; 3];
    for _ in 0..50 * SLICE_TICKS {
        let me = s.current(0).unwrap();
        ran[[a, b, c].iter().position(|t| *t == me).unwrap()] += 1;
        now += 1;
        s.tick(0, now);
        if s.resched_needed(0) && s.schedule(0, now).is_some() {
            continue;
        }
        if me != c {
            let other = if me == a { b } else { a };
            s.wake(other).unwrap();
            s.hand_over(0, other);
            if s.block(0, Wait::Park, NEVER, now) {
                s.schedule(0, now);
            }
        }
    }
    let (pair, alone) = (ran[0] + ran[1], ran[2]);
    assert!(pair > 0 && ran[0] > 0 && ran[1] > 0, "{ran:?}");
    assert!(alone * 10 >= pair * 9 && pair * 10 >= alone * 9, "{ran:?}");
}

#[test]
fn a_hand_over_never_runs_a_lower_priority_first() {
    let (mut s, _, _) = boot(5);
    let (low, same, last) = (spawn(&mut s, 4), spawn(&mut s, 5), spawn(&mut s, 5));
    s.hand_over(0, low);
    s.hand_over(0, last);
    assert!(s.block(0, Wait::Park, NEVER, 0));
    assert_eq!(s.schedule(0, 0).unwrap().to, last);
    assert!(s.block(0, Wait::Park, NEVER, 0));
    assert_eq!(s.schedule(0, 0).unwrap().to, same);
}
