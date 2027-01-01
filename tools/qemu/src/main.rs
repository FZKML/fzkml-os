//! `fzkml-qemu`: boots an image under QEMU, captures serial output and writes
//! an evidence record (KOS-011, docs/adr/0005-testing-and-evidence.md).
//!
//! ```text
//! fzkml-qemu run --name NAME --firmware ovmf|seabios (--efi-app FILE | --disk FILE)
//!                --out DIR [--payload test-stub|kernel] [--expect OUTCOME]
//!                [--artifact ROLE=PATH]... [--artifact-version ROLE=VERSION]...
//!                [--timeout-secs N] [--memory-mib N] [--cpus N] [--accel tcg|kvm]
//!                [--cpu MODEL] [--rng none|virtio]
//!                [--pins FILE] [--allow-unpinned] [--qemu PROGRAM]
//!                [--display none|std-vga] [--screenshot-on SERIAL-LINE]
//!                [--no-acpi]
//! fzkml-qemu validate RECORD...
//! fzkml-qemu stub-bios --out FILE [--exit-value N] [--hang]
//! fzkml-qemu apt-packages [--pins FILE]
//! fzkml-qemu print-pins
//! ```
//!
//! `run` exits 0 when the observed outcome equals `--expect` (default
//! `pass`), 1 when it does not, and 2 on usage or I/O errors.
//!
//! `--cpu MODEL` is passed to QEMU's `-cpu` (default: the machine's default
//! model). The record shows it in `command`.
//!
//! `--display std-vga` adds a standard VGA device (default: no display
//! device). `--screenshot-on LINE` takes one screenshot through QMP as soon
//! as the serial log contains LINE, saves it as `screenshot.ppm` and lists
//! it in the record (schema 1.1.0). A run that ends before the screenshot
//! was taken is recorded as `error`.
//!
//! `--cpu` is QEMU's `-cpu`, for example `qemu64,+rdrand`; the record has it in
//! its command line. `--rng virtio` adds a device from which OVMF gets
//! `EFI_RNG_PROTOCOL`, and the loader a seed. The state of the kernel's entropy, from its last
//! `fzkml-entropy: STATE SOURCES` line, is in the record too (schema 1.2.0).
//!
//! `--no-acpi` starts a machine without ACPI tables, for the loaders' error
//! path. The record shows it in `command`.

mod bootsector;
mod record;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use record::{
    Artifact, Entropy, Environment, Exit, Firmware, FirmwareFile, Machine, Outcome, Panic, Record,
    Screenshot, Serial, TestResult,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const HARNESS: &str = "fzkml-qemu";
const DEFAULT_PINS: &str = "tools/qemu/pins.json";
/// `isa-debug-exit` port and the values written to it (docs/adr/0005).
const DEBUG_EXIT_DEVICE: &str = "isa-debug-exit,iobase=0xf4,iosize=0x04";
const EXIT_PASS: u8 = 0x10;
const EXIT_FAIL: u8 = 0x11;
/// Serial markers (docs/adr/0005).
const TEST_MARKER: &str = "fzkml-test: ";
const PANIC_MARKER: &str = "fzkml-panic: ";
const ENTROPY_MARKER: &str = "fzkml-entropy: ";
/// Default firmware file locations on Ubuntu 24.04, used by `print-pins`.
const DEFAULT_FIRMWARE: &[(&str, &str, &str, &str)] = &[
    ("ovmf", "ovmf", "code", "/usr/share/OVMF/OVMF_CODE_4M.fd"),
    ("ovmf", "ovmf", "vars", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    (
        "seabios",
        "seabios",
        "bios",
        "/usr/share/seabios/bios-256k.bin",
    ),
];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => cmd_run(&args[1..]),
        Some("validate") => cmd_validate(&args[1..]),
        Some("stub-bios") => cmd_stub_bios(&args[1..]).map(|()| 0),
        Some("apt-packages") => cmd_apt_packages(&args[1..]).map(|()| 0),
        Some("print-pins") => cmd_print_pins().map(|()| 0),
        _ => Err("usage: fzkml-qemu run|validate|stub-bios|apt-packages|print-pins ...".into()),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{HARNESS}: {e}");
            ExitCode::from(2)
        }
    }
}

