#!/usr/bin/env python3
"""Write and check the lab's machine-readable records
(docs/hardware/lab-checklist.md).

    records.py machine COLLECTED --machine-id ID --revision N
    records.py session LOGS --machine FILE --firmware uefi|legacy-bios
        --digests FILE [--boots N] [--reference FILE]
    records.py check FILE [--machine FILE] [--qualify]
    records.py check-all evidence/lab

machine reads what collect-machine-record.sh wrote and writes
COLLECTED/machine.json (schemas/lab-machine-v1.json). What was not measured is
null. The operator then fills `setup` and `bench`.

session writes LOGS/session.json (schemas/lab-session-v1.json) for a series
that cold_boots.py captured. With --reference, the eight expected result
lines, it is a verifier run (KOS-317). What only the operator knows is left
empty or null, and the record is refused until it is filled in.

check needs nothing but this checkout. It refuses a record that does not match
its schema or its files: every digest is computed again and every boot is
judged again, so a record cannot claim more than its logs show. --qualify also
fails unless the record meets the acceptance test, and says what is missing. A
record of a failed series is valid and is kept; it does not qualify.

check-all checks every record kept under evidence/lab/<machine>/r<revision>/:
the machine's in machine/, and each session in a folder of its own beside it.
CI runs it.

No check here can tell a real board from an emulator. The operator's name on
the record answers for that.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import cold_boots  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "fixtures/pilot-a1/upstream/specs/vectors/pilot-a1/manifest.json"
BOOTS = {"cold-boots": 10, "verifier": 3}  # the least that qualifies
RESULTS = 8


# --- JSON Schema: the part of it that our schemas use ------------------------

NOTES = {"$schema", "$id", "title", "description"}
TYPES = {"object": dict, "array": list, "string": str, "boolean": bool, "null": type(None), "integer": int}


def same(a: object, b: object) -> bool:
    return type(a) is type(b) and a == b


def mismatches(value: object, schema: dict, at: str = "$") -> list[str]:
    """Where `value` differs from `schema`. A keyword this does not know is an
    error, never ignored."""
    unknown = set(schema) - NOTES - {"type", "const", "enum", "pattern", "minLength", "minimum", "minItems",
                                     "items", "properties", "required", "additionalProperties"}
    if unknown or schema.get("additionalProperties", False) is not False:
        raise ValueError(f"{at}: the schema uses {sorted(unknown) or 'additionalProperties'}")
    if "const" in schema and not same(value, schema["const"]):
        return [f"{at}: must be {schema['const']!r}"]
    if "enum" in schema and not any(same(value, e) for e in schema["enum"]):
        return [f"{at}: must be one of {schema['enum']}"]
    if "type" in schema:
        names = schema["type"] if isinstance(schema["type"], list) else [schema["type"]]
        # In Python a bool is an int; in JSON it is not.
        if not any(type(value) is TYPES[n] for n in names):
            return [f"{at}: must be {' or '.join(names)}"]
    out = []
    if isinstance(value, str):
        if len(value.strip()) < schema.get("minLength", 0):
            out.append(f"{at}: is empty")
        elif "pattern" in schema and not re.fullmatch(schema["pattern"].removeprefix("^").removesuffix("$"), value):
            out.append(f"{at}: {value!r} does not match {schema['pattern']}")
    elif isinstance(value, dict):
        properties = schema.get("properties", {})
        out += [f"{at}.{k}: is missing" for k in schema.get("required", []) if k not in value]
        out += [f"{at}.{k}: is not in the schema" for k in value if k not in properties]
        for k in value.keys() & properties.keys():
            out += mismatches(value[k], properties[k], f"{at}.{k}")
    elif isinstance(value, list):
        if len(value) < schema.get("minItems", 0):
            out.append(f"{at}: needs at least {schema['minItems']} items")
        for n, item in enumerate(value):
            out += mismatches(item, schema.get("items", {}), f"{at}[{n}]")
    elif type(value) is int and value < schema.get("minimum", value):
        out.append(f"{at}: is less than {schema['minimum']}")
    return sorted(out)


def schema_of(kind: str) -> dict:
    return json.loads((ROOT / f"schemas/lab-{kind}-v1.json").read_text(encoding="utf-8"))


# --- files -------------------------------------------------------------------


def sha256(path: pathlib.Path) -> str:
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def files_wrong(folder: pathlib.Path, files: list[dict]) -> list[str]:
    """Which of the named files are absent, elsewhere or different."""
    out = []
    for f in files:
        path = folder / f["path"]
        if pathlib.PurePosixPath(f["path"]).is_absolute() or ".." in pathlib.PurePosixPath(f["path"]).parts:
            out.append(f"{f['path']}: is outside the record's folder")
        elif path.is_symlink() or not path.is_file():
            out.append(f"{f['path']}: is missing")
        elif sha256(path) != f["sha256"]:
            out.append(f"{f['path']}: does not have the recorded SHA-256")
    return out


PRIVATE = {
    "a MAC address": r"\b(?:[0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}\b",
    "a UUID": r"\b[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}\b",
    "a device serial number": r"\b(?:[0-9A-Fa-f]{2}-){7}[0-9A-Fa-f]{2}\b",
    "a serial number or asset tag": r"(?im)^\s*(?:(?:device |part )?serial(?: number)?|asset tag|sn)\s*:\s*(?!\[redacted\])\S",
}


def private(text: str) -> list[str]:
    return [name for name, pattern in PRIVATE.items() if re.search(pattern, text)]


# --- the machine record ------------------------------------------------------


def parse_pci(text: str, groups: str) -> list[dict]:
    """`lspci -nnvv`."""
    group = dict((a, int(g)) for g, a in re.findall(r"^group (\d+): (?:0000:)?(\S+) ", groups, re.M))
    out = []
    for block in re.split(r"\n(?=\S)", text):
        m = re.match(r"(\S+) (.*?) \[([0-9a-f]{4})\]: (.*) \[([0-9a-f]{4}):([0-9a-f]{4})\](.*)", block)
        if not m:
            continue
        address, kind, klass, name, vendor, device, rest = m.groups()
        revision = re.search(r"\(rev ([0-9a-f]{2})\)", rest)
        interface = re.search(r"\(prog-if ([0-9a-f]{2})", rest)
        master = re.search(r"^\s*Control:.*BusMaster([+-])", block, re.M)
        driver = re.search(r"^\s*Kernel driver in use: (\S+)", block, re.M)
        out.append({"address": address, "name": f"{kind}: {name}", "class": klass,
                    # lspci leaves out interface 00 and revision 00.
                    "interface": interface.group(1) if interface else "00",
                    "vendor": vendor, "device": device, "revision": revision.group(1) if revision else "00",
                    "bus_master": master.group(1) == "+" if master else None,
                    "driver": driver.group(1) if driver else None,
                    "iommu_group": group.get(address.removeprefix("0000:"))})
    return out


def machine_from(folder: pathlib.Path, machine_id: str, revision: int) -> dict:
    def raw(name: str) -> str:
        try:
            text = (folder / "raw" / name).read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""
        return "" if text.startswith("pending") else text

    def dmi(section: str, field: str) -> str | None:
        m = re.search(rf"^{section}\n((?:\t.*\n?)*)", raw("dmidecode.txt"), re.M)
        found = m and re.search(rf"^\t{field}: *(\S.*?) *$", m.group(1), re.M)
        return found.group(1) if found else None

    def cpu(field: str) -> str | None:
        m = re.search(rf"^{field}\s*: (.+)$", raw("cpuinfo-cpu0.txt"), re.M)
        return m.group(1).strip() if m else None

    def number(value: str | None) -> int | None:
        return int(value) if value and value.isdigit() else None

    summary = (folder / "summary.md").read_text(encoding="utf-8")
    when = re.search(r" on (\S+Z)$", summary, re.M)
    mode = re.search(r"booted in \*\*(UEFI|legacy BIOS)\*\* mode", summary)
    logical = re.search(r"^\| Logical CPUs present \| (\d+) \|", summary, re.M)
    if not when or not mode:
        sys.exit(f"{folder}/summary.md: not written by collect-machine-record.sh")
    listed = raw("lsblk.json")
    cache = dict(re.findall(r"^(\S+): (write (?:back|through))$", raw("write-cache.txt"), re.M))
    try:
        disks = [{"name": d["name"], "transport": d.get("tran"), "model": (d.get("model") or "").strip() or None,
                  "revision": (d.get("rev") or "").strip() or None, "write_cache": cache.get(d["name"])}
                 for d in json.loads(listed)["blockdevices"] if d["type"] == "disk"] if listed else None
    except (ValueError, KeyError, TypeError) as e:
        sys.exit(f"{folder}/raw/lsblk.json: cannot be read ({type(e).__name__})")
    memory = re.search(r"^MemTotal:\s*(\d+) kB", raw("meminfo.txt"), re.M)
    files = sorted(p for p in folder.rglob("*") if p.is_file() and p.parent.name == "raw") + [folder / "summary.md"]
    record = {
        "record": "machine", "version": 1, "machine_id": machine_id, "revision": revision,
        "collected_utc": when.group(1), "collected_in": "uefi" if mode.group(1) == "UEFI" else "legacy-bios",
        "raw": [{"path": p.relative_to(folder).as_posix(), "sha256": sha256(p)} for p in files],
        "firmware": {"vendor": dmi("BIOS Information", "Vendor"), "version": dmi("BIOS Information", "Version"),
                     "date": dmi("BIOS Information", "Release Date")},
        "board": {"vendor": dmi("Base Board Information", "Manufacturer"),
                  "model": dmi("Base Board Information", "Product Name"),
                  "revision": dmi("Base Board Information", "Version")},
        "cpu": {"model": cpu("model name"), "family": number(cpu("cpu family")), "model_number": number(cpu("model")),
                "stepping": number(cpu("stepping")), "microcode": cpu("microcode"),
                "logical": int(logical.group(1)) if logical else None},
        "memory_kib": int(memory.group(1)) if memory else None,
        "pci": parse_pci(raw("lspci-nnvv.txt"), raw("iommu-groups.txt")),
        "serial_ports": [{"name": f"ttyS{n}", "uart": uart, "port": f"0x{int(port, 16):x}", "irq": int(irq)}
                         for n, uart, port, irq in re.findall(r"^(\d+): uart:(\S+) port:([0-9A-F]+) irq:(\d+)",
                                                              raw("serial.txt"), re.M) if uart != "unknown"],
        "disks": disks,
        "acpi_tables": sorted(t for t in raw("acpi-tables.txt").split() if re.fullmatch(r"[A-Z0-9_]{4}\d*", t)) or None,
    }
    for part in ("setup", "bench"):
        record[part] = dict.fromkeys(schema_of("machine")["properties"][part]["required"])
    return record


def nulls(value: object, at: str = "") -> list[str]:
    if value is None:
        return [at.removeprefix(".")]
    items = value.items() if isinstance(value, dict) else enumerate(value) if isinstance(value, list) else ()
    return [n for k, v in items for n in nulls(v, f"{at}.{k}")]


def machine_gaps(m: dict, firmware: str | None) -> list[str]:
    """Why counted boots on this machine may not start."""
    # A device may have no driver and no IOMMU group; that is a measurement.
    out = [f"{at} is not measured" for at in nulls(m)
           if not re.fullmatch(r"pci\.\d+\.(driver|iommu_group)|disks\.\d+\.\w+|setup\.legacy_boot", at)]
    setup, bench = m["setup"], m["bench"]

    def pci(klass: str, interface: str | None = None) -> bool:
        return any(d["class"] == klass and interface in (None, d["interface"]) for d in m["pci"])

    if not any(p["port"] == "0x3f8" and p["irq"] == 4 for p in m["serial_ports"]):
        out.append("no serial port at 0x3f8 with IRQ 4 (M3)")
    if not pci("0106", "01") and not pci("0108", "02"):
        out.append("no AHCI or NVMe controller (M4)")
    if not pci("0200"):
        out.append("no Ethernet controller (M5)")
    for name, want in (("secure_boot", False), ("console_redirection", False), ("power_on_after_ac_loss", True)):
        if setup[name] is not None and setup[name] is not want:
            out.append(f"setup.{name} must be {'on' if want else 'off'}")
    shortest, used = bench["shortest_off_seconds"], bench["off_seconds"]
    if shortest and used and used < 2 * shortest:
        out.append(f"bench.off_seconds is {used}: less than twice the measured {shortest}")
    if firmware == "legacy-bios" and setup["legacy_boot"] is not True:
        out.append("legacy boot is not offered, or not checked (S1)")
    if firmware == "uefi" and setup["uefi_boot"] is False:
        out.append("UEFI boot is not offered")
    return out


def machine_wrong(m: dict, folder: pathlib.Path) -> list[str]:
    out = files_wrong(folder, m["raw"])
    if out:
        return out
    for f in m["raw"]:
        text = (folder / f["path"]).read_text(encoding="utf-8", errors="replace")
        out += [f"{f['path']}: holds {what}" for what in private(text)]
    out += [f"the record holds {what}" for what in private(json.dumps(m, indent=0))]
    again = machine_from(folder, m["machine_id"], m["revision"])
    out += [f"{k}: is not what the raw files say" for k in again if k not in ("setup", "bench") and again[k] != m[k]]
    return out


# --- the session record ------------------------------------------------------


def expected_results() -> list[tuple[str, str]]:
    """The upstream manifest's vectors and codes, in order."""
    vectors = json.loads(MANIFEST.read_text(encoding="utf-8"))["vectors"]
    return [(v["name"].split()[0], v["expected_code"]) for v in vectors]


