//! Drive QEMU's device models from a host test, without a guest (KOS-403).
//!
//! QEMU's qtest socket reads and writes the machine's ports and physical
//! memory as a CPU would. The CPU itself stays stopped and no firmware or
//! kernel runs, so driver libraries meet QEMU's real devices long before
//! there is a kernel that can run them.
//!
//! **What a result means:** the library and QEMU's device agree. It says
//! nothing about the FZKML kernel, process isolation, interrupts or hardware.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use fzkml_pci::{Address, Bar, ConfigSpace, Function, Ports, Space, Window, bars, enumerate};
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

/// A Q35 machine whose CPU never runs. QEMU ends when this is dropped.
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
        let mut qemu = Command::new("qemu-system-x86_64")
            .args(["-machine", "q35", "-accel", "tcg", "-S", "-m"])
            .arg(format!("{}M", MEMORY >> 20))
            .args(["-display", "none", "-nodefaults", "-no-user-config"])
            .args(["-qtest", &qtest_path, "-qtest-log", "/dev/null"])
            .args(["-qmp", &qmp_path])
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
