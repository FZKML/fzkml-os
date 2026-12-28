//! Drive QEMU's device models from a host test, without a guest (KOS-403).
//!
//! QEMU's qtest socket reads and writes the machine's ports and physical
//! memory as a CPU would. The machine's own CPU only halts: its firmware is
//! three instructions, and there is no kernel. So driver libraries meet
//! QEMU's real devices long before there is a kernel that can run them.
//!
//! **What a result means:** the library and QEMU's device agree. It says
//! nothing about the FZKML kernel, process isolation, interrupts or hardware.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use fzkml_pci::{Address, Bar, ConfigSpace, Function, Msix, Ports, Space, Window, bars, enumerate};
use fzkml_virtio::{Platform, transport::Layout};
use serde_json::{Value, json};

/// Where [`Machine::start`] puts the configuration-space window.
const ECAM: u64 = 0xB000_0000;
/// Memory BARs are placed from here up; QEMU's Q35 forwards this to PCI.
const BAR_MEMORY: u64 = 0xC000_0000;
const BAR_PORTS: u64 = 0xC000;
/// Guest memory in bytes. Tests may use all of it: nothing else runs.
pub const MEMORY: u64 = 64 << 20;

type Io<T> = std::io::Result<T>;

/// One connection to QEMU, for a line-based protocol.
#[derive(Debug)]
struct Lines {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Lines {
    fn accept(listener: &UnixListener, qemu: &mut Child) -> Io<Self> {
        listener.set_nonblocking(true)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if let Some(status) = qemu.try_wait()? {
                return Err(std::io::Error::other(format!("QEMU ended: {status}")));
            }
            if Instant::now() > deadline {
                return Err(std::io::Error::other("QEMU did not connect"));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })
    }

    fn read(&mut self) -> String {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("QEMU answers");
        assert_ne!(n, 0, "QEMU closed the connection");
        line
    }

    fn write(&mut self, line: &str) {
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .expect("QEMU listens");
    }
}

/// A Q35 machine whose CPU only halts. QEMU ends when this is dropped.
///
/// Every method panics if QEMU stops answering: this is for tests.
#[derive(Debug)]
pub struct Machine {
    qtest: Lines,
    qmp: Lines,
    qemu: Child,
    dir: PathBuf,
}

