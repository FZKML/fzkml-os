//! The rules on the host. The same model over IPC, with every case of the Python
//! reference, is for the boot test (`tests/services/models.services`).

use fzkml_graph::GraphError;
use fzkml_model_format::FormatError;
use fzkml_models::message::{ABOUT, IS, OUTPUT, REFUSED, RUN};
use fzkml_models::{
    About, List, ListError, Loaded, MAX_VALUES, Refusal, Reply, Request, Server, Unusable, Values,
};
use fzkml_runtime::Slot;
use fzkml_runtime::abi::{IpcBuffer, MSG_FLAG_CALL};
use fzkml_runtime::ipc::{Message, Transfer};
use std::cell::Cell;
use zerocopy::FromZeros;

const GLYPHS: &[u8] = include_bytes!("../../fzkml-graph/tests/vectors/glyphs-v0.fzmodel");
const CASES: &str = include_str!("../../fzkml-graph/tests/vectors/glyphs-v0.txt");
const LIST: &str = include_str!("../../../tests/services/models.list");

/// `m` as it arrives through a capability with this badge.
fn from(badge: u64, m: &Message) -> Message {
    let mut buffer = IpcBuffer::new_zeroed();
    m.store(&mut buffer);
    buffer.badge = badge;
    buffer.flags = MSG_FLAG_CALL;
    Message::load(&buffer)
}