/// Ask QEMU, over its QMP socket, for a screendump to `file` (PPM) and wait
/// until QEMU confirms it.
fn qmp_screendump(socket: &Path, file: &Path) -> Result<()> {
    let stream = UnixStream::connect(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    // Read lines until a command's reply; skip the greeting and events.
    let mut reply = |what: &str| -> Result<()> {
        loop {
            let mut line = String::new();
            if reader
                .read_line(&mut line)
                .map_err(|e| format!("QMP {what}: {e}"))?
                == 0
            {
                return Err(format!("QMP {what}: connection closed"));
            }
            let v: Value = serde_json::from_str(&line).map_err(|e| format!("QMP {what}: {e}"))?;
            if v.get("return").is_some() {
                return Ok(());
            }
            if let Some(err) = v.get("error") {
                return Err(format!("QMP {what}: {err}"));
            }
        }
    };
    let mut send =
        |cmd: &Value| -> Result<()> { writeln!(writer, "{cmd}").map_err(|e| format!("QMP: {e}")) };
    send(&serde_json::json!({ "execute": "qmp_capabilities" }))?;
    reply("qmp_capabilities")?;
    send(&serde_json::json!({
        "execute": "screendump",
        "arguments": { "filename": file.display().to_string() }
    }))?;
    reply("screendump")
}

// --- Argument parsing --------------------------------------------------------

/// Flags given as `--name value` (repeatable) or bare `--name` switches.
#[derive(Debug, Default)]
struct Flags {
    values: BTreeMap<String, Vec<String>>,
    switches: Vec<String>,
    positional: Vec<String>,
}

impl Flags {
    fn parse(args: &[String], switches: &[&str]) -> Result<Self> {
        let mut f = Self::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                if switches.contains(&name) {
                    f.switches.push(name.to_string());
                } else {
                    let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
                    f.values
                        .entry(name.to_string())
                        .or_default()
                        .push(v.clone());
                }
            } else {
                f.positional.push(a.clone());
            }
        }
        Ok(f)
    }

    fn one(&self, name: &str) -> Result<Option<&str>> {
        match self.values.get(name).map(Vec::as_slice) {
            None => Ok(None),
            Some([v]) => Ok(Some(v)),
            Some(_) => Err(format!("--{name} given more than once")),
        }
    }

    fn required(&self, name: &str) -> Result<&str> {
        self.one(name)?
            .ok_or_else(|| format!("--{name} is required"))
    }

    fn many(&self, name: &str) -> &[String] {
        self.values.get(name).map_or(&[], Vec::as_slice)
    }

    fn number<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T> {
        match self.one(name)? {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("--{name}: not a number: {v}")),
        }
    }

    fn switch(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    fn reject_unknown(&self, known: &[&str]) -> Result<()> {
        for k in self.values.keys().chain(self.switches.iter()) {
            if !known.contains(&k.as_str()) {
                return Err(format!("unknown flag --{k}"));
            }
        }
        Ok(())
    }
}

fn parse_u8(s: &str) -> Result<u8> {
    let r = match s.strip_prefix("0x") {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("not a byte value: {s}"))
}

// --- Commands ----------------------------------------------------------------

fn cmd_stub_bios(args: &[String]) -> Result<()> {
    let f = Flags::parse(args, &["hang"])?;
    f.reject_unknown(&["out", "exit-value", "hang"])?;
    let out = f.required("out")?;
    let exit_value = parse_u8(f.one("exit-value")?.unwrap_or("0x10"))?;
    let message = "\r\nfzkml-stub: bios\r\nfzkml-test: boot-sector-serial pass\r\n";
    let image = bootsector::image(message, exit_value, f.switch("hang"))?;
    fs::write(out, image).map_err(|e| format!("{out}: {e}"))
}

fn cmd_validate(args: &[String]) -> Result<u8> {
    if args.is_empty() {
        return Err("validate needs at least one record".into());
    }
    let mut bad = 0;
    for path in args {
        let text = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let value: Value = serde_json::from_slice(&text).map_err(|e| format!("{path}: {e}"))?;
        match record::validate(&value) {
            Ok(()) => println!("{path}: valid evidence-v1 record"),
            Err(errors) => {
                bad += 1;
                for e in errors {
                    println!("{path}: {e}");
                }
            }
        }
    }
    Ok(u8::from(bad > 0))
}