impl Machine {
    /// Start QEMU with `args` added, and switch on the configuration-space
    /// window. No bus numbers or BARs are assigned yet: see
    /// [`Machine::assign`].
    pub fn start(args: &[&str]) -> Io<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("fzkml-qtest-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let socket = |name: &str| {
            let path = dir.join(name);
            let listener = UnixListener::bind(&path)?;
            Io::Ok((listener, format!("unix:{}", path.display())))
        };
        let (qtest, qtest_path) = socket("qtest")?;
        let (qmp, qmp_path) = socket("qmp")?;
        let firmware = dir.join("halt.bin");
        std::fs::write(&firmware, halting_firmware())?;
        let mut qemu = Command::new("qemu-system-x86_64")
            .args(["-machine", "q35", "-accel", "tcg", "-m"])
            .arg(format!("{}M", MEMORY >> 20))
            .args(["-display", "none", "-nodefaults", "-no-user-config"])
            .args(["-qtest", &qtest_path, "-qtest-log", "/dev/null"])
            .args(["-qmp", &qmp_path])
            .arg("-bios")
            .arg(&firmware)
            .args(args)
            .stdin(Stdio::null())
            .spawn()?;
        let connect = |qemu: &mut Child| {
            let mut qmp = Lines::accept(&qmp, qemu)?;
            qmp.read();
            Io::Ok((Lines::accept(&qtest, qemu)?, qmp))
        };
        let (qtest, qmp) = match connect(&mut qemu) {
            Ok(both) => both,
            Err(e) => {
                let _ = qemu.kill();
                let _ = qemu.wait();
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let mut machine = Self {
            qtest,
            qmp,
            qemu,
            dir,
        };
        machine.monitor("qmp_capabilities", json!({}));
        // PCIEXBAR, register 0x60 of the host bridge: 256 buses, enabled.
        machine.command("outl 0xcf8 0x80000060");
        machine.command(&format!("outl 0xcfc {:#x}", ECAM | 1));
        Ok(machine)
    }

    /// One qtest command; the words after `OK`.
    fn command(&mut self, line: &str) -> String {
        self.qtest.write(line);
        let reply = self.qtest.read();
        let rest = reply.strip_prefix("OK").unwrap_or_else(|| {
            panic!("qtest: {line}: {reply}");
        });
        rest.trim().to_owned()
    }

    /// One QMP command.
    pub fn monitor(&mut self, command: &str, arguments: Value) -> Value {
        self.qmp
            .write(&json!({"execute": command, "arguments": arguments}).to_string());
        loop {
            let mut reply: Value = serde_json::from_str(&self.qmp.read()).expect("QMP is JSON");
            assert!(reply.get("error").is_none(), "{command}: {reply}");
            if let Some(value) = reply.get_mut("return") {
                return value.take();
            }
        }
    }

    /// Read a device register of `bytes` 1, 2, 4 or 8.
    pub fn load(&mut self, address: u64, bytes: u32) -> u64 {
        let reply = self.command(&format!("read{} {address:#x}", suffix(bytes)));
        u64::from_str_radix(reply.trim_start_matches("0x"), 16).expect("qtest answers in hex")
    }

    /// Write a device register of `bytes` 1, 2, 4 or 8.
    pub fn store(&mut self, address: u64, bytes: u32, value: u64) {
        self.command(&format!("write{} {address:#x} {value:#x}", suffix(bytes)));
    }

    /// Copy out of the machine's memory.
    pub fn read_memory(&mut self, address: u64, out: &mut [u8]) {
        if out.is_empty() {
            return;
        }
        let reply = self.command(&format!("read {address:#x} {:#x}", out.len()));
        let hex = reply.trim_start_matches("0x");
        assert_eq!(hex.len(), out.len() * 2);
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("qtest answers in hex");
        }
    }

    /// Copy into the machine's memory.
    pub fn write_memory(&mut self, address: u64, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.command(&format!("write {address:#x} {:#x} 0x{hex}", bytes.len()));
    }

    /// The part of firmware's work a test needs: number the buses behind
    /// every bridge, give every BAR an address, open the bridges, and switch
    /// decoding on. Bus mastering stays off, except in bridges.
    pub fn assign(&mut self) {
        let (mut next_bus, mut memory, mut ports) = (1u8, BAR_MEMORY, BAR_PORTS);
        self.assign_bus(0, &mut next_bus, &mut memory, &mut ports);
    }

    fn assign_bus(&mut self, bus: u8, next_bus: &mut u8, memory: &mut u64, ports: &mut u64) {
        const BRIDGE_WINDOW: u64 = 1 << 20;
        for f in self.functions(bus, bus) {
            for bar in bars(self, &f)
                .expect("QEMU's BARs are valid")
                .iter()
                .flatten()
            {
                let next = if bar.space == Space::Io {
                    &mut *ports
                } else {
                    &mut *memory
                };
                let address = next.next_multiple_of(bar.size);
                *next = address + bar.size;
                let register = 0x10 + u16::from(bar.index) * 4;
                self.write32(f.at, register, address as u32);
                if matches!(bar.space, Space::Memory { wide: true, .. }) {
                    self.write32(f.at, register + 4, (address >> 32) as u32);
                }
            }
            if f.bridge.is_some() {
                let secondary = *next_bus;
                *next_bus += 1;
                *memory = memory.next_multiple_of(BRIDGE_WINDOW);
                let first = *memory;
                let buses =
                    |last: u8| u32::from(bus) | u32::from(secondary) << 8 | u32::from(last) << 16;
                self.write32(f.at, 0x18, buses(0xFF));
                self.assign_bus(secondary, next_bus, memory, ports);
                self.write32(f.at, 0x18, buses(*next_bus - 1));
                *memory = (*memory).max(first + 1).next_multiple_of(BRIDGE_WINDOW);
                // Memory base and limit; the prefetchable window stays shut.
                let window = (first >> 16) as u32 | ((*memory - 1) as u32 & 0xFFF0_0000);
                self.write32(f.at, 0x20, window);
                self.write32(f.at, 0x24, 0x0000_FFF0);
                self.write32(f.at, 0x04, 0x6);
            } else {
                self.write32(f.at, 0x04, 0x3);
            }
        }
    }

