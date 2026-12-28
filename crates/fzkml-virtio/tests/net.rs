//! The network driver against a model card, honest and lying. tools/qtest
//! runs it against QEMU's card.

use fzkml_virtio::fuzz_net::{Card, Lie, run};
use fzkml_virtio::net::{BUFFERS, LARGEST_FRAME, NetworkError, Vectors};
use fzkml_virtio::{Error, Platform};

#[test]
fn a_full_queue_pushes_back_until_a_frame_is_done() {
    let mut card = Card::default();
    let mut network = card.start(None).unwrap();
    for n in 0..BUFFERS as u8 {
        network.send(&mut card, &[n; 60]).unwrap();
    }
    assert_eq!(
        network.send(&mut card, &[99; 60]),
        Err(NetworkError::WouldBlock)
    );
    let mut out = [0; LARGEST_FRAME];
    assert_eq!(card.transmit(&mut out, Lie::default()), Some(60));
    network.send(&mut card, &[16; 60]).unwrap();
    for n in 1..=BUFFERS as u8 {
        assert_eq!(card.transmit(&mut out, Lie::default()), Some(60));
        assert_eq!(out[..60], [n; 60]);
    }
    assert_eq!(card.transmit(&mut out, Lie::default()), None);
}

#[test]
fn received_buffers_go_back_to_the_card() {
    let mut card = Card::default();
    let mut network = card.start(None).unwrap();
    let mut out = [0; LARGEST_FRAME];
    for round in 0..5u8 {
        for n in 0..BUFFERS as u8 {
            assert!(card.deliver(&[round ^ n; LARGEST_FRAME], Lie::default()));
        }
        assert!(!card.deliver(&[0; 60], Lie::default()), "no buffer is left");
        for n in 0..BUFFERS as u8 {
            assert_eq!(
                network.receive(&mut card, &mut out),
                Ok(Some(LARGEST_FRAME))
            );
            assert_eq!(out, [round ^ n; LARGEST_FRAME]);
        }
        assert_eq!(network.receive(&mut card, &mut out), Ok(None));
    }
}

#[test]
fn a_card_that_lies_is_given_up_and_hands_nothing_out() {
    let written = |n| Lie {
        written: Some(n),
        ..Lie::default()
    };
    let id = |n| Lie {
        id: Some(n),
        ..Lie::default()
    };
    for lie in [
        // Nothing, half a header, a header alone, one byte too many.
        written(0),
        written(11),
        written(12),
        written(12 + LARGEST_FRAME as u32 + 1),
        written(u32::MAX),
        id(16),
        id(0x1_0000),
        Lie {
            index: 16,
            ..Lie::default()
        },
        Lie {
            header: [1, 0],
            ..Lie::default()
        },
        Lie {
            header: [0, 1],
            ..Lie::default()
        },
    ] {
        let mut card = Card::default();
        let mut network = card.start(None).unwrap();
        assert!(card.deliver(&[1; 60], lie));
        let mut out = [0x5A; LARGEST_FRAME];
        assert_eq!(
            network.receive(&mut card, &mut out),
            Err(NetworkError::Gone),
            "{lie:?}"
        );
        assert_eq!(out, [0x5A; LARGEST_FRAME], "{lie:?}");
        assert_eq!(network.send(&mut card, &[0; 60]), Err(NetworkError::Gone));
    }
    // A sent frame the card says it wrote to.
    let mut card = Card::default();
    let mut network = card.start(None).unwrap();
    network.send(&mut card, &[0; 60]).unwrap();
    card.transmit(&mut [0; LARGEST_FRAME], written(1)).unwrap();
    assert_eq!(network.send(&mut card, &[0; 60]), Err(NetworkError::Gone));
}

#[test]
fn cards_that_cannot_be_used_do_not_start() {
    let case = |change: fn(&mut Card)| {
        let mut card = Card::default();
        change(&mut card);
        card.start(None).map(|_| ()).unwrap_err()
    };
    assert_eq!(case(|c| c.features &= !(1 << 5)), Error::Features);
    assert_eq!(case(|c| c.config[0] = 0x53), Error::Configuration);
    assert_eq!(case(|c| c.config = [0; 8]), Error::Configuration);
    assert_eq!(case(|c| c.gone = Some(u32::MAX)), Error::Reset);
}

