//! The manifest's rules, the restart policy and the lines.

use fzkml_abi::{MAX_LOG_RECORD, ObjectType, Right};
use fzkml_supervise::manifest::{
    self, Grant, MAX_GRANTS, MAX_MEMORY, MAX_NAME, MAX_OBJECTS, MAX_SERVICES, MAX_SIZE,
    ManifestError, Problem, Source,
};
use fzkml_supervise::{Decision, End, Event, Restart, Runs};

const GOOD: &str = "\
# Two services.
fzkml-services 1
endpoint answers
notification ticks

service echo
file bin/echo
memory 1M
slots 32
restart on-failure 3
grant 16 answers receive

service client
file bin/client
memory 512K
slots 18
restart never
grant 4 log write
grant 16 answers send grant badge 18446744073709551615
grant 17 ticks receive
args one  two

main client
";

#[test]
fn a_good_manifest() {
    let m = manifest::parse(GOOD.as_bytes()).unwrap();
    assert_eq!(m.objects.len(), 2);
    assert_eq!(m.objects[1].kind, ObjectType::Notification);
    let [echo, client] = &m.services[..] else {
        panic!("{m:?}")
    };
    assert_eq!((echo.name, echo.file), ("echo", "bin/echo"));
    assert_eq!((echo.memory, echo.slots, echo.args), (1 << 20, 32, ""));
    assert_eq!(echo.restart, Restart::OnFailure(3));
    assert_eq!((client.memory, client.args), (512 << 10, "one  two"));
    assert_eq!(client.restart, Restart::Never);
    let log = Grant {
        slot: 4,
        source: Source::Log,
        rights: Right::Write.bit(),
        badge: 0,
    };
    let answers = Grant {
        slot: 16,
        source: Source::Object(0),
        rights: Right::Send.bit() | Right::Grant.bit(),
        badge: u64::MAX,
    };
    assert_eq!(client.grants[..2], [log, answers]);
    assert_eq!(m.main, Some(1));
}

#[test]
fn a_service_can_have_what_lending_memory_takes() {
    let with = |grants: &str| GOOD.replace("grant 16 answers receive\n", grants);
    let text = with("grant 1 process create\ngrant 2 space control\ngrant 16 answers receive\n");
    let m = manifest::parse(text.as_bytes()).unwrap();
    let got: Vec<_> = m.services[0]
        .grants
        .iter()
        .map(|g| (g.slot, g.source, g.rights))
        .collect();
    let want = [
        (1, Source::Process, Right::Create.bit()),
        (2, Source::Space, Right::Control.bit()),
        (16, Source::Object(0), Right::Receive.bit()),
    ];
    assert_eq!(got, want);
    for (bad, problem) in [
        ("grant 1 process control\n", Problem::Rights),
        ("grant 1 process create copy\n", Problem::Rights),
        ("grant 2 space create\n", Problem::Rights),
        ("grant 2 process create\n", Problem::Slot),
        ("grant 1 space control\n", Problem::Slot),
        ("grant 17 space control\n", Problem::Slot),
        ("grant 1 process create badge 1\n", Problem::Form),
        ("grant 16 answers create\n", Problem::Rights),
        ("grant 16 answers control\n", Problem::Rights),
    ] {
        let e = manifest::parse(with(bad).as_bytes()).unwrap_err();
        assert_eq!((e.line, e.problem), (11, problem), "{bad}");
    }
    for name in ["process", "space", "log"] {
        let text = GOOD.replace("notification ticks", &format!("notification {name}"));
        let e = manifest::parse(text.as_bytes()).unwrap_err();
        assert_eq!(e.problem, Problem::Duplicate, "{name}");
    }
}