    /// Every function on the buses from `first` to `last`.
    pub fn functions(&mut self, first: u8, last: u8) -> Vec<Function> {
        let mut all = Vec::new();
        let window = Window {
            first_bus: first,
            last_bus: last,
        };
        enumerate(self, window, &mut |f| all.push(f));
        all
    }

    /// QEMU's own device list (`query-pci`), in address order.
    pub fn listed(&mut self) -> Vec<Listed> {
        fn walk(devices: &Value, out: &mut Vec<Listed>) {
            for d in devices.as_array().into_iter().flatten() {
                let n = |v: &Value| v.as_u64().expect("a number") as u32;
                out.push(Listed {
                    at: Address {
                        bus: n(&d["bus"]) as u8,
                        device: n(&d["slot"]) as u8,
                        function: n(&d["function"]) as u8,
                    },
                    vendor: n(&d["id"]["vendor"]) as u16,
                    device: n(&d["id"]["device"]) as u16,
                    class: n(&d["class_info"]["class"]),
                    bars: d["regions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|r| Bar {
                            index: n(&r["bar"]) as u8,
                            space: if r["type"] == "io" {
                                Space::Io
                            } else {
                                Space::Memory {
                                    wide: r["mem_type_64"] == true,
                                    prefetchable: r["prefetch"] == true,
                                }
                            },
                            address: r["address"].as_u64().unwrap_or(u64::MAX),
                            size: r["size"].as_u64().expect("a size"),
                        })
                        .collect(),
                });
                walk(&d["pci_bridge"]["devices"], out);
            }
        }
        let mut out = Vec::new();
        for bus in self
            .monitor("query-pci", json!({}))
            .as_array()
            .expect("a list")
        {
            walk(&bus["devices"], &mut out);
        }
        out.sort_by_key(|d| d.at);
        out
    }
}

/// One device as QEMU reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub at: Address,
    pub vendor: u16,
    pub device: u16,
    /// Base class and subclass.
    pub class: u32,
    pub bars: Vec<Bar>,
}

/// Firmware whose reset vector is `cli; hlt; jmp` back to the `hlt`. The
/// machine has to run, not be paused, or QEMU's network card does nothing.
fn halting_firmware() -> Vec<u8> {
    let mut image = vec![0xF4; 64 << 10];
    let reset = image.len() - 16;
    image[reset..reset + 4].copy_from_slice(&[0xFA, 0xF4, 0xEB, 0xFD]);
    image
}

fn suffix(bytes: u32) -> char {
    match bytes {
        1 => 'b',
        2 => 'w',
        4 => 'l',
        8 => 'q',
        _ => panic!("no register access of {bytes} bytes"),
    }
}

impl ConfigSpace for Machine {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        let register = WHOLE.offset(at, offset).expect("a register in the window");
        self.load(ECAM + register, 4) as u32
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        let register = WHOLE.offset(at, offset).expect("a register in the window");
        self.store(ECAM + register, 4, value.into());
    }
}

/// The same, through the two older ports.
impl Ports for &mut Machine {
    fn select(&mut self, value: u32) {
        self.command(&format!("outl 0xcf8 {value:#x}"));
    }