fn with(test: impl FnOnce(&Server<'_, '_>, &[Loaded<'_>])) {
    let list = List::parse(LIST.as_bytes()).unwrap();
    let models: Vec<_> = list
        .entries()
        .map(|e| Loaded::new(&e, e.path.starts_with("boot/models/").then_some(GLYPHS)))
        .collect();
    test(&Server::new(&models), &models);
}

#[test]
fn a_model_is_refused_for_the_first_thing_that_is_wrong() {
    with(|server, models| {
        assert_eq!(models.len(), 6);
        let (memory, steps) = models[0].needs().unwrap();
        for (i, why) in [
            (0, None),
            (1, Some(Unusable::Graph(GraphError::Memory(memory)))),
            (2, Some(Unusable::Graph(GraphError::Steps(steps)))),
            (3, Some(Unusable::Format(FormatError::Digest))),
            (4, None),
            (5, Some(Unusable::File)),
        ] {
            assert_eq!(models[i].unusable(), why);
            assert_eq!(models[i].needs().is_some(), why.is_none());
            let reply = server.answer(&from(i as u64 + 1, &Request::About.write()), || 0);
            let refused = reply == Reply::Refused(Refusal::Unusable);
            assert_eq!(refused, why.is_some());
        }
        // The limits are the least that is enough.
        for (less, fits) in [(0, true), (1, false)] {
            let mut entry = List::parse(LIST.as_bytes())
                .unwrap()
                .entries()
                .next()
                .unwrap();
            (entry.memory, entry.steps) = (memory - less, steps);
            assert_eq!(Loaded::new(&entry, Some(GLYPHS)).unusable().is_none(), fits);
            (entry.memory, entry.steps) = (memory, steps - less);
            assert_eq!(Loaded::new(&entry, Some(GLYPHS)).unusable().is_none(), fits);
        }
    });
}

#[test]
fn it_answers_what_the_reference_computed() {
    with(|server, _| {
        let numbers = |t: &str| -> Vec<i32> { t.split(' ').map(|v| v.parse().unwrap()).collect() };
        for line in CASES.lines() {
            let (input, output) = line.split_once('|').unwrap();
            let request = Request::Run(Values::new(&numbers(input)).unwrap());
            let reply = server.answer(&from(1, &request.write()), || 7);
            assert_eq!(reply, Reply::Output(Values::new(&numbers(output)).unwrap()));
        }
        for nobody in [0, 7, u64::MAX] {
            let reply = server.answer(&from(nobody, &Request::About.write()), || 0);
            assert_eq!(reply, Reply::Refused(Refusal::NoModel));
        }
    });
}

#[test]
fn the_clock_is_asked_between_operations() {
    with(|server, _| {
        let run = from(1, &Request::Run(Values::new(&[0; 64]).unwrap()).write());
        // Model 1 has 5 s. A clock that goes on by `step` whenever it is asked.
        let clock = |step: u64| {
            let t = Cell::new(0u64);
            move || t.replace(t.get() + step)
        };
        let late = Reply::Refused(Refusal::TimeLimit);
        assert_ne!(server.answer(&run, clock(1)), late);
        // Microseconds: ten milliseconds for each operation are far from too long.
        assert_ne!(server.answer(&run, clock(10_000_000)), late);
        assert_eq!(server.answer(&run, clock(5_000_000_000)), late);
        // The third operation is where this one is too late.
        assert_eq!(server.answer(&run, clock(1_700_000_000)), late);
        // No overflow at the end of time.
        assert_ne!(server.answer(&run, || u64::MAX - 1), late);
    });
}

#[test]
fn a_list_has_one_form() {
    let good = LIST.lines().nth(2).unwrap();
    let d = good.split(' ').nth(3).unwrap();
    let parse = |text: String| List::parse(text.as_bytes()).map(|l| l.entries().count());
    assert_eq!(parse(format!("fzkml-models 1\n{good}\n\0\0")), Ok(1));
    assert_eq!(parse("fzkml-models 1".into()), Ok(0));
    for bad in [
        "",
        "fzkml-models 2\n",
        " fzkml-models 1\n",
        "fzkml-models 1\r\n",
    ] {
        assert_eq!(parse(bad.into()), Err(ListError(1)), "{bad:?}");
    }
    for bad in [
        format!("model 0 a {d} 1 1 1"),
        format!("model 01 a {d} 1 1 1"),
        format!("model +1 a {d} 1 1 1"),
        format!("model 1 a {d} 1 1"),
        format!("model 1 a {d} 1 1 1 1"),
        format!("model 1 a {d} 1 1 1 "),
        format!("model 1  a {d} 1 1 1"),
        format!("model 1 a {d}0 1 1 1"),
        format!("model 1 a {} 1 1 1", &d[2..]),
        format!("model 1 a {} 1 1 1", d.to_uppercase()),
        format!("model 1 a {d} 1 1 4294967296"),
        format!("model 1 a {d} 18446744073709551616 1 1"),
        format!("model 1 a {d} 1 1 1\r"),
        format!("models 1 a {d} 1 1 1"),
    ] {
        let text = format!("fzkml-models 1\n# x\n{bad}\n");
        assert_eq!(parse(text), Err(ListError(3)), "{bad:?}");
    }
    let many = |n: u64| {
        let lines: Vec<_> = (1..=n)
            .map(|i| format!("model {i} a {d} 1 1 1\n"))
            .collect();
        parse(format!("fzkml-models 1\n{}", lines.concat()))
    };
    assert_eq!(many(16), Ok(16));
    assert_eq!(many(17), Err(ListError(18)));
    // Ascending, so none twice.
    for (a, b, good) in [(1, 2, true), (2, 2, false), (2, 1, false)] {
        let text = format!("fzkml-models 1\nmodel {a} a {d} 1 1 1\nmodel {b} a {d} 1 1 1");
        assert_eq!(parse(text).is_ok(), good);
    }
}

#[test]
fn messages_have_one_form() {
    let values = |n: usize| Values::new(&(0..n as i32).map(|i| i - 5).collect::<Vec<_>>());
    assert!(values(MAX_VALUES + 1).is_none());
    for n in [0, 1, 2, 63, MAX_VALUES] {
        let v = values(n).unwrap();
        assert_eq!(v.as_ref().len(), n);
        assert_eq!(
            Request::read(&Request::Run(v).write()),
            Some(Request::Run(v))
        );
        assert_eq!(
            Reply::read(&Reply::Output(v).write()),
            Some(Reply::Output(v))
        );
    }
    let about = Reply::About(About {
        digest: core::array::from_fn(|i| i as u8),
        inputs: 64,
        outputs: 10,
        min: i32::MIN,
        max: i32::MAX,
    });
    assert_eq!(Reply::read(&about.write()), Some(about));
    for why in Refusal::ALL {
        let r = Reply::Refused(why);
        assert_eq!(Reply::read(&r.write()), Some(r));
    }
    let request = |label, words: &[u64]| Request::read(&Message::new(label, words).unwrap());
    let reply = |label, words: &[u64]| Reply::read(&Message::new(label, words).unwrap());
    for (label, words) in [
        (0, &[][..]),
        (3, &[]),
        (ABOUT, &[0]),
        (RUN, &[]),
        (RUN, &[1]),
        (RUN, &[1, 0, 0]),
        // Something behind the last value.
        (RUN, &[1, 1 << 32]),
        (RUN, &[u64::MAX, 0]),
        (RUN, &[MAX_VALUES as u64 + 1]),
    ] {
        assert_eq!(request(label, words), None, "{label} {words:?}");
    }
    for (label, words) in [
        (0, &[][..]),
        (IS, &[0; 7]),
        (IS, &[0, 0, 0, 0, 0, 0, 1 << 31, 0]),
        (OUTPUT, &[1]),
        (REFUSED, &[0]),
        (REFUSED, &[9]),
        (REFUSED, &[1, 1]),
    ] {
        assert_eq!(reply(label, words), None, "{label} {words:?}");
    }
    let mut with_cap = Request::About.write();
    with_cap.attach(Slot(20), Transfer::Copy).unwrap();
    assert_eq!(Request::read(&with_cap), None);
}