fn cmd_apt_packages(args: &[String]) -> Result<()> {
    let f = Flags::parse(args, &[])?;
    f.reject_unknown(&["pins"])?;
    let pins = load_pins(f.one("pins")?.unwrap_or(DEFAULT_PINS))?;
    let mut packages = vec![str_at(&pins, &["qemu", "package"])?];
    if let Some(fw) = pins["firmware"].as_object() {
        for entry in fw.values() {
            packages.push(str_at(entry, &["package"])?);
        }
    }
    println!("{}", packages.join(" "));
    Ok(())
}

fn cmd_print_pins() -> Result<()> {
    let version_line = qemu_version_line("qemu-system-x86_64")?;
    let qemu_pkg = dpkg_version("qemu-system-x86").unwrap_or_else(|| "unknown".into());
    let mut firmware = serde_json::Map::new();
    for &(name, package, role, path) in DEFAULT_FIRMWARE {
        let version = dpkg_version(package).unwrap_or_else(|| "unknown".into());
        let entry = firmware.entry(name).or_insert_with(|| {
            serde_json::json!({
                "version": version,
                "package": format!("{package}={version}"),
                "files": {}
            })
        });
        entry["files"][role] =
            serde_json::json!({ "path": path, "sha256": sha256_file(Path::new(path))? });
    }
    let pins = serde_json::json!({
        "comment": "Generated by `fzkml-qemu print-pins` on the CI image (Ubuntu 24.04). Update with a PR; see docs/adr/0005-testing-and-evidence.md.",
        "qemu": {
            "version_line": version_line,
            "package": format!("qemu-system-x86={qemu_pkg}")
        },
        "firmware": firmware
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&pins).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_run(args: &[String]) -> Result<u8> {
    let f = Flags::parse(args, &["allow-unpinned", "no-acpi"])?;
    f.reject_unknown(&[
        "name",
        "no-acpi",
        "firmware",
        "efi-app",
        "disk",
        "out",
        "payload",
        "expect",
        "artifact",
        "artifact-version",
        "timeout-secs",
        "memory-mib",
        "cpus",
        "cpu",
        "accel",
        "rng",
        "pins",
        "allow-unpinned",
        "qemu",
        "display",
        "screenshot-on",
    ])?;

    let name = f.required("name")?.to_string();
    let firmware_name = f.required("firmware")?;
    let out = PathBuf::from(f.required("out")?);
    let payload = f.one("payload")?.unwrap_or("test-stub").to_string();
    if !matches!(payload.as_str(), "test-stub" | "kernel") {
        return Err(format!(
            "--payload must be test-stub or kernel, not {payload}"
        ));
    }
    let expected = Outcome::parse(f.one("expect")?.unwrap_or("pass"))?;
    let timeout = Duration::from_secs(f.number("timeout-secs", 60)?);
    let memory_mib: u32 = f.number("memory-mib", 256)?;
    let cpus: u32 = f.number("cpus", 1)?;
    let accel = f.one("accel")?.unwrap_or("tcg").to_string();
    if !matches!(accel.as_str(), "tcg" | "kvm") {
        return Err(format!("--accel must be tcg or kvm, not {accel}"));
    }
    let qemu = f.one("qemu")?.unwrap_or("qemu-system-x86_64");
    let display = f.one("display")?.unwrap_or("none");
    if !matches!(display, "none" | "std-vga") {
        return Err(format!("--display must be none or std-vga, not {display}"));
    }
    let screenshot_on = f.one("screenshot-on")?.map(str::to_string);
    if screenshot_on.is_some() && display == "none" {
        return Err("--screenshot-on needs a display device (--display std-vga)".into());
    }
    let pins = load_pins(f.one("pins")?.unwrap_or(DEFAULT_PINS))?;

    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let out = out.canonicalize().map_err(|e| e.to_string())?;

    // Artifacts: the boot medium first, then any extra inputs.
    let versions: BTreeMap<&str, &str> = f
        .many("artifact-version")
        .iter()
        .map(|s| {
            s.split_once('=')
                .ok_or_else(|| format!("--artifact-version {s}: want ROLE=VERSION"))
        })
        .collect::<Result<_>>()?;
    let mut artifacts = Vec::new();
    let mut add_artifact = |role: &str, path: &str| -> Result<()> {
        let p = Path::new(path);
        artifacts.push(Artifact {
            role: role.to_string(),
            path: path.to_string(),
            sha256: sha256_file(p)?,
            bytes: fs::metadata(p).map_err(|e| format!("{path}: {e}"))?.len(),
            version: versions.get(role).map(|v| (*v).to_string()),
        });
        Ok(())
    };

    let mut qemu_args: Vec<String> = vec![
        "-nodefaults".into(),
        "-machine".into(),
        if f.switch("no-acpi") {
            "q35,acpi=off".into()
        } else {
            "q35".into()
        },
        "-accel".into(),
        accel.clone(),
        "-m".into(),
        format!("{memory_mib}M"),
        "-smp".into(),
        cpus.to_string(),
        "-display".into(),
        "none".into(),
        "-monitor".into(),
        "none".into(),
        "-no-reboot".into(),
        "-serial".into(),
        format!("file:{}", out.join("serial.log").display()),
        "-debugcon".into(),
        format!("file:{}", out.join("firmware.log").display()),
        "-global".into(),
        "isa-debugcon.iobase=0x402".into(),
        "-device".into(),
        DEBUG_EXIT_DEVICE.into(),
    ];
    if let Some(cpu) = f.one("cpu")? {
        qemu_args.extend(["-cpu".into(), cpu.into()]);
    }
    let mut devices = vec![
        DEBUG_EXIT_DEVICE.to_string(),
        "isa-debugcon,iobase=0x402".into(),
        "com1".into(),
    ];
    match f.one("rng")?.unwrap_or("none") {
        "none" => {}
        "virtio" => {
            qemu_args.extend(["-device".into(), "virtio-rng-pci".into()]);
            devices.push("virtio-rng-pci".into());
        }
        other => return Err(format!("--rng must be none or virtio, not {other}")),
    }
    if display == "std-vga" {
        qemu_args.extend(["-device".into(), "VGA".into()]);
        devices.push("VGA".into());
    }
    // QMP, for screenshots. The socket lives in a private temporary
    // directory: Unix socket paths are short, and OUT_DIR may be deep.
    let qmp_dir = match screenshot_on {
        Some(_) => {
            let dir = std::env::temp_dir().join(format!("fzkml-qemu-{}", std::process::id()));
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            qemu_args.extend([
                "-qmp".into(),
                format!("unix:{},server=on,wait=off", dir.join("qmp.sock").display()),
            ]);
            Some(dir)
        }
        None => None,
    };

    match (f.one("efi-app")?, f.one("disk")?) {
        (Some(app), None) => {
            add_artifact("efi-app", app)?;
            let esp = out.join("esp");
            let boot = esp.join("EFI/BOOT");
            fs::create_dir_all(&boot).map_err(|e| e.to_string())?;
            fs::copy(app, boot.join("BOOTX64.EFI")).map_err(|e| format!("{app}: {e}"))?;
            qemu_args.extend([
                "-drive".into(),
                drive_arg(&format!("fat:{}", esp.display()))?,
            ]);
            devices.push("ahci:vvfat-esp".into());
        }
        (None, Some(disk)) => {
            add_artifact("disk-image", disk)?;
            let abs = Path::new(disk)
                .canonicalize()
                .map_err(|e| format!("{disk}: {e}"))?;
            qemu_args.extend(["-drive".into(), drive_arg(&abs.display().to_string())?]);
            devices.push("ahci:raw-disk".into());
        }
        _ => return Err("give exactly one of --efi-app or --disk".into()),
    }
    for spec in f.many("artifact") {
        let (role, path) = spec
            .split_once('=')
            .ok_or_else(|| format!("--artifact {spec}: want ROLE=PATH"))?;
        add_artifact(role, path)?;
    }

    // Firmware and emulator identity, checked against the pin file.
    let version_line = qemu_version_line(qemu)?;
    let mut pinned = str_at(&pins, &["qemu", "version_line"])? == version_line;
    if !pinned {
        eprintln!("{HARNESS}: emulator is '{version_line}', pin file expects another version");
    }
    let fw_pins = pins["firmware"]
        .get(firmware_name)
        .ok_or_else(|| format!("no pins for firmware '{firmware_name}'"))?;
    let mut fw_files = Vec::new();
    let mut fw_path = BTreeMap::new();
    for (role, pin) in fw_pins["files"]
        .as_object()
        .ok_or("pins: firmware files missing")?
    {
        let path = str_at(pin, &["path"])?;
        let sha256 = sha256_file(Path::new(&path))?;
        if sha256 != str_at(pin, &["sha256"])? {
            eprintln!("{HARNESS}: {path} does not match its pinned SHA-256");
            pinned = false;
        }
        fw_path.insert(role.clone(), path.clone());
        fw_files.push(FirmwareFile {
            role: role.clone(),
            path,
            sha256,
        });
    }
    if !pinned && !f.switch("allow-unpinned") {
        return Err(
            "emulator or firmware differs from the pin file; pass --allow-unpinned to run anyway"
                .into(),
        );
    }
    let fw_version = if pinned {
        str_at(fw_pins, &["version"])?
    } else {
        "unpinned".into()
    };

    match firmware_name {
        "ovmf" => {
            let vars = out.join("ovmf-vars.fd");
            let pinned_vars = fw_path.get("vars").ok_or("pins: ovmf needs a vars file")?;
            fs::copy(pinned_vars, &vars).map_err(|e| format!("{pinned_vars}: {e}"))?;
            let code = fw_path.get("code").ok_or("pins: ovmf needs a code file")?;
            qemu_args.extend([
                "-drive".into(),
                format!("if=pflash,format=raw,unit=0,readonly=on,file={code}"),
                "-drive".into(),
                format!("if=pflash,format=raw,unit=1,file={}", vars.display()),
            ]);
        }
        "seabios" => {
            let bios = fw_path
                .get("bios")
                .ok_or("pins: seabios needs a bios file")?;
            qemu_args.extend(["-bios".into(), bios.clone()]);
        }
        other => return Err(format!("unsupported firmware '{other}'")),
    }

    // Run.
    let serial_path = out.join("serial.log");
    let _ = fs::remove_file(&serial_path);
    let log = File::create(out.join("qemu.log")).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let mut child = Command::new(qemu)
        .args(&qemu_args)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| format!("{qemu}: {e}"))?;
    let screenshot_path = out.join("screenshot.ppm");
    let _ = fs::remove_file(&screenshot_path);
    let mut screenshot_error = None;
    let mut screenshot_taken = false;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break (Some(status), false);
        }
        if let (Some(line), Some(dir), false) = (&screenshot_on, &qmp_dir, screenshot_taken) {
            let seen = fs::read(&serial_path).is_ok_and(|b| {
                without_user_lines(&String::from_utf8_lossy(&b)).contains(line.as_str())
            });
            if seen {
                screenshot_taken = true;
                if let Err(e) = qmp_screendump(&dir.join("qmp.sock"), &screenshot_path) {
                    eprintln!("{HARNESS}: screenshot failed: {e}");
                    screenshot_error = Some(e);
                }
            }
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let process_exit_code = status.and_then(|s| s.code());
    let debug_exit_value = process_exit_code.and_then(decode_debug_exit);

    let serial_bytes = fs::read(&serial_path).unwrap_or_default();
    let serial_text = without_user_lines(&String::from_utf8_lossy(&serial_bytes));
    let (tests, panic) = parse_serial(&serial_text);
    let mut outcome = decide(timed_out, debug_exit_value, &tests, &panic);
    // The payload kind is the caller's claim; the serial log must back it,
    // so a stub run cannot be recorded as a kernel result (ADR 0005).
    if let Some(why) = payload_mismatch(&payload, &serial_text, outcome) {
        eprintln!("{name}: {why}; recording outcome error");
        outcome = Outcome::Error;
    }
    if let Some(dir) = &qmp_dir {
        let _ = fs::remove_dir_all(dir);
    }
    let mut screenshots = Vec::new();
    if let Some(line) = &screenshot_on {
        match fs::read(&screenshot_path) {
            Ok(bytes) if screenshot_error.is_none() && !bytes.is_empty() => {
                screenshots.push(Screenshot {
                    path: "screenshot.ppm".into(),
                    sha256: sha256_bytes(&bytes),
                    bytes: bytes.len() as u64,
                    format: "ppm",
                    after_serial_line: line.clone(),
                });
            }
            _ => {
                eprintln!("{HARNESS}: no screenshot taken (serial line never seen, or QMP failed)");
                outcome = Outcome::Error;
            }
        }
    }

    let mut command = vec![qemu.to_string()];
    command.extend(qemu_args);
    let record = Record {
        schema_version: record::SCHEMA_VERSION,
        record_kind: "emulator",
        name: name.clone(),
        created_utc: utc_now(),
        source_revision: source_revision(),
        source_tree_clean: source_tree_clean(),
        payload,
        outcome,
        expected_outcome: expected,
        artifacts,
        firmware: Firmware {
            name: firmware_name.to_string(),
            version: fw_version,
            pinned,
            files: fw_files,
        },
        machine: Machine {
            emulator: "qemu",
            emulator_version: version_line,
            machine_type: "q35".into(),
            cpus,
            memory_mib,
            accel,
            devices,
        },
        command,
        screenshots,
        serial: Serial {
            path: "serial.log".into(),
            sha256: sha256_bytes(&serial_bytes),
            bytes: serial_bytes.len() as u64,
        },
        exit: Exit {
            debug_exit_value,
            process_exit_code,
            timed_out,
            duration_ms,
        },
        tests,
        panic,
        entropy: parse_entropy(&serial_text),
        environment: Environment {
            harness: HARNESS,
            harness_version: env!("CARGO_PKG_VERSION"),
            host_os: host_os(),
            runner_image: runner_image(),
        },
    };

    let value = serde_json::to_value(&record).map_err(|e| e.to_string())?;
    if let Err(errors) = record::validate(&value) {
        return Err(format!("harness produced an invalid record: {errors:?}"));
    }
    let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())? + "\n";
    fs::write(out.join("record.json"), text).map_err(|e| e.to_string())?;

    let verdict = if outcome == expected {
        "as expected"
    } else {
        "UNEXPECTED"
    };
    println!(
        "{name}: {outcome:?} (expected {expected:?}, {verdict}) in {duration_ms} ms; record {}",
        out.join("record.json").display()
    );
    Ok(u8::from(outcome != expected))
}