    fn read(&mut self) -> u32 {
        let reply = self.command("inl 0xcfc");
        u32::from_str_radix(reply.trim_start_matches("0x"), 16).expect("qtest answers in hex")
    }

    fn write(&mut self, value: u32) {
        self.command(&format!("outl 0xcfc {value:#x}"));
    }
}

const WHOLE: Window = Window {
    first_bus: 0,
    last_bus: 255,
};

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = self.qemu.kill();
        let _ = self.qemu.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Where vector `v`'s message lands: the last page of memory.
fn mailbox(v: u16) -> u64 {
    MEMORY - 4096 + 4 * u64::from(v)
}

/// The data of vector 0's message.
const MESSAGE: u32 = 0x4B4F_5300;

/// One device of a [`Machine`] with a DMA buffer, as a driver process will
/// have it.
#[derive(Debug)]
pub struct Driver {
    pub machine: Machine,
    /// The device.
    pub function: Function,
    bars: [Option<Bar>; fzkml_pci::MAX_BARS],
    dma: (u64, usize),
    /// How often [`Platform::wait`] says yes. Each is a millisecond.
    pub patience: u32,
    /// Remove this device at this attempt of a wait.
    pub unplug_during_wait: Option<(u32, &'static str)>,
    /// The last attempt that [`Platform::wait`] was called with.
    pub last_wait: u32,
    /// Interrupts that ended a wait.
    pub woken: u32,
    /// How many vectors have a mailbox; see [`Driver::interrupts`].
    vectors: u16,
}

impl Driver {
    /// Take the only device with this vendor and one of these device IDs,
    /// turn its bus mastering on, and give it `bytes` of DMA memory.
    pub fn new(mut machine: Machine, vendor: u16, devices: &[u16], bytes: usize) -> Self {
        machine.assign();
        let mut found = machine.functions(0, 255);
        found.retain(|f| f.vendor == vendor && devices.contains(&f.device));
        assert_eq!(found.len(), 1, "one such device");
        let function = found[0];
        let bars = bars(&mut machine, &function).expect("QEMU's BARs are valid");
        fzkml_pci::allow_bus_master(&mut machine, function.at).expect("it can master the bus");
        let dma = (0x10_0000, bytes);
        assert!(dma.0 + bytes as u64 <= MEMORY);
        // What was in the memory before must not matter.
        machine.command(&format!("memset {:#x} {bytes:#x} 0xa5", dma.0));
        Self {
            machine,
            function,
            bars,
            dma,
            patience: 5000,
            unplug_during_wait: None,
            last_wait: 0,
            woken: 0,
            vectors: 0,
        }
    }

    /// Switch the device to MSI-X with `vectors` vectors. A message is a
    /// write to memory, so each vector here gets a word of ordinary memory
    /// in place of an interrupt controller: QEMU's device writes there what
    /// it would send. [`Platform::wait`] then ends when one arrives.
    pub fn interrupts(&mut self, vectors: u16) {
        let at = self.function.at;
        let msix = fzkml_pci::interrupts(&mut self.machine, &self.function)
            .expect("QEMU's capabilities are valid")
            .msix
            .expect("the device has MSI-X");
        assert!(vectors <= msix.vectors);
        let (table, _) = msix.table(&self.bars).expect("the table is in a BAR");
        for v in 0..vectors {
            let message = mailbox(v) | u64::from(MESSAGE + u32::from(v)) << 32;
            for (i, word) in Msix::entry(message).into_iter().enumerate() {
                self.machine
                    .store(table + 16 * u64::from(v) + 4 * i as u64, 4, word.into());
            }
            self.machine.store(mailbox(v), 4, 0);
        }
        msix.enable(&mut self.machine, at, true)
            .expect("MSI-X switches on");
        self.vectors = vectors;
    }