def reference_lines(path: pathlib.Path) -> tuple[list[str], list[str]]:
    lines = path.read_text(encoding="utf-8").splitlines()
    out = [f"{path.name}: line {n} does not give {name} as {code}"
           for n, (line, (name, code)) in enumerate(zip(lines, expected_results()), 1)
           if name not in line or not re.search(rf"(?<![\w-]){re.escape(code)}(?![\w-])", line)]
    if len(lines) != RESULTS:
        out.append(f"{path.name}: {len(lines)} lines, not {RESULTS}")
    return lines, out


def verifier_boot(result: dict, reference: list[str]) -> dict:
    """The result lines of one boot: how many are there once and in order."""
    lines, at, good = cold_boots.lines_of(result["data"]), -1, 0
    for want in reference:
        if lines.count(want) == 1 and lines.index(want) > at:
            at, good = lines.index(want), good + 1
    return {"matching_lines": good,
            "first_verdict_ms": cold_boots.arrival(result, reference[0]) if reference else None}


def judged(folder: pathlib.Path, firmware: str, kernel: str, boots: int) -> tuple[list[dict], list[dict], list[str]]:
    results, series = cold_boots.check_series(folder, firmware, kernel, boots)
    return results, [{"log": {"path": r["log"].name, "sha256": hashlib.sha256(r["data"]).hexdigest()},
                      **{k: r["meta"].get(k) for k in ("started_utc", "off_ms", "duration_ms", "timed_out")},
                      "problems": r["problems"]} for r in results], series