// --- Run helpers -------------------------------------------------------------

/// A `-drive` argument for a raw disk on the Q35 AHCI controller. Writes go
/// to a temporary overlay, so the image on disk is never modified.
fn drive_arg(file: &str) -> Result<String> {
    if file.contains(',') {
        return Err(format!("path must not contain ',': {file}"));
    }
    Ok(format!("format=raw,if=ide,snapshot=on,file={file}"))
}

/// QEMU exits with `(value << 1) | 1` after a write to isa-debug-exit. Exit
/// code 1 is also QEMU's own error code, so value 0 is never used, and only
/// values below 0x80 survive the 8-bit process exit status.
fn decode_debug_exit(code: i32) -> Option<u8> {
    if (3..=255).contains(&code) && code % 2 == 1 {
        u8::try_from(code >> 1).ok()
    } else {
        None
    }
}

/// What a program wrote with `log_write` starts with this, and nothing else
/// does (ADR 0008, "Kernel log and console").
const USER_PREFIX: &str = "user: ";

/// The serial log without what programs wrote into it, which proves nothing.
fn without_user_lines(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|l| !l.trim_start_matches('\r').starts_with(USER_PREFIX))
        .collect()
}

fn parse_serial(text: &str) -> (Vec<TestResult>, Panic) {
    let mut tests = Vec::new();
    let mut panic = Panic {
        detected: false,
        message: None,
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(i) = line.find(TEST_MARKER) {
            let mut parts = line[i + TEST_MARKER.len()..].split_whitespace();
            if let (Some(name), Some(result), None) = (parts.next(), parts.next(), parts.next()) {
                let outcome = match result {
                    "pass" => "pass",
                    _ => "fail",
                };
                if valid_test_name(name) {
                    tests.push(TestResult {
                        name: name.to_string(),
                        outcome,
                    });
                }
            }
        }
        if let Some(i) = line.find(PANIC_MARKER)
            && !panic.detected
        {
            panic.detected = true;
            panic.message = Some(line[i + PANIC_MARKER.len()..].trim().to_string());
        }
    }
    (tests, panic)
}