    /// Whether vector `v` has fired since this was last asked.
    pub fn fired(&mut self, v: u16) -> bool {
        assert!(v < self.vectors);
        match self.machine.load(mailbox(v), 4) as u32 {
            0 => false,
            data => {
                assert_eq!(data, MESSAGE + u32::from(v), "its own message");
                self.machine.store(mailbox(v), 4, 0);
                true
            }
        }
    }

    /// Where the device keeps its VirtIO structures.
    pub fn virtio(&mut self) -> Result<Layout, fzkml_virtio::Error> {
        Layout::find(&mut self.machine, &self.function, &self.bars)
    }

    /// Remove device `id` from its root port's slot, as a person
    /// pulling a card would after the operating system powered it off.
    pub fn unplug(&mut self, id: &str) {
        self.machine.monitor("device_del", json!({"id": id}));
        // Switch the slot's power off; then QEMU lets the device go.
        let (bus, all) = (self.function.at.bus, self.machine.functions(0, 0));
        let port = all
            .into_iter()
            .find(|f| f.bridge.is_some_and(|b| b.secondary == bus))
            .expect("the device is behind a port");
        let mut slot = None;
        fzkml_pci::capabilities(&mut self.machine, &port, &mut |_, id, o| {
            if id == 0x10 {
                slot = Some(u16::from(o) + 0x18);
            }
            Ok(())
        })
        .expect("the port's capabilities are valid");
        // Power controller off, power indicator off.
        let slot = slot.expect("a PCI Express port");
        self.machine.write32(port.at, slot, 1 << 10 | 3 << 8);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.machine.read32(self.function.at, 0) != u32::MAX {
            assert!(Instant::now() < deadline, "the device is still there");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn register(&self, bar: u8, offset: u64, bytes: u8) -> u64 {
        let bar = self.bars[usize::from(bar)].expect("a BAR the device has");
        assert!(offset + u64::from(bytes) <= bar.size && offset.is_multiple_of(bytes.into()));
        bar.address + offset
    }

    fn place(&self, offset: usize, bytes: usize) -> u64 {
        assert!(offset + bytes <= self.dma.1, "outside the DMA buffer");
        self.dma.0 + offset as u64
    }
}

impl Platform for Driver {
    fn read(&mut self, bar: u8, offset: u64, bytes: u8) -> u32 {
        let address = self.register(bar, offset, bytes);
        self.machine.load(address, bytes.into()) as u32
    }

    fn write(&mut self, bar: u8, offset: u64, bytes: u8, value: u32) {
        let address = self.register(bar, offset, bytes);
        self.machine.store(address, bytes.into(), value.into());
    }

    fn dma_address(&self) -> u64 {
        self.dma.0
    }

    fn dma_len(&self) -> usize {
        self.dma.1
    }

    fn dma_read(&mut self, offset: usize, out: &mut [u8]) {
        let address = self.place(offset, out.len());
        self.machine.read_memory(address, out);
    }

    fn dma_write(&mut self, offset: usize, bytes: &[u8]) {
        let address = self.place(offset, bytes.len());
        self.machine.write_memory(address, bytes);
    }

    // One socket command at a time: QEMU sees them in order.
    fn dma_load(&mut self, offset: usize) -> u16 {
        let address = self.place(offset, 2);
        self.machine.load(address, 2) as u16
    }

    fn dma_store(&mut self, offset: usize, value: u16) {
        let address = self.place(offset, 2);
        self.machine.store(address, 2, value.into());
    }

    fn wait(&mut self, attempt: u32) -> bool {
        std::thread::sleep(Duration::from_millis(1));
        self.last_wait = attempt;
        for v in 0..self.vectors {
            self.woken += u32::from(self.fired(v));
        }
        if let Some((at, id)) = self.unplug_during_wait
            && at == attempt
        {
            self.unplug_during_wait = None;
            self.unplug(id);
        }
        attempt < self.patience
    }
}
