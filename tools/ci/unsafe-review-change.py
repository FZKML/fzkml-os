#!/usr/bin/env python3
"""KOS-008: the unsafe change of a merge, as a set of signed-off entries.

Usage: python3 -I tools/ci/unsafe-review-change.py BASE MERGED [entries|digest]
       python3 -I tools/ci/unsafe-review-change.py extract TREE DIR
       python3 -I tools/ci/unsafe-review-change.py digest-file FILE
       python3 -I tools/ci/unsafe-review-change.py state REV
       python3 -I tools/ci/unsafe-review-change.py covers NEEDED STATE SIGNED...
       python3 -I tools/ci/unsafe-review-change.py sanitize [WIDTH [FIRST LAST]] < TEXT

BASE is the base tip and MERGED the result of merging the pull request into
it (commits or trees). The change is a sorted list of entries, one per line:

    -<TAB>FILE<TAB>LINE     a line merging removes
    +<TAB>FILE<TAB>LINE     a line merging adds

for the watched files:

- unsafe-inventory.txt and governance/allowed_signers: their lines (split on
  LF only), compared as sets after numbering repeats: the second copy of a
  line is `LINE<TAB>#2`, the third `#3`, so adding a copy of a signed line is
  a new entry. Comments and blank lines are dropped, runs of spaces and tabs
  in allowed_signers folded. Order and position do not matter: both files
  are lists of records. In these files, and in the other line- or
  TOML-compared files below, a control character other than tab (a CR
  before LF is dropped, and in a line-compared file also one at the end of
  the file; a TOML-compared file must be TOML 1.0, where a CR may only
  come before LF) or an invisible format character
  (bidi overrides, zero-width) is refused: exit status 3. The root
  Cargo.toml and Cargo.lock are entered as ASCII-escaped JSON instead.
- rust-toolchain (the legacy file): its lines, as for the inventory, so
  changing the toolchain needs a sign-off.
- governance/unsafe-allowlist.toml, rust-toolchain.toml and
  .cargo/config.toml: their meaning, not their text. Each file is parsed and
  flattened to `key.path = JSON` lines, arrays of tables keyed by name
  (`crate[NAME].scope = "..."`), so moving a value from one table to another
  is a different change even when the text lines are the same. Keys and
  names other than plain [A-Za-z0-9_-] words are written as JSON strings and
  values as ASCII-only JSON, so two different files never flatten to the
  same lines. A file that Python's TOML 1.0 parser cannot read is refused
  (exit status 3): its change could not be shown for what it means.

- The check itself: every file under tools/unsafe-audit/, the gate's
  scripts (tools/ci/unsafe-review-gate.sh, -change.py, -decide.jq,
  unsafe-signoff.sh) and its workflows, one entry per file naming the
  SHA-256 of its bytes (`sha256:HEX`), so a PR that changes how unsafe
  code is checked needs a sign-off like one that changes unsafe code; and
  the packages fzkml-unsafe-audit depends on in Cargo.lock, one entry per
  package (`NAME VERSION SOURCE CHECKSUM`), since the audit is built from
  them. Cargo.lock may hold one package of that name, the workspace's own
  (no source); the audit may not depend on another. A package of that
  closure without a source, or with a registry
  source and no checksum (a path or workspace crate), is refused: its code
  would not be pinned; a git source must end in the full commit id it
  builds (`#COMMIT`), which pins it. The
  root Cargo.toml, whose [workspace] the audit's manifest inherits from
  and whose [profile] its build uses, is watched by meaning, except the
  lists of member directories (the audit pins its own location). (The audit itself refuses `include_str!` and
  `include_bytes!` in its own source, so it reads in no unwatched file.)
- governance/allowed_signers lines must have exactly the form
  `LOGIN namespaces="git" KEYTYPE BASE64`: one GitHub login in lower case
  (GitHub ignores case; the sign-off script compares exactly), no other
  options, no comment. Anything else could make a key read as another.

Every path in an entry must be made of [A-Za-z0-9._/-] and every entry is
checked against its format before it is printed: a name with a tab or a
newline could otherwise write entries of its own.

`digest` prints the SHA-256 of the entries (each followed by a newline);
`digest-file` the SHA-256 of a file's bytes.
`state` prints every watched line at REV as FILE<TAB>LINE.
`covers` prints how many entries of the file NEEDED (one per line) the
SIGNED files do not cover, counting repeats: an entry needed N times is
covered when one SIGNED file holds it at least N times. A SIGNED file
counts only whole: each of its entries must be needed, or hold in the
merge result (STATE, the base's `state`, with NEEDED applied), so no part
of a signed change passes alone.
`sanitize` copies standard input to standard output with every character
outside printable ASCII, except LF, shown as <U+XXXX> (tab as <TAB>, bytes
that are not UTF-8 as <0xNN>), so text from a pull request cannot redraw
the terminal, hide what it says (invisible or blank letters, bidi
overrides) or look like other text (homoglyphs). Lines longer than WIDTH
(default 80) are cut, every further piece indented by two spaces, so the
terminal never wraps PR text to the start of a line. With FIRST and LAST
it shows only those lines (LAST 0: to the end), each numbered.
`extract` writes the regular files of TREE under the empty directory DIR
from git objects: no .gitattributes (export-ignore, filters, eol) applies,
and symbolic links and submodules are left out, so the unsafe audit sees
exactly the committed bytes and nothing outside DIR. Because a checkout
(CI, a clone, a release build) does apply .gitattributes, a TREE whose
.gitattributes could make the checked-out bytes differ from the committed
ones (text, eol, crlf, working-tree-encoding, filter, ident, merge drivers,
macro attributes), or without a root '* -text' line, is refused with exit
status 3: the compiler would read other code than the audit. So is a file
mode other than a regular file's, committed build output or a linkable
object, a cargo config other than the root .cargo/config.toml, and a name
a checkout on another system can read as another file.
A maintainer signs entries (tools/ci/unsafe-signoff.sh); the unsafe-review
gate counts a sign-off when every entry of the current change is in that
person's valid tags, each tag counting only whole (see `covers`). Files
are read from git objects, without global or system git configuration, so
the result depends neither on the working tree, the current directory nor
that configuration.
"""