/// What the kernel last said about its entropy.
fn parse_entropy(text: &str) -> Option<Entropy> {
    let (state, sources) = text
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix(ENTROPY_MARKER))?
        .trim_end()
        .split_once(' ')?;
    Some(Entropy {
        state: state.into(),
        sources: sources.into(),
    })
}

fn valid_test_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

/// The kernel prints `FZKML kernel <version>` first on serial (KOS-103); a
/// test stub never does. `Some(reason)` when the log contradicts the
/// declared payload: a kernel run can only pass if the kernel ran (a loader
/// that refuses the kernel is a legitimate `fail` before the banner), and a
/// stub run that decided anything must not show a kernel banner.
fn payload_mismatch(payload: &str, serial: &str, outcome: Outcome) -> Option<&'static str> {
    let kernel_banner = serial
        .lines()
        .any(|l| l.trim_start_matches('\r').starts_with("FZKML kernel "));
    match (payload, kernel_banner, outcome) {
        ("kernel", false, Outcome::Pass) => {
            Some("payload is kernel and passed, but serial has no kernel banner")
        }
        ("test-stub", true, Outcome::Pass | Outcome::Fail) => {
            Some("payload is test-stub but serial has a kernel banner")
        }
        _ => None,
    }
}

fn decide(timed_out: bool, debug_exit: Option<u8>, tests: &[TestResult], panic: &Panic) -> Outcome {
    if timed_out {
        return Outcome::Timeout;
    }
    match debug_exit {
        Some(EXIT_PASS) if !panic.detected && tests.iter().all(|t| t.outcome == "pass") => {
            Outcome::Pass
        }
        Some(EXIT_PASS | EXIT_FAIL) => Outcome::Fail,
        _ => Outcome::Error,
    }
}