#[test]
fn a_region_can_only_be_read() {
    let with = |object: &str, grant: &str| {
        let text = GOOD.replace("notification ticks", object);
        text.replace("grant 17 ticks receive", grant)
    };
    let text = with("region ticks etc/data", "grant 17 ticks read");
    let m = manifest::parse(text.as_bytes()).unwrap();
    assert_eq!(m.objects[0].file, "");
    assert_eq!(
        (m.objects[1].kind, m.objects[1].file),
        (ObjectType::MemoryRegion, "etc/data")
    );
    assert_eq!(m.services[1].grants[2].rights, Right::Read.bit());
    for (object, grant, line, problem) in [
        ("region ticks", "grant 17 ticks read", 4, Problem::Form),
        ("region ticks ", "grant 17 ticks read", 4, Problem::Form),
        ("region ticks a b", "grant 17 ticks read", 4, Problem::Form),
        ("region log a", "grant 17 ticks read", 4, Problem::Duplicate),
        (
            "region ticks a",
            "grant 17 ticks write",
            20,
            Problem::Rights,
        ),
        (
            "region ticks a",
            "grant 17 ticks read badge 1",
            20,
            Problem::Form,
        ),
        ("endpoint ticks", "grant 17 ticks read", 20, Problem::Rights),
    ] {
        let text = with(object, grant);
        let refused = manifest::parse(text.as_bytes());
        assert_eq!(
            refused,
            Err(ManifestError { line, problem }),
            "{object}, {grant}"
        );
    }
}

/// `GOOD` with one text replaced is refused at this line.
#[test]
fn bad_manifests_are_refused() {
    let long = "a".repeat(MAX_NAME + 1);
    let cases: &[(&str, &str, usize, Problem)] = &[
        ("fzkml-services 1", "fzkml-services 2", 2, Problem::Version),
        ("fzkml-services 1\n", "", 2, Problem::Version),
        ("endpoint answers", "endpoint Answers", 3, Problem::Name),
        ("endpoint answers", "endpoint ", 3, Problem::Name),
        ("endpoint answers", "endpoint a b", 3, Problem::Name),
        ("endpoint answers", "endpoint", 3, Problem::Form),
        ("endpoint answers", "endpoint log", 3, Problem::Duplicate),
        (
            "endpoint answers",
            &format!("endpoint {long}"),
            3,
            Problem::Name,
        ),
        ("endpoint answers", "region answers", 3, Problem::Form),
        (
            "endpoint answers",
            " endpoint answers",
            3,
            Problem::Unexpected,
        ),
        ("endpoint answers", "endpoint\tanswers", 3, Problem::NotText),
        ("endpoint answers", "endpoint é", 3, Problem::NotText),
        (
            "notification ticks",
            "endpoint answers",
            4,
            Problem::Duplicate,
        ),
        (
            "notification ticks",
            "grant 16 answers send",
            4,
            Problem::Unexpected,
        ),
        ("notification ticks", "args x", 4, Problem::Unexpected),
        ("notification ticks", "main echo", 4, Problem::Unknown),
        ("file bin/echo\n", "", 7, Problem::Unexpected),
        ("file bin/echo", "file bin/echo x", 7, Problem::Form),
        ("memory 1M", "memory 1", 8, Problem::Number),
        ("memory 1M", "memory 0M", 8, Problem::Number),
        ("memory 1M", "memory 01M", 8, Problem::Number),
        ("memory 1M", "memory +1M", 8, Problem::Number),
        ("memory 1M", "memory 1048577M", 8, Problem::Number),
        (
            "memory 1M",
            "memory 99999999999999999999K",
            8,
            Problem::Number,
        ),
        ("slots 32", "slots 15", 9, Problem::Number),
        ("slots 32", "slots 1025", 9, Problem::Number),
        (
            "restart on-failure 3",
            "restart on-failure 0",
            10,
            Problem::Number,
        ),
        (
            "restart on-failure 3",
            "restart on-failure",
            10,
            Problem::Form,
        ),
        ("restart on-failure 3", "restart always", 10, Problem::Form),
        ("restart on-failure 3", "restart never 1", 10, Problem::Form),
        ("16 answers receive", "16 answers", 11, Problem::Rights),
        (
            "16 answers receive",
            "16 answers receive receive",
            11,
            Problem::Rights,
        ),
        ("16 answers receive", "16 answers copy", 11, Problem::Rights),
        (
            "16 answers receive",
            "16 answers send grant copy",
            11,
            Problem::Rights,
        ),
        (
            "16 answers receive",
            "16 answers receive copy badge 1",
            11,
            Problem::Rights,
        ),
        (
            "16 answers receive",
            "16 answers write",
            11,
            Problem::Rights,
        ),
        (
            "16 answers receive",
            "16 answers  receive",
            11,
            Problem::Rights,
        ),
        (
            "16 answers receive",
            "16 nobody receive",
            11,
            Problem::Unknown,
        ),
        (
            "16 answers receive",
            "15 answers receive",
            11,
            Problem::Slot,
        ),
        (
            "16 answers receive",
            "32 answers receive",
            11,
            Problem::Slot,
        ),
        (
            "16 answers receive",
            "16 answers receive badge 0",
            11,
            Problem::Number,
        ),
        ("service client", "service echo", 13, Problem::Duplicate),
        ("grant 4 log write", "grant 16 log write", 18, Problem::Slot),
        ("grant 4 log write", "grant 4 log send", 18, Problem::Rights),
        (
            "grant 4 log write",
            "grant 4 log write badge 1",
            18,
            Problem::Form,
        ),
        (
            "grant 4 log write",
            "grant 4 answers send",
            18,
            Problem::Slot,
        ),
        ("17 ticks receive", "16 ticks receive", 20, Problem::Slot),
        ("17 ticks receive", "17 ticks grant", 20, Problem::Rights),
        ("args one  two", "args ", 21, Problem::Form),
        ("main client", "args three", 23, Problem::Unexpected),
        (
            "main client",
            "grant 17 ticks send",
            23,
            Problem::Unexpected,
        ),
        ("main client", "endpoint late", 23, Problem::Unexpected),
        ("main client", "main nobody", 23, Problem::Unknown),
        (
            "main client",
            "main client\nmain echo",
            24,
            Problem::Unexpected,
        ),
        (
            "main client",
            "service last\nfile x",
            24,
            Problem::Incomplete,
        ),
    ];
    for &(from, to, line, problem) in cases {
        assert!(GOOD.contains(from), "{from}");
        let bad = GOOD.replacen(from, to, 1);
        let got = manifest::parse(bad.as_bytes());
        assert_eq!(got, Err(ManifestError { line, problem }), "{from} -> {to}");
    }
    for (text, problem) in [
        (&b""[..], Problem::Version),
        (b"fzkml-services 1", Problem::Incomplete),
        (b"\xFF", Problem::NotText),
        (&[b'#'; MAX_SIZE + 1], Problem::TooLong),
    ] {
        let got = manifest::parse(text).unwrap_err();
        assert_eq!((got.line, got.problem), (1, problem));
    }
}