from __future__ import annotations

import base64
import binascii
import collections
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
import unicodedata

INVENTORY = "unsafe-inventory.txt"
ALLOWLIST = "governance/unsafe-allowlist.toml"
SIGNERS = "governance/allowed_signers"
# The toolchain decides what syntax compiles: a nightly allows features
# whose syntax the audit's parser keeps unread, so a change to it is
# reviewed like a change to unsafe code. rustup reads either file name.
TOOLCHAINS = ("rust-toolchain.toml", "rust-toolchain")
# Build configuration: aliases (the documented `cargo kernel`) and codegen
# flags. The audit only allows this one cargo config file.
CARGO_CONFIG = ".cargo/config.toml"
WATCHED = (INVENTORY, ALLOWLIST, SIGNERS, CARGO_CONFIG) + TOOLCHAINS
# Watched files compared by meaning.
TOML_FILES = (ALLOWLIST, CARGO_CONFIG, "rust-toolchain.toml")
# The check itself, compared file by file (whole-file digests).
AUDIT_DIR = "tools/unsafe-audit"
GATE_FILES = ("tools/ci/unsafe-review-gate.sh", "tools/ci/unsafe-review-change.py",
              "tools/ci/unsafe-review-decide.jq", "tools/ci/unsafe-signoff.sh",
              ".github/workflows/unsafe-review.yml",
              ".github/workflows/unsafe-review-advisory.yml")
AUDIT_PACKAGE = "fzkml-unsafe-audit"
LOCK = "Cargo.lock"

PLAIN_PATH = re.compile(r"[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*")
SIGNER_LINE = re.compile(
    r"[a-z0-9][a-z0-9-]{0,38} namespaces=\"git\" "
    r"(ssh-ed25519|sk-ssh-ed25519@openssh\.com|ecdsa-sha2-nistp(256|384|521)"
    r"|sk-ecdsa-sha2-nistp256@openssh\.com|ssh-rsa) [A-Za-z0-9+/]+={0,2}")
ROOT_MANIFEST = "Cargo.toml"

# Git without any user or system configuration.
GIT_ENV = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               LC_ALL="C")
GIT_ENV.pop("GIT_CONFIG_PARAMETERS", None)
GIT_ENV.pop("GIT_CONFIG_COUNT", None)


def blob(rev: str, path: str) -> bytes | None:
    """The file at REV:PATH, or None when REV has no such file."""
    spec = f"{rev}:{path}"
    exists = subprocess.run(["git", "cat-file", "-e", spec], env=GIT_ENV,
                            capture_output=True)
    if exists.returncode != 0:
        # Distinguish "no such file" from "no such revision".
        rev_ok = subprocess.run(["git", "rev-parse", "--verify", "--quiet",
                                 f"{rev}^{{tree}}"], env=GIT_ENV, capture_output=True)
        if rev_ok.returncode != 0:
            raise SystemExit(f"unsafe-review-change: no revision {rev}")
        return None
    out = subprocess.run(["git", "cat-file", "blob", spec], env=GIT_ENV,
                         capture_output=True, check=True)
    return out.stdout


class Refused(Exception):
    """A watched file the change cannot be shown faithfully for."""


def text(data: bytes) -> str:
    return data.decode("utf-8", errors="surrogateescape")


