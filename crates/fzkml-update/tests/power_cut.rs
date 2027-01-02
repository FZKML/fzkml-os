//! Updates on a model of a disk whose power goes at every step, with every outcome
//! for what had not been flushed. The loader is cut as well, and so is the boot
//! after that.
//!
//! The model: a write is in a cache until the next flush. When the power goes, each
//! block written since then has, independently, its old content, the new one, or
//! garbage. A real disk can do worse only by lying about a flush.

use fzkml_update::{ATTEMPTS, Boot, BootState, Copy, Image, Refused, SECTOR, Slot, newest};

/// An image is this many blocks.
const BLOCKS: usize = 2;
/// A block: which image it belongs to, 0 for none. Garbage is `BAD`.
type Block = u64;
const BAD: Block = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "a disk of six sectors")]
enum Sector {
    State([u8; SECTOR]),
    Block(Block),
}

/// Blocks 0 and 1 are the state's copies, then come slot A's and slot B's.
#[derive(Clone)]
struct Disk {
    medium: [Sector; 2 + 2 * BLOCKS],
    cache: Vec<(usize, Sector)>,
    /// How many more writes and flushes there is power for.
    left: usize,
}

/// The power is gone.
#[derive(Debug)]
struct Cut;

impl Disk {
    fn step(&mut self) -> Result<(), Cut> {
        self.left = self.left.checked_sub(1).ok_or(Cut)?;
        Ok(())
    }
    fn write(&mut self, at: usize, v: Sector) -> Result<(), Cut> {
        self.step()?;
        self.cache.push((at, v));
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Cut> {
        self.step()?;
        for (at, v) in self.cache.drain(..) {
            self.medium[at] = v;
        }
        Ok(())
    }
    fn read(&self, at: usize) -> Sector {
        let cached = self.cache.iter().rev().find(|(i, _)| *i == at);
        cached.map_or(self.medium[at], |(_, v)| *v)
    }
    fn sector(&self, at: usize) -> [u8; SECTOR] {
        match self.read(at) {
            Sector::State(s) => s,
            Sector::Block(_) => [0xFF; SECTOR],
        }
    }
    fn state(&self) -> Option<(BootState, Copy)> {
        newest(&self.sector(0), &self.sector(1))
    }
    fn store(&mut self, s: &BootState) -> Result<(), Cut> {
        let at = match self.state().expect("a state to replace").1 {
            Copy::First => 0,
            Copy::Second => 1,
        };
        self.write(at, Sector::State(s.encode()))?;
        self.flush()
    }
    fn block(slot: Slot, i: usize) -> usize {
        2 + slot as usize * BLOCKS + i
    }
    /// What a loader sees by itself: the signature of an image is good if all of it
    /// is there.
    fn whole(&self, slot: Slot, image: &Image) -> bool {
        (0..BLOCKS).all(|i| self.read(Self::block(slot, i)) == Sector::Block(image.version))
    }
    /// Every disk there can be once the power is gone.
    fn after_cut(&self) -> Vec<Disk> {
        let mut all = vec![self.medium];
        for &(at, new) in &self.cache {
            let torn = match new {
                Sector::State(mut s) => {
                    // Half of it is new.
                    s[SECTOR / 2..].fill(0xA5);
                    Sector::State(s)
                }
                Sector::Block(_) => Sector::Block(BAD),
            };
            all = all
                .iter()
                .flat_map(|m| {
                    [None, Some(new), Some(torn)].map(|v| {
                        let mut m = *m;
                        m[at] = v.unwrap_or(m[at]);
                        m
                    })
                })
                .collect();
        }
        all.into_iter()
            .map(|medium| Disk {
                medium,
                cache: Vec::new(),
                left: usize::MAX,
            })
            .collect()
    }
}

fn image(version: u64, floor: u64) -> Image {
    Image {
        version,
        floor,
        manifest: [version as u8; 32],
    }
}

/// Version 5 in slot A, version 4 in slot B, as an earlier update left it.
fn disk(old: &BootState) -> Disk {
    let mut medium = [Sector::Block(0); 2 + 2 * BLOCKS];
    medium[0] = Sector::State(old.encode());
    for slot in [Slot::A, Slot::B] {
        for i in 0..BLOCKS {
            medium[Disk::block(slot, i)] = Sector::Block(old.image(slot).map_or(0, |i| i.version));
        }
    }
    Disk {
        medium,
        cache: Vec::new(),
        left: usize::MAX,
    }
}

/// Steps 1 to 3.
fn update(d: &mut Disk, new: Image) -> Result<Result<(), Refused>, Cut> {
    let (s, _) = d.state().expect("a state");
    let (s, slot) = match s.begin(&new) {
        Ok(x) => x,
        Err(e) => return Ok(Err(e)),
    };
    d.store(&s)?;
    for i in 0..BLOCKS {
        d.write(Disk::block(slot, i), Sector::Block(new.version))?;
    }
    d.flush()?;
    assert!(d.whole(slot, &new));
    d.store(&s.staged(new).expect("in turn"))?;
    Ok(Ok(()))
}

/// Step 4. Returns the version that starts.
fn load(d: &mut Disk) -> Result<u64, Cut> {
    let (s, _) = d.state().expect("one copy of the state is always whole");
    let Boot::Start { slot, store, .. } = s.boot(|slot, i| d.whole(slot, i)) else {
        panic!("no image to start: {s:?}");
    };
    if let Some(next) = store {
        d.store(&next)?;
    }
    let image = s.image(slot).expect("an image in the slot");
    assert!(d.whole(slot, &image), "a broken image was started");
    assert!(
        image.version >= s.floor(),
        "an image below the floor was started"
    );
    Ok(image.version)
}

/// Step 5, by the system that runs.
fn confirm(d: &mut Disk) -> Result<(), Cut> {
    let (s, _) = d.state().expect("a state");
    match s.confirm() {
        Ok(next) => d.store(&next),
        Err(_) => Ok(()),
    }
}

/// `f` on `d`, with the power going at every step, and every disk that can leave.
/// The last one is where it did not go.
fn cuts(d: &Disk, mut f: impl FnMut(&mut Disk) -> Result<(), Cut>) -> Vec<Disk> {
    let mut all = Vec::new();
    for left in 0.. {
        let mut d = d.clone();
        d.left = left;
        let done = f(&mut d).is_ok();
        d.left = usize::MAX;
        if done {
            assert!(d.cache.is_empty(), "something was never flushed");
            all.push(d);
            return all;
        }
        all.extend(d.after_cut());
    }
    unreachable!()
}

/// Boot until it settles. `works`: whether version 6 runs and confirms itself.
fn settle(d: &mut Disk, works: bool) -> Vec<u64> {
    let mut ran = Vec::new();
    for _ in 0..ATTEMPTS + 2 {
        let v = load(d).expect("power");
        ran.push(v);
        if v != 6 || works {
            confirm(d).expect("power");
        }
    }
    ran
}

#[test]
fn no_cut_leaves_a_machine_that_does_not_boot() {
    let old = BootState::installed(image(4, 1));
    let old = old.begin(&image(5, 1)).unwrap().0;
    let old = old.staged(image(5, 1)).unwrap().confirm().unwrap();
    assert_eq!((old.active(), old.floor()), (Slot::B, 1));
    // It will allow no way back, once it is confirmed and not before.
    let new = image(6, 6);

    let mut seen = 0;
    let after_update = cuts(&disk(&old), |d| update(d, new).map(|r| r.unwrap()));
    for d in &after_update {
        // The next boot is cut as well, and the one after that, or the confirmation.
        for d in cuts(d, |d| load(d).map(drop)) {
            for d in cuts(&d, |d| {
                load(d).and_then(|v| if v == 6 { confirm(d) } else { Ok(()) })
            }) {
                for works in [true, false] {
                    seen += 1;
                    let mut d = d.clone();
                    let confirmed = d.state().unwrap().0.floor() == 6;
                    let ran = settle(&mut d, works);
                    let last = *ran.last().unwrap();
                    assert!(ran.iter().all(|v| [5, 6].contains(v)), "{ran:?}");
                    // It ends with one version, and does not change its mind.
                    let turned = ran.windows(2).filter(|w| w[0] != w[1]).count();
                    assert!(turned <= 1, "{ran:?}");
                    let (s, _) = d.state().unwrap();
                    assert_eq!(s.on_trial(), None);
                    if !works && !confirmed {
                        // One that does not work is left after its attempts.
                        assert_eq!(last, 5, "{ran:?}");
                        assert!(ran.iter().filter(|&&v| v == 6).count() <= ATTEMPTS.into());
                        assert_eq!(s.floor(), 1);
                    }
                    if ran[0] == 6 && works {
                        assert_eq!((last, s.floor()), (6, 6));
                        let downgrade = update(&mut d, image(5, 1)).unwrap();
                        assert_eq!(downgrade, Err(Refused::Downgrade));
                    }
                    // Whatever happened, the update can be done again.
                    update(&mut d, image(7, 6)).unwrap().unwrap();
                    assert_eq!(load(&mut d).unwrap(), 7);
                }
            }
        }
    }
    assert!(seen > 200, "{seen}");
    // Without a cut, the new image is what boots.
    let mut last = after_update.last().unwrap().clone();
    assert_eq!(load(&mut last).unwrap(), 6);
}

#[test]
fn a_damaged_image_is_not_started() {
    let s = BootState::installed(image(5, 1));
    let (s, slot) = s.begin(&image(6, 1)).unwrap();
    let trial = s.staged(image(6, 1)).unwrap();
    assert_eq!(trial.on_trial(), Some(slot));
    // The new one is broken: given up at once, and it is no way back later.
    let Boot::Start { slot, store, .. } = trial.boot(|s, _| s == Slot::A) else {
        panic!();
    };
    assert_eq!(slot, Slot::A);
    let store = store.unwrap();
    assert_eq!((store.on_trial(), store.image(Slot::B)), (None, None));
    // The old one is broken once the new one is confirmed, or the other way round.
    let confirmed = trial.confirm().unwrap();
    for good in [Slot::A, Slot::B] {
        let Boot::Start { slot, store, .. } = confirmed.boot(|s, _| s == good) else {
            panic!();
        };
        assert_eq!((slot, store.is_some()), (good, good == Slot::A));
    }
    assert_eq!(confirmed.boot(|_, _| false), Boot::Recover);
    // The old one is no way back if it is below the floor.
    let s = BootState::installed(image(5, 1))
        .begin(&image(6, 6))
        .unwrap()
        .0;
    let s = s.staged(image(6, 6)).unwrap().confirm().unwrap();
    assert_eq!(s.boot(|slot, _| slot == Slot::A), Boot::Recover);
}

#[test]
fn a_loader_that_cannot_store_starts_what_works() {
    let s = BootState::installed(image(5, 1))
        .begin(&image(6, 1))
        .unwrap()
        .0;
    let s = s.staged(image(6, 1)).unwrap();
    let Boot::Start { slot, fallback, .. } = s.boot(|_, _| true) else {
        panic!();
    };
    assert_eq!((slot, fallback), (Slot::B, Some(Slot::A)));
    let Boot::Start { fallback, .. } = s.boot(|slot, _| slot == Slot::B) else {
        panic!();
    };
    assert_eq!(fallback, None);
}

#[test]
fn steps_out_of_turn_are_refused() {
    let s = BootState::installed(image(5, 3));
    assert_eq!(s.confirm(), Err(Refused::OutOfTurn));
    assert_eq!(s.begin(&image(2, 1)), Err(Refused::Downgrade));
    assert_eq!(s.begin(&image(6, 7)), Err(Refused::Floor));
    // Older than what runs, but not than the floor: a way back an operator can take.
    let (begun, slot) = s.begin(&image(4, 3)).unwrap();
    assert_eq!((slot, begun.image(slot)), (Slot::B, None));
    let trial = begun.staged(image(4, 3)).unwrap();
    assert_eq!(trial.begin(&image(7, 3)), Err(Refused::OnTrial));
    assert_eq!(trial.staged(image(7, 3)), Err(Refused::OnTrial));
    // A slot that still names an image was never emptied.
    let confirmed = trial.confirm().unwrap();
    assert_eq!(confirmed.staged(image(7, 3)), Err(Refused::OutOfTurn));
}

#[test]
fn only_a_whole_state_is_one() {
    let s = BootState::installed(image(5, 3));
    let t = s
        .begin(&image(6, 4))
        .unwrap()
        .0
        .staged(image(6, 4))
        .unwrap();
    let (a, b) = (s.encode(), t.encode());
    assert_eq!(BootState::decode(&b), Some(t));
    // The later one counts wherever it is, and the next goes over the other.
    assert_eq!(newest(&a, &b), Some((t, Copy::First)));
    assert_eq!(newest(&b, &a), Some((t, Copy::Second)));
    let none = [0; SECTOR];
    assert_eq!(newest(&none, &b), Some((t, Copy::First)));
    assert_eq!(newest(&a, &none), Some((s, Copy::Second)));
    assert_eq!(newest(&none, &[0xFF; SECTOR]), None);
    for bit in 0..SECTOR * 8 {
        let mut c = b;
        c[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(BootState::decode(&c), None, "{bit}");
    }
}