fn service(n: usize, grants: usize) -> String {
    let mut s = format!("service s{n}\nfile f\nmemory {MAX_MEMORY}K\nslots 1024\nrestart never\n");
    s = s.replace(&format!("{MAX_MEMORY}K"), &format!("{}M", MAX_MEMORY >> 20));
    for g in 0..grants {
        s += &format!("grant {} o0 send\n", 16 + g);
    }
    s
}

#[test]
fn the_limits_are_reachable_and_kept() {
    let text = |objects: usize, services: usize, grants: usize| {
        let mut s = String::from("fzkml-services 1\n");
        (0..objects).for_each(|n| s += &format!("endpoint o{n}\n"));
        (0..services).for_each(|n| s += &service(n, grants));
        s
    };
    let problem = |s: String| {
        manifest::parse(s.as_bytes())
            .map(|_| ())
            .map_err(|e| e.problem)
    };
    assert_eq!(problem(text(MAX_OBJECTS, MAX_SERVICES, MAX_GRANTS)), Ok(()));
    let too_many = Err(Problem::TooMany);
    assert_eq!(problem(text(MAX_OBJECTS + 1, 1, 0)), too_many);
    assert_eq!(problem(text(1, MAX_SERVICES + 1, 0)), too_many);
    assert_eq!(problem(text(1, 1, MAX_GRANTS + 1)), too_many);
}