def session_from(args: argparse.Namespace) -> dict:
    folder, machine = pathlib.Path(args.path), json.loads(pathlib.Path(args.machine).read_text(encoding="utf-8"))
    digests = pathlib.Path(args.digests)
    listed = re.findall(r"^([0-9a-f]{64})  (\S+)$", digests.read_text(encoding="utf-8"), re.M)
    purpose = "verifier" if args.reference else "cold-boots"
    planned = args.boots or BOOTS[purpose]
    results, boots, _ = judged(folder, args.firmware, cold_boots.digest_of(digests, "fzkml-kernel"), planned)
    verifier = None
    if args.reference:
        reference = pathlib.Path(args.reference)
        if reference.resolve().parent != folder.resolve():
            sys.exit(f"{reference}: copy it into {folder} first, so that it stays with the logs")
        lines = reference.read_text(encoding="utf-8").splitlines()
        verifier = {"reference": {"path": reference.name, "sha256": sha256(reference)}, "reference_run": "",
                    "boots": [verifier_boot(r, lines) | {"measurements": []} for r in results]}
    return {
        "record": "session", "version": 1, "purpose": purpose,
        "machine": {"machine_id": machine["machine_id"], "revision": machine["revision"],
                    "firmware_version": machine["firmware"]["version"], "record_sha256": sha256(pathlib.Path(args.machine))},
        "firmware_path": args.firmware, "source_revision": "", "ci_run": "",
        "digests": [{"path": name, "sha256": digest} for digest, name in listed],
        "medium": {"device": "", "readback_before": None, "readback_after": None},
        "off_seconds": machine["bench"]["off_seconds"],
        "connections": {"board_receives_serial": None, "ethernet": None, "bmc_network": None, "build_host": None, "other": []},
        "operator": "", "setup_photo": None, "statement": "", "deviations": [],
        "planned_boots": planned, "boots": boots, "passed": sum(not b["problems"] for b in boots), "verifier": verifier,
    }