# Letters and marks that draw nothing: Hangul fillers, combining grapheme
# joiner, Khmer inherent vowels, Mongolian and other variation selectors,
# the braille blank.
BLANK = {0x115F, 0x1160, 0x3164, 0xFFA0, 0x034F, 0x17B4, 0x17B5, 0x2800}
BLANK_RANGES = ((0x180B, 0x180F), (0xFE00, 0xFE0F), (0xE0100, 0xE01EF))


def hidden_char(line: str) -> str | None:
    """The first control, invisible or blank character in LINE, if any."""
    for ch in line:
        if ch == "\t":
            continue
        cp = ord(ch)
        cat = unicodedata.category(ch)
        if (cat in ("Cc", "Cf", "Zl", "Zp") or ch == "\ufeff" or cp in BLANK
                or any(lo <= cp <= hi for lo, hi in BLANK_RANGES)):
            return f"U+{cp:04X}"
    return None


def record_lines(path: str, data: bytes | None) -> list[str]:
    if data is None:
        return []
    out = []
    keys: dict[str, int] = {}
    for n, line in enumerate(text(data).split("\n"), 1):
        line = line.removesuffix("\r")
        bad = hidden_char(line)
        if bad:
            raise Refused(f"{path}:{n}: character {bad} is not allowed in a watched file")
        line = line.strip(" \t")
        if path == INVENTORY:
            # Comments only in the header, before the first record, and no
            # record with more than the audit's five fields: a `#` line among
            # the records, or a sixth field, would hide part of a site. (The
            # audit escapes tabs and newlines in names, so its own lines are
            # never split; this keeps a hand-made file from being.)
            if line.startswith("#") and out:
                raise Refused(f"{path}:{n}: a comment after the first record")
            if line.count("\t") > 4:
                raise Refused(f"{path}:{n}: a record with more than five fields")
        if not line or line.startswith("#"):
            continue
        if path == SIGNERS:
            line = re.sub(r"[ \t]+", " ", line)
            if not SIGNER_LINE.fullmatch(line):
                raise Refused(f"{path}:{n}: a key line must be exactly "
                              f"'LOGIN namespaces=\"git\" KEYTYPE BASE64' (no other options, no comment)")
            # ssh-keygen names a signature by the first line holding its
            # key, so a key on two lines would make which login signed
            # depend on line order.
            key = line.split(" ", 2)[2]
            why = noncanonical_key(*key.split(" "))
            if why:
                raise Refused(f"{path}:{n}: the key is not written the one way "
                              f"ssh-keygen writes it ({why}), so it could repeat a "
                              "listed key under different text")
            if key in keys:
                raise Refused(f"{path}:{n}: this key is also on line {keys[key]}; "
                              "a key may be listed for one login only")
            keys[key] = n
        out.append(line)
    return out


# The SSH strings each key type's blob holds after its type name; `mpint`
# fields must be minimal (OpenSSH ignores extra leading zero bytes).
KEY_FIELDS = {
    "ssh-ed25519": ("string",),
    "sk-ssh-ed25519@openssh.com": ("string", "string"),
    "ecdsa-sha2-nistp256": ("string", "string"),
    "ecdsa-sha2-nistp384": ("string", "string"),
    "ecdsa-sha2-nistp521": ("string", "string"),
    "sk-ecdsa-sha2-nistp256@openssh.com": ("string", "string", "string"),
    "ssh-rsa": ("mpint", "mpint"),
}


def noncanonical_key(ktype: str, b64: str) -> str | None:
    """Why the KTYPE B64 key is not in the one form ssh-keygen writes, or
    None: the same key in another form (a padded mpint, trailing bytes,
    loose base64) would be a second line for one key that compares unequal
    as text."""
    try:
        blob = base64.b64decode(b64, validate=True)
    except binascii.Error:
        return "not base64"
    if base64.b64encode(blob).decode() != b64:
        return "base64 not in canonical form"
    fields = []
    i = 0
    while i < len(blob):
        if i + 4 > len(blob):
            return "a truncated field"
        size = int.from_bytes(blob[i:i + 4], "big")
        if i + 4 + size > len(blob):
            return "a truncated field"
        fields.append(blob[i + 4:i + 4 + size])
        i += 4 + size
    kinds = KEY_FIELDS.get(ktype)
    if kinds is None or len(fields) != 1 + len(kinds) or fields[0] != ktype.encode():
        return "fields that do not match the key type"
    for kind, value in zip(kinds, fields[1:]):
        if kind == "mpint" and value and (
                value[0] & 0x80 or (value[0] == 0 and (len(value) == 1 or not value[1] & 0x80))):
            return "a number with extra leading bytes"
    return None


BARE = re.compile(r"[A-Za-z0-9_-]+")


def segment(key: str) -> str:
    """KEY as written in a flattened path: bare if it is a plain word."""
    return key if BARE.fullmatch(key) else json.dumps(key, ensure_ascii=True)