// --- Environment and pins ----------------------------------------------------

fn load_pins(path: &str) -> Result<Value> {
    let text = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_slice(&text).map_err(|e| format!("{path}: {e}"))
}

fn str_at(v: &Value, path: &[&str]) -> Result<String> {
    let mut cur = v;
    for key in path {
        cur = cur
            .get(key)
            .ok_or_else(|| format!("pins: missing {}", path.join(".")))?;
    }
    cur.as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("pins: {} is not a string", path.join(".")))
}

fn qemu_version_line(qemu: &str) -> Result<String> {
    let out = Command::new(qemu)
        .arg("--version")
        .output()
        .map_err(|e| format!("{qemu}: {e}"))?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .ok_or_else(|| format!("{qemu} --version printed nothing"))
}

fn dpkg_version(package: &str) -> Option<String> {
    let out = Command::new("dpkg-query")
        .args(["-W", "-f=${Version}", package])
        .output()
        .ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !v.is_empty()).then_some(v)
}

fn source_revision() -> String {
    let is_sha = |s: &str| {
        s.len() == 40
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    if let Ok(sha) = std::env::var("GITHUB_SHA")
        && is_sha(&sha)
    {
        return sha;
    }
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| is_sha(s))
        .unwrap_or_else(|| "unknown".into())
}