def digest_named(s: dict, name: str) -> str | None:
    found = [d["sha256"] for d in s["digests"] if d["path"] == name]
    return found[0] if len(found) == 1 else None


def session_wrong(s: dict, folder: pathlib.Path, machine: pathlib.Path) -> tuple[list[str], list[str]]:
    """What is false in the record, and why it does not qualify."""
    wrong, gaps = [], []
    m = json.loads(machine.read_text(encoding="utf-8"))
    wrong += [f"machine record: {x}" for x in mismatches(m, schema_of("machine")) or machine_wrong(m, machine.parent)]
    if wrong:
        return wrong, gaps
    if s["machine"] != {"machine_id": m["machine_id"], "revision": m["revision"],
                        "firmware_version": m["firmware"]["version"], "record_sha256": sha256(machine)}:
        wrong.append(f"machine: is not {machine}")
    kernel = digest_named(s, "fzkml-kernel")
    if not kernel:
        return [*wrong, "digests: needs one fzkml-kernel"], gaps
    results, boots, series = judged(folder, s["firmware_path"], kernel, s["planned_boots"])
    if boots != s["boots"]:
        wrong.append("boots: are not what the logs beside the record show")
    if s["passed"] != sum(not b["problems"] for b in boots):
        wrong.append("passed: is not the number of boots without a problem")
    if s["setup_photo"]:
        wrong += files_wrong(folder, [s["setup_photo"]])
    if (s["purpose"] == "verifier") != (s["verifier"] is not None):
        wrong.append("verifier: is given for a verifier run and for nothing else")
    if wrong:
        return wrong, gaps

    gaps += [f"machine: {x}" for x in machine_gaps(m, s["firmware_path"])]
    gaps += series
    gaps += [f"{b['log']['path']}: {p}" for b in boots for p in b["problems"]]
    if s["planned_boots"] < BOOTS[s["purpose"]]:
        gaps.append(f"planned_boots: at least {BOOTS[s['purpose']]} are needed")
    if s["off_seconds"] != m["bench"]["off_seconds"]:
        gaps.append("off_seconds: is not the machine record's")
    gaps += [f"{b['log']['path']}: the power was off for less than {s['off_seconds']} s"
             for b in boots if b["off_ms"] is None or b["off_ms"] < s["off_seconds"] * 1000]
    image = digest_named(s, "disk.img")
    gaps += [f"medium.{k}: is not the digest of disk.img"
             for k in ("readback_before", "readback_after") if not image or s["medium"][k] != image]
    gaps += [f"connections.{k}: must not be connected" for k, v in s["connections"].items() if v is True]
    gaps += [f"connections.other: {x}" for x in s["connections"]["other"]]
    if s["verifier"]:
        verifier_wrong(s["verifier"], results, folder, wrong, gaps)
    return wrong, gaps