def tagged(value):
    """TOML dates and times, kept apart from strings that read the same."""
    return {"$toml": type(value).__name__, "value": value.isoformat()}


def tagged_key(value) -> bool:
    """Whether VALUE holds a table with a key starting with `$`."""
    if isinstance(value, dict):
        return any(k.startswith("$") or tagged_key(v) for k, v in value.items())
    if isinstance(value, list):
        return any(tagged_key(v) for v in value)
    return False


def flatten(value, prefix: str, out: list[str]) -> None:
    if isinstance(value, dict):
        if not value and prefix:
            out.append(f"{prefix} = {{}}")
        for key in sorted(value):
            flatten(value[key], f"{prefix}.{segment(key)}" if prefix else segment(key), out)
    elif (isinstance(value, list) and value
          and all(isinstance(v, dict) for v in value)):
        names = [v.get("name") for v in value]
        keyed = all(isinstance(n, str) for n in names) and len(set(names)) == len(names)
        for i, item in enumerate(value):
            label = segment(names[i]) if keyed else f"#{i}"
            flatten(item, f"{prefix}[{label}]", out)
    else:
        # A table written whole is JSON, as are dates (tagged); a table key
        # starting with `$` could imitate a tagged date, so none may.
        if tagged_key(value):
            raise Refused(f"{prefix}: a table key starting with '$' is not allowed "
                          "in a value written as JSON in a watched TOML file")
        dumped = json.dumps(value, sort_keys=True, ensure_ascii=True,
                            separators=(",", ":"), default=tagged)
        out.append(f"{prefix} = {dumped}")