/// Damage a good manifest at random: it is refused or still keeps the rules,
/// and nothing panics.
#[test]
fn damaged_manifests() {
    let mut seed = 0x310_u64;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % below
    };
    let words: Vec<&str> = GOOD.split_inclusive([' ', '\n']).collect();
    for _ in 0..if cfg!(miri) { 50 } else { 50_000 } {
        let mut w = words.clone();
        for _ in 0..=next(3) {
            let (a, b) = (next(w.len()), next(w.len()));
            match next(3) {
                0 => w.swap(a, b),
                1 => w[a] = w[b],
                _ => drop(w.remove(a)),
            }
        }
        let text = w.concat();
        let Ok(m) = manifest::parse(text.as_bytes()) else {
            continue;
        };
        for s in &m.services {
            assert!(s.memory > 0 && !s.file.is_empty());
            assert!(s.grants.is_sorted_by(|a, b| a.slot < b.slot));
            for g in &s.grants {
                assert!(g.slot < s.slots && g.rights != 0);
                // Only of what leads to this service.
                let endpoint = g.rights & Right::Receive.bit() != 0 && g.badge == 0;
                assert!(g.rights & Right::Copy.bit() == 0 || endpoint);
                let own = Right::Control.bit() | Right::Create.bit();
                match g.source {
                    Source::Process => assert_eq!((g.slot, g.rights), (1, 1 << 8)),
                    Source::Space => assert_eq!((g.slot, g.rights), (2, 1 << 7)),
                    Source::Log => assert_eq!((g.slot, g.rights & own), (4, 0)),
                    Source::Object(_) => assert!(g.slot >= 16 && g.rights & own == 0),
                }
            }
        }
    }
}

#[test]
fn restarts_stop_at_the_budget() {
    let mut r = Runs::new(Restart::OnFailure(2));
    assert_eq!((r.run(), r.left()), (1, 2));
    assert_eq!(r.ended(End::Fault), Decision::Restart);
    assert_eq!(r.ended(End::Exit(101)), Decision::Restart);
    assert_eq!((r.run(), r.left()), (3, 0));
    assert_eq!(r.ended(End::Killed), Decision::GiveUp);
    assert_eq!((r.run(), r.left()), (3, 0));

    let mut r = Runs::new(Restart::OnFailure(2));
    assert_eq!(r.ended(End::Exit(0)), Decision::Finished);
    assert_eq!(
        Runs::new(Restart::Never).ended(End::Fault),
        Decision::GiveUp
    );
    assert_eq!(
        Runs::new(Restart::Never).ended(End::Exit(0)),
        Decision::Finished
    );
}

#[test]
fn events_are_lines() {
    let longest = "s".repeat(MAX_NAME);
    let (service, run) = (longest.as_str(), u32::MAX);
    let fault = Event::Fault {
        service,
        run,
        words: [u64::MAX; 6],
    };
    let line = fault.to_string();
    assert!(line.len() <= MAX_LOG_RECORD, "{}", line.len());
    let fault = Event::Fault {
        service: "crash",
        run: 2,
        words: [1, 14, 6, 0x1_0000, 0x7FFF_002F_FFF8, 0],
    };
    let cases = [
        (
            fault,
            "FZKML-INIT fault service=crash run=2 vector=14 error=0x6 rip=0x10000 \
             address=0x7fff002ffff8 thread=0",
        ),
        (
            Event::Start {
                service: "echo",
                run: 1,
                left: 3,
            },
            "FZKML-INIT start service=echo run=1 left=3",
        ),
        (
            Event::GaveUp {
                service: "crash",
                runs: 3,
            },
            "FZKML-INIT gave-up service=crash runs=3",
        ),
    ];
    for (event, want) in cases {
        assert_eq!(event.to_string(), want);
    }
}

#[test]
fn a_service_can_copy_what_leads_to_itself() {
    let text = "fzkml-services 1\nendpoint e\nnotification n\nregion r f\n\nservice a\nfile a\n\
                memory 1M\nslots 32\nrestart never\ngrant 16 ";
    let rights = |g: &str| {
        let text = format!("{text}{g}\n");
        manifest::parse(text.as_bytes()).map(|m| m.services[0].grants[0].rights)
    };
    let all = [Right::Send, Right::Receive, Right::Grant, Right::Copy];
    let bits = all.iter().fold(0, |b, r| b | r.bit());
    assert_eq!(rights("e send receive grant copy"), Ok(bits));
    for bad in [
        "n receive copy",
        "r read copy",
        "e copy",
        "e copy copy receive",
    ] {
        assert!(rights(bad).is_err(), "{bad}");
    }
}