def verifier_wrong(v: dict, results: list[dict], folder: pathlib.Path, wrong: list[str], gaps: list[str]) -> None:
    if bad := files_wrong(folder, [v["reference"]]):
        wrong += bad
        return
    reference, bad = reference_lines(folder / v["reference"]["path"])
    wrong += bad
    if len(v["boots"]) != len(results):
        wrong.append("verifier.boots: is not one for each boot")
        return
    for r, b in zip(results, v["boots"]):
        name, lines = r["log"].name, cold_boots.lines_of(r["data"])
        if verifier_boot(r, reference) != {k: b[k] for k in ("matching_lines", "first_verdict_ms")}:
            wrong.append(f"{name}: verifier results are not what the log shows")
        if b["matching_lines"] != RESULTS:
            gaps.append(f"{name}: {b['matching_lines']} of {RESULTS} result lines match")
        if b["first_verdict_ms"] is None:
            gaps.append(f"{name}: no time to the first verdict")
        for x in b["measurements"]:
            if x["line"] not in lines or not re.search(rf"(?<!\d){x['value']}(?!\d)", x["line"]):
                wrong.append(f"{name}: {x['name']} {x['value']} is not in the log as given")
        for what, count in (("peak_ram_bytes", 1), ("peak_stack_bytes", 1), ("elapsed_ms", RESULTS)):
            if sum(x["name"] == what for x in b["measurements"]) != count:
                gaps.append(f"{name}: {what} is needed {count} time(s)")


# --- command line ------------------------------------------------------------