def toml_lines(path: str, data: bytes | None) -> list[str]:
    if data is None:
        return []
    for n, line in enumerate(text(data).split("\n"), 1):
        bad = hidden_char(line.removesuffix("\r"))
        if bad:
            raise Refused(f"{path}:{n}: character {bad} is not allowed in a watched file")
    try:
        table = tomllib.loads(data.decode("utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as e:
        # The audit's parser may accept what this one does not (TOML 1.1):
        # an opaque hash would be signed without anyone seeing its meaning.
        raise Refused(f"{path} is not TOML 1.0 that Python's tomllib reads ({e}); "
                      "write it in TOML 1.0") from None
    out: list[str] = []
    flatten(table, "", out)
    return out


def numbered(lines: list[str]) -> list[str]:
    """The K-th copy of a line (K >= 2) as `LINE<TAB>#K`, so a second copy
    of a signed site is a new entry that no earlier sign-off holds."""
    seen: collections.Counter[str] = collections.Counter()
    out = []
    for line in lines:
        seen[line] += 1
        out.append(line if seen[line] == 1 else f"{line}\t#{seen[line]}")
    return out


def lines_of(path: str, data: bytes | None) -> list[str]:
    if path in TOML_FILES:
        return toml_lines(path, data)
    return numbered(record_lines(path, data))


def tree_files(rev: str, prefix: str) -> list[str]:
    out = subprocess.run(["git", "ls-tree", "-r", "-z", "--name-only", "--full-tree", rev,
                          "--", prefix], env=GIT_ENV, capture_output=True, check=True).stdout
    return [os.fsdecode(p) for p in out.split(b"\0") if p]


def whole_files(rev: str) -> dict[str, str]:
    """PATH -> sha256:HEX for every file of the check itself at REV."""
    audit_paths = tree_files(rev, AUDIT_DIR)
    paths = audit_paths + [p for p in GATE_FILES if blob(rev, p) is not None]
    out = {}
    for path in paths:
        if not PLAIN_PATH.fullmatch(path):
            raise Refused(f"a file of the check has a name with a character outside "
                          f"[A-Za-z0-9._/-]: {path.encode('ascii', 'backslashreplace').decode()[:120]}")
        data = blob(rev, path)
        if data is None:
            continue
        out[path] = "sha256:" + hashlib.sha256(data).hexdigest()
    return out


def manifest_lines(data: bytes | None) -> list[str]:
    """The root manifest by meaning, except the lists that only say which
    directories are crates (members, default-members, exclude): the audit's
    manifest inherits its edition, lints and more from [workspace], and
    [profile], [patch] and [replace] change how it is built. Which directory
    is the audit is pinned by the audit itself (`check` refuses a
    fzkml-unsafe-audit anywhere but tools/unsafe-audit) and by building it
    from tools/unsafe-audit/Cargo.toml."""
    if data is None:
        return []
    try:
        manifest = tomllib.loads(data.decode("utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError):
        raise Refused(f"{ROOT_MANIFEST} is not TOML that Python's tomllib reads") from None
    workspace = manifest.get("workspace")
    if isinstance(workspace, dict):
        manifest["workspace"] = {k: v for k, v in workspace.items()
                                 if k not in ("members", "default-members", "exclude")}
    out: list[str] = []
    flatten(manifest, "", out)
    return out


# A git source in Cargo.lock ends in `#` and the full commit id it builds.
PINNED_GIT = re.compile(r"git\+[^#\s]+#(?:[0-9a-f]{40}|[0-9a-f]{64})")


def lock_lines(data: bytes | None) -> list[str]:
    """The packages the audit is built from, as Cargo.lock pins them."""
    if data is None:
        return []
    try:
        lock = tomllib.loads(data.decode("utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError):
        raise Refused(f"{LOCK} is not TOML that Python's tomllib reads") from None
    pkgs = lock.get("package", [])
    if not isinstance(pkgs, list) or not all(isinstance(p, dict) for p in pkgs):
        raise Refused(f"{LOCK} has no list of packages")
    by_name: dict[str, list[dict]] = collections.defaultdict(list)
    for p in pkgs:
        by_name[str(p.get("name"))].append(p)

    def resolve(dep: str) -> list[dict]:
        name, _, version = str(dep).partition(" ")
        version = version.split(" ")[0]
        return [p for p in by_name.get(name, []) if not version or p.get("version") == version]

    roots = by_name.get(AUDIT_PACKAGE, [])
    if len(roots) > 1 or any("source" in p for p in roots):
        raise Refused(f"{LOCK} has a package named {AUDIT_PACKAGE} other than the workspace's own: "
                      "the audit may not depend on a package of its own name")
    todo = list(roots)
    seen: dict[tuple, dict] = {}
    while todo:
        p = todo.pop()
        key = (p.get("name"), p.get("version"), p.get("source"))
        if key in seen:
            continue
        source = p.get("source")
        if p not in roots and not (
                isinstance(source, str) and (p.get("checksum") or source.startswith("git+"))):
            raise Refused(f"{AUDIT_PACKAGE} is built from {json.dumps(p.get('name'), ensure_ascii=True)[:80]}, "
                          f"a path or workspace crate whose code {LOCK} does not pin")
        if p not in roots and source.startswith("git+") and not (
                PINNED_GIT.fullmatch(source)):
            raise Refused(f"{AUDIT_PACKAGE} is built from {json.dumps(p.get('name'), ensure_ascii=True)[:80]}, "
                          f"a git package whose commit {LOCK} does not pin")
        seen[key] = p
        for dep in p.get("dependencies", []):
            todo.extend(resolve(dep))
    return sorted(
        " ".join(json.dumps(p.get(k), ensure_ascii=True) for k in ("name", "version", "source", "checksum"))
        for p in seen.values())


def entries(base: str, merged: str) -> list[str]:
    result = []
    before_files, after_files = whole_files(base), whole_files(merged)
    for path in sorted(set(before_files) | set(after_files)):
        if before_files.get(path) != after_files.get(path):
            if path in before_files:
                result.append(f"-\t{path}\t{before_files[path]}")
            if path in after_files:
                result.append(f"+\t{path}\t{after_files[path]}")
    before_lock = collections.Counter(lock_lines(blob(base, LOCK)))
    after_lock = collections.Counter(lock_lines(blob(merged, LOCK)))
    for line in sorted((before_lock - after_lock).elements()):
        result.append(f"-\t{LOCK}\t{line}")
    for line in sorted((after_lock - before_lock).elements()):
        result.append(f"+\t{LOCK}\t{line}")
    for path in WATCHED:
        before = collections.Counter(lines_of(path, blob(base, path)))
        after = collections.Counter(lines_of(path, blob(merged, path)))
        for line in sorted((before - after).elements()):
            result.append(f"-\t{path}\t{line}")
        for line in sorted((after - before).elements()):
            result.append(f"+\t{path}\t{line}")
    before = collections.Counter(manifest_lines(blob(base, ROOT_MANIFEST)))
    after = collections.Counter(manifest_lines(blob(merged, ROOT_MANIFEST)))
    for line in sorted((before - after).elements()):
        result.append(f"-\t{ROOT_MANIFEST}\t{line}")
    for line in sorted((after - before).elements()):
        result.append(f"+\t{ROOT_MANIFEST}\t{line}")
    for e in result:
        check_entry(e)
    return sorted(result)


ENTRY = re.compile(r"[-+]\t([^\t\n\r]+)\t([^\n\r]+)")
WHOLE = re.compile(r"sha256:[0-9a-f]{64}")


def check_entry(e: str) -> None:
    """Every entry, before it is printed: one line, a plain path, and for a
    whole-file entry exactly the digest."""
    m = ENTRY.fullmatch(e)
    if not m or not PLAIN_PATH.fullmatch(m.group(1)):
        raise Refused("an entry does not have the form +/-, a plain path, a value: "
                      + e.encode("ascii", "backslashreplace").decode()[:120])
    path, value = m.groups()
    named = path in WATCHED or path in (LOCK, ROOT_MANIFEST)
    if not named and not WHOLE.fullmatch(value):
        raise Refused(f"the entry for {path} is not a whole-file digest")
    if named and WHOLE.fullmatch(value) and path not in WATCHED:
        raise Refused(f"the entry for {path} looks like a whole-file digest")


def digest(lines: list[str]) -> str:
    return hashlib.sha256("".join(f"{e}\n" for e in lines).encode(
        "utf-8", errors="surrogateescape")).hexdigest()


# .gitattributes settings that cannot change what a checkout writes or a
# merge produces: diff drivers (the scripts here pass --no-ext-diff and
# --no-textconv), export-ignore, linguist hints, whitespace, delta, and
# turning text conversion off. Not `!text`: unspecified, a checkout falls
# back to core.autocrlf (on by default in Git for Windows).
ATTR_OK = re.compile(r"(-|!)?(diff|export-ignore|whitespace|delta|linguist-[A-Za-z0-9-]+)(=\S*)?"
                     r"|-text|-merge|binary")

# The root .gitattributes must turn text conversion off for every file, so
# no checkout (core.autocrlf, core.eol) rewrites the bytes the audit pinned:
# an include_bytes! blob with LF bytes in it gains a CR before each.
NO_CONVERSION = "* -text"


def attributes_problem(path: str, data: bytes) -> str | None:
    # Git stops reading at a NUL byte, skips a line of 2048 bytes or more and
    # a whole file of 100 MiB or more (one of exactly 100 MiB still passes
    # GitHub's push limit), so what it reads can differ from the lines
    # checked here. Only a small file of short printable ASCII lines is read
    # alike; keep the size limit.
    if len(data) > 65536:
        return f"{path}: over 64 KiB"
    for n, raw in enumerate(data.split(b"\n"), 1):
        if len(raw) >= 1024:
            return f"{path}:{n}: a line of 1024 bytes or more, which git may skip"
        if any(b not in b"\t\r" and not 0x20 <= b < 0x7f for b in raw):
            return f"{path}:{n}: a byte outside printable ASCII, which git may read differently (a NUL ends what it reads)"
    for n, line in enumerate(text(data).split("\n"), 1):
        line = line.strip(" \t\r")
        if not line or line.startswith("#"):
            continue
        if line.startswith("[attr]"):
            return f"{path}:{n}: macro attribute definitions are not allowed"
        if line.startswith('"'):
            return f"{path}:{n}: quoted patterns are not allowed"
        for attr in line.split()[1:]:
            if not ATTR_OK.fullmatch(attr):
                return (f"{path}:{n}: attribute {attr!r} can change what a checkout or a "
                        "merge writes, so the audit would not see the code that is built")
    return None


# Build output cargo reads back as up to date: a committed target/ (any
# case: macOS file systems fold it) or a compiled crate anywhere.
BUILD_DIRS = {".fingerprint", "incremental"}
# Objects and libraries are refused with them: a link attribute or
# argument could pull one in without its bytes being in any digest.
BUILD_SUFFIXES = (".rlib", ".rmeta", ".a", ".o", ".obj", ".lib", ".so", ".dylib", ".dll")


# Names cargo, rustup or git read, spelled as they read them. A checkout on
# a case-insensitive file system (macOS, Windows) reads `cargo.toml` or
# `.cargo/Config` as these, files the audit on Linux never opens.
READ_NAMES = {n.lower(): n for n in (
    "Cargo.toml", "Cargo.lock", ".cargo", "config", "config.toml", "rust-toolchain",
    "rust-toolchain.toml", ".gitattributes", "target", "build.rs")}


def name_problem(path: bytes, seen: dict[str, str]) -> str | None:
    """Why PATH could be read as another file on some checkout, or None.
    SEEN maps each case-folded path (and directory) so far to its spelling."""
    name = os.fsdecode(path)
    if not PLAIN_PATH.fullmatch(name) or any(p.endswith(".") for p in name.split("/")):
        return ("has a name with a character outside [A-Za-z0-9._/-] or a part ending in "
                "'.', which some file systems read as another name")
    if name.lower().endswith(".rs") and name != name.lower():
        return ("is a Rust file with a capital letter in its path: cargo and rustc find "
                "src/lib.rs, src/main.rs, src/bin, tests, build.rs and modules by name, "
                "so a case-insensitive checkout can build it as a file the audit here never treats as one")
    parts = name.split("/")
    for p in parts:
        exact = READ_NAMES.get(p.lower())
        if exact is not None and p != exact:
            return f"is spelled like {exact!r} in another case, which a case-insensitive checkout reads as it"
    for i in range(1, len(parts) + 1):
        prefix = "/".join(parts[:i])
        other = seen.setdefault(prefix.lower(), prefix)
        if other != prefix:
            return f"differs from {other!r} only in case: a case-insensitive checkout writes one over the other"
    return None


def build_output(path: bytes) -> str | None:
    parts = os.fsdecode(path).split("/")
    if parts[0].lower() == "target":
        return "committed build output (target/)"
    if any(p in BUILD_DIRS for p in parts[:-1]) or parts[-1].lower().endswith(BUILD_SUFFIXES):
        return "compiled build output or a linkable object"
    return None



def cargo_config(path: bytes) -> str | None:
    """Why PATH is a cargo config other than the one watched, or None.
    Cargo reads `.cargo/config` ahead of `.cargo/config.toml`, and every
    `.cargo` directory above the one it runs in; only the watched root file
    is compared, so any other is refused here as well as by the audit."""
    name = os.fsdecode(path)
    parts = name.split("/")
    if len(parts) >= 2 and parts[-2] == ".cargo" and parts[-1] in ("config", "config.toml") \
            and name != CARGO_CONFIG:
        return f"is a cargo config: only {CARGO_CONFIG} at the workspace root is allowed"
    return None


def extract(tree: str, dest: str) -> int:
    if not os.path.isdir(dest) or os.listdir(dest):
        print(f"unsafe-review-change: {dest} must be an empty directory", file=sys.stderr)
        return 2
    listing = subprocess.run(["git", "ls-tree", "-r", "-z", "--full-tree", tree],
                             env=GIT_ENV, capture_output=True, check=True).stdout
    files = []
    seen: dict[str, str] = {}
    for record in listing.split(b"\0"):
        if not record:
            continue
        meta, path = record.split(b"\t", 1)
        problem = name_problem(path, seen)
        if problem:
            shown = path.decode("utf-8", "backslashreplace").encode("ascii", "backslashreplace").decode()
            print(f"unsafe-review-change: {shown[:200]!r} {problem}", file=sys.stderr)
            return 3
        mode, kind, oid = meta.split(b" ")
        if kind != b"blob" or mode == b"120000":
            continue  # symbolic links and submodules
        if not mode.startswith(b"100"):
            print(f"unsafe-review-change: {os.fsdecode(path)!r} has file mode "
                  f"{mode.decode()}", file=sys.stderr)
            return 3
        # Git checks out any 100xxx blob (100664 from old trees too) as a
        # regular file, so the audit must see it as one.
        files.append((path, oid.decode(), int(mode, 8) & 0o111 != 0))
        output = build_output(path)
        if output:
            print(f"unsafe-review-change: {os.fsdecode(path)!r} is {output}: cargo "
                  "would link it instead of compiling the code the audit reads", file=sys.stderr)
            return 3
        config = cargo_config(path)
        if config:
            print(f"unsafe-review-change: {os.fsdecode(path)!r} {config}", file=sys.stderr)
            return 3
    converts = True
    for path, oid, _ in files:
        if path == b".gitattributes" or path.endswith(b"/.gitattributes"):
            data = subprocess.run(["git", "cat-file", "blob", oid], env=GIT_ENV,
                                  capture_output=True, check=True).stdout
            problem = attributes_problem(os.fsdecode(path), data)
            if problem:
                print(f"unsafe-review-change: {problem}", file=sys.stderr)
                return 3
            if path == b".gitattributes" and NO_CONVERSION in (
                    line.rstrip("\r") for line in text(data).split("\n")):
                converts = False
    if converts:
        print(f"unsafe-review-change: the root .gitattributes has no line {NO_CONVERSION!r}, so a "
              "checkout with core.autocrlf or core.eol set (Git for Windows by default) can "
              "rewrite files the audit pinned", file=sys.stderr)
        return 3
    batch = subprocess.Popen(["git", "cat-file", "--batch"], env=GIT_ENV,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    root = os.path.realpath(dest)
    for path, oid, executable in files:
        target = os.path.realpath(os.path.join(root, os.fsdecode(path)))
        if not target.startswith(root + os.sep):
            raise SystemExit(f"unsafe-review-change: path escapes {dest}: {path!r}")
        batch.stdin.write(f"{oid}\n".encode())
        batch.stdin.flush()
        header = batch.stdout.readline().split()
        size = int(header[2])
        data = batch.stdout.read(size)
        batch.stdout.read(1)
        try:
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with open(target, "wb") as f:
                f.write(data)
            os.chmod(target, 0o755 if executable else 0o644)
        except OSError as e:
            # Never leave a partial tree behind a status the caller ignores.
            print(f"unsafe-review-change: cannot write {os.fsdecode(path)!r}: "
                  f"{e.strerror}", file=sys.stderr)
            batch.kill()
            return 2
    batch.stdin.close()
    return 0 if batch.wait() == 0 else 2


def sanitize(width: int, first: int = 0, last: int = 0) -> int:
    data = text(sys.stdin.buffer.read())
    if first:
        # Lines FIRST to LAST (0: to the end), numbered from the raw text, so
        # no line tool ever reads the PR's bytes (a NUL ends a line in some).
        raw = data.split("\n")
        if data.endswith("\n"):
            raw.pop()
        end = last or len(raw)
        data = "".join(f"{n:6d}  {raw[n - 1]}\n" for n in range(first, min(end, len(raw)) + 1))
    out = []
    for ch in data:
        if ch == "\n":
            out.append(ch)
        elif ch == "\t":
            out.append("<TAB>")
        elif "\udc80" <= ch <= "\udcff":  # a byte that is not UTF-8
            out.append(f"<0x{ord(ch) - 0xDC00:02X}>")
        elif not (" " <= ch <= "~"):
            out.append(f"<U+{ord(ch):04X}>")
        else:
            out.append(ch)
    # Cut every line to WIDTH columns, each further piece indented, so no
    # text the terminal wraps can start a line of its own.
    lines = []
    for line in "".join(out).split("\n"):
        lines.append(line[:width])
        rest = line[width:]
        while rest:
            lines.append("  " + rest[:width - 2])
            rest = rest[width - 2:]
    sys.stdout.buffer.write("\n".join(lines).encode("ascii"))
    return 0


def read_entries(path: str) -> list[str]:
    with open(path, "rb") as f:
        return [e for e in text(f.read()).split("\n") if e]


def state(rev: str) -> list[str]:
    """Every watched line at REV as `FILE<TAB>LINE`: what the entries of a
    change from REV are the difference of."""
    out = [f"{path}\t{h}" for path, h in whole_files(rev).items()]
    out += [f"{LOCK}\t{line}" for line in lock_lines(blob(rev, LOCK))]
    for path in WATCHED:
        out += [f"{path}\t{line}" for line in lines_of(path, blob(rev, path))]
    out += [f"{ROOT_MANIFEST}\t{line}" for line in manifest_lines(blob(rev, ROOT_MANIFEST))]
    return out


def covers(needed_path: str, state_path: str, signed_paths: list[str]) -> int:
    """How many of the needed entries the signed tags leave uncovered. A tag
    counts only as a whole: each of its entries must be one this change
    makes, or hold in what merging leaves (a `+` line the merge result has,
    a `-` line it lacks), as when a stacked parent signed with it has
    merged. So a signature is never split: a PR making part of a signed
    change (half a refactor, the new line of a key rotation without
    dropping the old one) is not covered by it, and neither is a PR that
    undoes part of a signed change while using the rest. Holding is judged
    on the merge result, not the base: on the base, a `+` line this change
    removes would still seem to hold."""
    needed = collections.Counter(read_entries(needed_path))
    merged = collections.Counter(read_entries(state_path))
    for entry, n in needed.items():
        merged[entry[2:]] += n if entry[0] == "+" else -n
    def holds(entry: str) -> bool:
        sign, rest = entry[0], entry[2:]
        return (merged[rest] > 0) == (sign == "+")
    signed = []
    for p in signed_paths:
        tag = collections.Counter(read_entries(p))
        if all(n <= needed[e] or holds(e) for e, n in tag.items()):
            signed.append(tag)
    missing = 0
    for entry, n in needed.items():
        best = max((c[entry] for c in signed), default=0)
        missing += max(0, n - best)
    print(missing)
    return 0


def main(argv: list[str]) -> int:
    if len(argv) == 4 and argv[1] == "extract":
        return extract(argv[2], argv[3])
    if len(argv) == 3 and argv[1] == "digest-file":
        with open(argv[2], "rb") as f:
            print(hashlib.sha256(f.read()).hexdigest())
        return 0
    if len(argv) in (2, 3, 5) and argv[1] == "sanitize":
        nums = argv[2:] or ["80"]
        if not all(n.isascii() and n.isdigit() for n in nums) or (len(nums) == 3 and int(nums[1]) < 1):
            print(__doc__.split("\n\n")[1], file=sys.stderr)
            return 2
        width = max(20, min(int(nums[0]), 1000))
        return sanitize(width, *(int(n) for n in nums[1:]))
    if len(argv) >= 4 and argv[1] == "covers":
        return covers(argv[2], argv[3], argv[4:])
    if len(argv) == 3 and argv[1] == "state":
        try:
            sys.stdout.write("".join(f"{line}\n" for line in state(argv[2])))
        except Refused as e:
            print(f"unsafe-review-change: {e}", file=sys.stderr)
            return 3
        return 0
    if len(argv) not in (3, 4) or (len(argv) == 4 and argv[3] not in ("entries", "digest")):
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    try:
        lines = entries(argv[1], argv[2])
    except Refused as e:
        print(f"unsafe-review-change: {e}", file=sys.stderr)
        return 3
    if len(argv) == 4 and argv[3] == "digest":
        print(digest(lines))
    else:
        sys.stdout.write("".join(f"{e}\n" for e in lines))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