/// Whether tracked files have uncommitted changes. Untracked files, such as
/// build output, do not count.
fn source_tree_clean() -> Option<bool> {
    let out = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout.is_empty())
}

fn host_os() -> String {
    fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

fn runner_image() -> Option<String> {
    let os = std::env::var("ImageOS").ok()?;
    let version = std::env::var("ImageVersion").unwrap_or_default();
    Some(format!("{os} {version}").trim().to_string())
}

// --- Digests and time --------------------------------------------------------

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(hex(&hasher.finalize()))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format_utc(secs)
}

/// Formats seconds since the Unix epoch as `YYYY-MM-DDTHH:MM:SSZ`
/// (days-to-civil conversion from Howard Hinnant's date algorithms).
fn format_utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatting() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_796_601_600 + 3_661), "2026-12-07T01:01:01Z");
    }

    #[test]
    fn debug_exit_decoding() {
        assert_eq!(decode_debug_exit(33), Some(0x10));
        assert_eq!(decode_debug_exit(35), Some(0x11));
        assert_eq!(decode_debug_exit(0), None);
        assert_eq!(decode_debug_exit(1), None);
        assert_eq!(decode_debug_exit(2), None);
    }

    #[test]
    fn what_a_program_logs_proves_nothing() {
        let text = "FZKML kernel 0\r\nuser: fzkml-test: forged pass\r\n\
                    user: fzkml-panic: forged\r\nuser: fzkml-entropy: Ready rdseed\r\n\
                    fzkml-test: real pass\r\n";
        let kernel = without_user_lines(text);
        assert_eq!(kernel, "FZKML kernel 0\r\nfzkml-test: real pass\r\n");
        let (tests, panic) = parse_serial(&kernel);
        assert_eq!(tests.len(), 1);
        assert!(!panic.detected);
        assert!(parse_entropy(&kernel).is_none());
        assert_eq!(without_user_lines("\ruser: fzkml-fb: on"), "");
    }

    #[test]
    fn serial_markers() {
        let text = "\x1b[2Jnoise\r\nfzkml-test: a-1 pass\r\nfzkml-test: b fail\r\n\
                    fzkml-test: bad name pass\r\nfzkml-panic: boom at x\r\nfzkml-panic: second\r\n";
        let (tests, panic) = parse_serial(text);
        assert_eq!(
            tests,
            vec![
                TestResult {
                    name: "a-1".into(),
                    outcome: "pass"
                },
                TestResult {
                    name: "b".into(),
                    outcome: "fail"
                },
            ]
        );
        assert_eq!(panic.message.as_deref(), Some("boom at x"));
    }

    #[test]
    fn outcome_rules() {
        let ok = Panic {
            detected: false,
            message: None,
        };
        let boom = Panic {
            detected: true,
            message: Some("x".into()),
        };
        let failed = [TestResult {
            name: "t".into(),
            outcome: "fail",
        }];
        assert_eq!(decide(true, Some(EXIT_PASS), &[], &ok), Outcome::Timeout);
        assert_eq!(decide(false, Some(EXIT_PASS), &[], &ok), Outcome::Pass);
        assert_eq!(decide(false, Some(EXIT_PASS), &[], &boom), Outcome::Fail);
        assert_eq!(decide(false, Some(EXIT_PASS), &failed, &ok), Outcome::Fail);
        assert_eq!(decide(false, Some(EXIT_FAIL), &[], &ok), Outcome::Fail);
        assert_eq!(decide(false, Some(0x20), &[], &ok), Outcome::Error);
        assert_eq!(decide(false, None, &[], &ok), Outcome::Error);
    }

    #[test]
    fn payload_must_match_serial() {
        let kernel_log =
            "loader\r\n\r\nFZKML kernel 0.0.0 (source x)\r\nfzkml-test: kernel-banner pass\r\n";
        let stub_log = "fzkml-stub: efi\r\nfzkml-test: efi-app-serial pass\r\n";
        let loader_refusal = "FZKML-LOADER-ERROR missing-kernel\r\n";
        let (pass, fail) = (Outcome::Pass, Outcome::Fail);
        assert_eq!(payload_mismatch("kernel", kernel_log, pass), None);
        assert_eq!(payload_mismatch("test-stub", stub_log, pass), None);
        // A loader that refuses the kernel fails before the banner: allowed.
        assert_eq!(payload_mismatch("kernel", loader_refusal, fail), None);
        assert!(payload_mismatch("kernel", stub_log, pass).is_some());
        assert!(payload_mismatch("test-stub", kernel_log, pass).is_some());
        assert!(payload_mismatch("test-stub", kernel_log, fail).is_some());
        // Not a banner: the text appears mid-line.
        assert!(payload_mismatch("kernel", "x FZKML kernel 0.0.0\n", pass).is_some());
    }

    #[test]
    fn drive_rejects_comma() {
        assert!(drive_arg("/a,b").is_err());
    }

    #[test]
    fn record_sample_round_trips_through_validation() {
        let v = serde_json::to_value(record::tests::sample()).unwrap();
        record::validate(&v).unwrap();
    }
}