def write_new(path: pathlib.Path, record: dict) -> int:
    with open(path, "x", encoding="utf-8") as f:
        f.write(json.dumps(record, indent=2) + "\n")
    empty = [x.split(":")[0].removeprefix("$.") for x in mismatches(record, schema_of(record["record"]))
             if x.endswith("is empty")]
    print(f"wrote {path}. Empty until measured or filled in:")
    for at in sorted(nulls(record) + empty):
        print(f"  {at}")
    return 0


def check(args: argparse.Namespace) -> int:
    path = pathlib.Path(args.path)
    record = json.loads(path.read_text(encoding="utf-8"))
    kind = record.get("record") if isinstance(record, dict) else None
    if kind not in ("machine", "session"):
        sys.exit(f"{path}: `record` must be machine or session")
    wrong, gaps = mismatches(record, schema_of(kind)), []
    if not wrong and kind == "machine":
        wrong = machine_wrong(record, path.parent)
        gaps = machine_gaps(record, args.firmware)
    elif not wrong:
        if not args.machine:
            sys.exit("a session is checked against its machine record: --machine FILE")
        wrong, gaps = session_wrong(record, path.parent, pathlib.Path(args.machine))
    for x in wrong:
        print(f"refused: {x}")
    if wrong:
        print(f"{path}: REFUSED")
        return 1
    for x in gaps:
        print(f"not yet: {x}")
    if kind == "session":
        for d in record["deviations"]:
            print(f"deviation: {d}")
        print(f"{record['passed']} of {record['planned_boots']} boots passed")
    print(f"{path}: valid, " + ("qualifies" if not gaps else f"does not qualify ({len(gaps)} reasons)"))
    return 1 if gaps and args.qualify else 0


def check_all(root: pathlib.Path) -> int:
    paths, bad = sorted(root.rglob("*.json")), 0
    count = 0
    for path in paths:
        if path.name not in ("machine.json", "session.json", "power-cut.json"):
            continue
        count += 1
        machine = path if path.name == "machine.json" else path.parent.parent / "machine/machine.json"
        try:
            if path.name == "power-cut.json":
                import power_cuts  # it imports this module

                bad += power_cuts.main(["check", str(path), "--machine", str(machine)])
            else:
                bad += main(["check", str(path), "--machine", str(machine)])
        except (OSError, ValueError, KeyError, SystemExit) as e:
            print(f"{path}: REFUSED: {type(e).__name__}: {e}")
            bad += 1
        want = json.loads(machine.read_text(encoding="utf-8")) if machine.is_file() else {}
        place = pathlib.Path(str(want.get("machine_id")), f"r{want.get('revision')}", "machine")
        if machine.parent.relative_to(root) != place:
            print(f"{path}: REFUSED: its machine record is not in {place}")
            bad += 1
    # A log that no record names proves nothing.
    for log in sorted(root.rglob("*.log")):
        if not any((log.parent / n).is_file() for n in ("session.json", "power-cut.json")):
            print(f"{log}: REFUSED: no record beside it")
            bad += 1
    print(f"{count} lab records, {bad} problems")
    return 1 if bad else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    m = sub.add_parser("machine")
    m.add_argument("path")
    m.add_argument("--machine-id", required=True)
    m.add_argument("--revision", type=int, required=True)
    s = sub.add_parser("session")
    s.add_argument("path")
    s.add_argument("--machine", required=True)
    s.add_argument("--firmware", required=True, choices=sorted(cold_boots.PATHS))
    s.add_argument("--digests", required=True)
    s.add_argument("--boots", type=int)
    s.add_argument("--reference")
    c = sub.add_parser("check")
    c.add_argument("path")
    c.add_argument("--machine")
    c.add_argument("--firmware", choices=sorted(cold_boots.PATHS), help="for a machine record: the boot path to be used")
    c.add_argument("--qualify", action="store_true")
    a = sub.add_parser("check-all")
    a.add_argument("path")
    args = parser.parse_args(argv)
    if args.command == "check-all":
        return check_all(pathlib.Path(args.path))
    if args.command == "machine":
        folder = pathlib.Path(args.path)
        return write_new(folder / "machine.json", machine_from(folder, args.machine_id, args.revision))
    if args.command == "session":
        return write_new(pathlib.Path(args.path, "session.json"), session_from(args))
    return check(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
