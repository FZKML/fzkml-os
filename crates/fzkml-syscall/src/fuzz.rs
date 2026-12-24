//! Shared by the cargo-fuzz target and `tests/dispatch.rs`: make system calls
//! with arbitrary registers and check what must hold whatever they are.

use fzkml_abi::{EntropyState, Error, MAX_ENTROPY, Syscall};

use crate::{Kernel, Registers, handle};

/// The one range the model process can write.
pub const WRITABLE: core::ops::Range<u64> = 0x50_0000..0x50_1000;

/// A kernel that answers from the input and checks how it is asked.
#[derive(Debug)]
pub struct Model {
    /// The state of the generator.
    pub entropy: EntropyState,
    /// What capability calls return.
    pub answer: Result<[u64; 4], Error>,
    /// The last range found writable in this call.
    checked: Option<(u64, usize)>,
    /// How often the kernel was asked to do something in this call.
    pub effects: usize,
}

impl Model {
    /// A model that has not been called.
    #[must_use]
    pub fn new(entropy: EntropyState, answer: Result<[u64; 4], Error>) -> Self {
        Self {
            entropy,
            answer,
            checked: None,
            effects: 0,
        }
    }
}

impl Kernel for Model {
    fn capability_call(&mut self, call: Syscall, args: &[u64; 6]) -> Result<[u64; 4], Error> {
        assert!(args[call.arg_count()..].iter().all(|a| *a == 0));
        self.effects += 1;
        self.answer
    }

    fn yield_now(&mut self) {
        self.effects += 1;
    }

    fn exit(&mut self, _: u64) {
        self.effects += 1;
    }

    fn now_ns(&mut self) -> u64 {
        self.effects += 1;
        0x1234
    }

    fn entropy_state(&mut self) -> EntropyState {
        self.entropy
    }

    fn entropy_fill(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        assert!(matches!(
            self.entropy,
            EntropyState::Ready | EntropyState::TestDeterministic
        ));
        self.effects += 1;
        buf.fill(0xA5);
        Ok(())
    }

    fn user_can_write(&mut self, addr: u64, len: usize) -> bool {
        let ok = addr >= WRITABLE.start
            && addr
                .checked_add(len as u64)
                .is_some_and(|end| end <= WRITABLE.end);
        self.checked = ok.then_some((addr, len));
        ok
    }

    fn copy_to_user(&mut self, addr: u64, bytes: &[u8]) -> Result<(), Error> {
        assert_eq!(self.checked, Some((addr, bytes.len())), "unchecked copy");
        assert!(bytes.iter().all(|b| *b == 0xA5), "not the generator's");
        self.effects += 1;
        Ok(())
    }
}

/// Make one call and check the convention.
pub fn call(model: &mut Model, before: Registers) -> Registers {
    model.checked = None;
    model.effects = 0;
    let mut after = before;
    handle(model, &mut after);
    let status = Error::from_code(after.rax).expect("not a status code");
    assert_eq!([after.r8, after.r9], [before.r8, before.r9]);
    let old = [before.rdi, before.rsi, before.rdx, before.r10];
    let new = [after.rdi, after.rsi, after.rdx, after.r10];

    let Some(nr) = Syscall::from_code(before.rax) else {
        assert_eq!(status, Error::InvalidSyscall);
        assert_eq!(new, old);
        assert_eq!(model.effects, 0);
        return after;
    };
    assert_ne!(status, Error::InvalidSyscall);
    let results = nr.result_count();
    assert_eq!(new[results..], old[results..], "a register was not kept");
    if status != Error::Ok {
        assert!(new[..results].iter().all(|r| *r == 0), "result on failure");
    }
    let args = [
        before.rdi, before.rsi, before.rdx, before.r10, before.r8, before.r9,
    ];
    let malformed = (0..6).any(|i| {
        let bits = if i < nr.arg_count() {
            nr.arg_bits(i)
        } else {
            0
        };
        bits < 64 && args[i] >> bits != 0
    });
    if malformed {
        assert_eq!(status, Error::InvalidArgument);
        assert_eq!(model.effects, 0, "a malformed call had an effect");
    }
    if nr == Syscall::EntropyGet && status == Error::Ok {
        assert!(args[1] <= MAX_ENTROPY as u64);
        assert!(WRITABLE.contains(&args[0]) || args[1] == 0);
    }
    after
}

/// Make the calls `data` describes: 58 bytes each, a selector, an answer and
/// seven registers.
pub fn run(data: &[u8]) {
    for c in data.as_chunks::<58>().0 {
        let word = |i: usize| {
            let mut w = [0; 8];
            w.copy_from_slice(&c[2 + 8 * i..10 + 8 * i]);
            u64::from_le_bytes(w)
        };
        let pick = usize::from(c[1]);
        let answer = match Error::ALL[pick % Error::ALL.len()] {
            // Not the kernel's to give.
            Error::Ok | Error::InvalidSyscall => Ok([!0; 4]),
            e => Err(e),
        };
        let entropy = EntropyState::ALL[usize::from(c[0] >> 6)];
        // Arbitrary numbers are nearly all unknown, and arbitrary registers
        // nearly all malformed, so bits of the selector ask for likelier ones.
        let known = Syscall::ALL[pick % Syscall::ALL.len()];
        let mut a = [1, 2, 3, 4, 5, 6].map(word);
        if c[0] & 1 != 0 {
            for (i, a) in a.iter_mut().enumerate() {
                let bits = if i < known.arg_count() {
                    known.arg_bits(i)
                } else {
                    0
                };
                *a &= 1_u64.checked_shl(bits).unwrap_or(0).wrapping_sub(1);
            }
        }
        if c[0] & 2 != 0 {
            a[0] = WRITABLE.start + a[0] % 0x1100;
            a[1] %= 0x120;
        }
        let regs = Registers {
            rax: if c[0] & 4 != 0 { known.code() } else { word(0) },
            rdi: a[0],
            rsi: a[1],
            rdx: a[2],
            r10: a[3],
            r8: a[4],
            r9: a[5],
        };
        call(&mut Model::new(entropy, answer), regs);
    }
}