#[test]
fn the_link() {
    let mut card = Card::default();
    let mut network = card.start(None).unwrap();
    assert_eq!(network.link_up(&mut card), Ok(true));
    card.config[6] = 0;
    assert_eq!(network.link_up(&mut card), Ok(false));
    card.gone = Some(0);
    assert_eq!(network.link_up(&mut card), Err(NetworkError::Gone));
    // Removed at any moment of the question: never an answer.
    for step in 1..=12 {
        let mut card = Card::default();
        let mut network = card.start(None).unwrap();
        card.steps = 0;
        card.gone_at = Some(step);
        assert_eq!(
            network.link_up(&mut card),
            Err(NetworkError::Gone),
            "{step}"
        );
    }
    // A card that cannot say: the byte is not looked at.
    let mut card = Card::default();
    card.features &= !(1 << 16);
    card.config[6] = 0;
    let mut network = card.start(None).unwrap();
    assert_eq!(network.link_up(&mut card), Ok(true));
}

#[test]
fn fuzz_seeds() {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for seed in 0..400u32 {
        // Half honest, half with every kind of lie.
        let data: Vec<u8> = (0..1200)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let b = (x >> 40) as u8;
                if i % 4 == 0 && (seed % 2 == 0 || !b.is_multiple_of(16)) {
                    b & 7
                } else {
                    b
                }
            })
            .collect();
        run(&data);
    }
    for seed in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus-net")).unwrap()
    {
        run(&std::fs::read(seed.unwrap().path()).unwrap());
    }
}

const VECTORS: Vectors = Vectors {
    receive: 0,
    transmit: 1,
    link: 2,
};

#[test]
fn interrupts_only_when_vectors_were_given() {
    let mut out = [0; LARGEST_FRAME];
    for (vectors, counted) in [(Some(VECTORS), [2, 1, 1]), (None, [0; 3])] {
        let mut card = Card::default();
        let mut network = card.start(vectors).unwrap();
        for _ in 0..2 {
            assert!(card.deliver(&[1; 60], Lie::default()));
        }
        network.send(&mut card, &[2; 60]).unwrap();
        card.transmit(&mut out, Lie::default()).unwrap();
        card.link(false);
        assert_eq!(network.link_up(&mut card), Ok(false));
        assert_eq!(card.interrupts, counted);
    }
}

#[test]
fn a_vector_the_card_has_no_room_for() {
    for vectors in [
        Vectors {
            receive: 3,
            ..VECTORS
        },
        Vectors {
            transmit: 3,
            ..VECTORS
        },
        Vectors { link: 3, ..VECTORS },
        Vectors {
            link: 0xFFFF,
            ..VECTORS
        },
    ] {
        let mut card = Card::default();
        assert_eq!(
            card.start(Some(vectors)).unwrap_err(),
            Error::Interrupt,
            "{vectors:?}"
        );
        assert_eq!(card.read(4, 0x14, 1), 0, "it was told to reset");
        card.start(Some(VECTORS)).unwrap();
    }
}

#[test]
fn a_card_that_was_given_up_can_be_started_again() {
    let mut card = Card::default();
    let mut out = [0; LARGEST_FRAME];
    for n in 0..5u8 {
        let mut network = card.start(None).unwrap();
        assert!(card.deliver(&[n; 60], Lie::default()));
        assert_eq!(network.receive(&mut card, &mut out), Ok(Some(60)));
        assert_eq!(out[..60], [n; 60]);
        let lie = Lie {
            index: 40,
            ..Lie::default()
        };
        assert!(card.deliver(&[n; 60], lie));
        assert_eq!(
            network.receive(&mut card, &mut out),
            Err(NetworkError::Gone)
        );
        network.stop(&mut card).unwrap();
    }
}

#[test]
fn the_ring_indices_wrap_around() {
    let mut card = Card::default();
    let mut network = card.start(None).unwrap();
    let mut out = [0; LARGEST_FRAME];
    for n in 0..70_000u32 {
        let frame = [n.to_le_bytes(); 15].concat();
        network.send(&mut card, &frame).unwrap();
        assert_eq!(card.transmit(&mut out, Lie::default()), Some(60));
        assert_eq!(out[..60], frame);
        assert!(card.deliver(&frame, Lie::default()));
        assert_eq!(network.receive(&mut card, &mut out), Ok(Some(60)));
        assert_eq!(out[..60], frame);
    }
}
