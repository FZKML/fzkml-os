//! `fzkml-deps-ledger`: checks the dependency ledger (KOS-009,
//! docs/DEPENDENCY-POLICY.md) and generates compliance/dependencies.md.
//!
//! ```text
//! fzkml-deps-ledger check               ledger matches the repository; report is up to date
//! fzkml-deps-ledger write               rewrite compliance/dependencies.md
//! fzkml-deps-ledger tool-version NAME   print the ledger's version of a CI tool
//! ```
//!
//! Run from the repository root. `check` exits 1 on any violation and 2 on
//! usage or I/O errors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::{Command, ExitCode};

use serde_json::Value as Json;
use toml::{Table, Value};

const LEDGER: &str = "compliance/dependencies.toml";
const REPORT: &str = "compliance/dependencies.md";
const TOOLCHAIN: &str = "rust-toolchain.toml";
const PINS: &str = "tools/qemu/pins.json";
const DENY: &str = "deny.toml";
const WORKFLOWS: &str = ".github/workflows";
const ROLES: &[&str] = &["guest", "guest-test", "host-tool"];
const BUILD_HOST: &str = "build-host";
const DEV: &str = "dev";
const NOT_BUILT: &str = "not built";
/// Target conditions under which a crate is built only for host-side tests.
/// A dependency gated on one of these is classed `dev`, whatever its kind.
/// `cargo metadata --filter-platform` cannot evaluate such custom cfgs, so it
/// keeps their edges whenever another kind (e.g. a dev-dependency on the same
/// crate) keeps the dependency in the graph.
const TEST_ONLY_CFGS: &[&str] = &["cfg(loom)"];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["check"] => check(),
        ["write"] => report().and_then(|text| {
            fs::write(REPORT, text).map_err(|e| format!("{REPORT}: {e}"))?;
            println!("wrote {REPORT}");
            Ok(0)
        }),
        ["tool-version", name] => tool_version(name),
        _ => Err("usage: fzkml-deps-ledger check|write|tool-version NAME".into()),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("fzkml-deps-ledger: {e}");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------

fn read(path: &str) -> Result<String> {
    fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn read_toml(path: &str) -> Result<Table> {
    read(path)?
        .parse::<Table>()
        .map_err(|e| format!("{path}: {e}"))
}

/// The tables of an array-of-tables, e.g. every `[[crate]]`.
fn entries<'a>(t: &'a Table, key: &str) -> Vec<&'a Table> {
    t.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_table).collect())
        .unwrap_or_default()
}

fn text<'a>(t: &'a Table, key: &str) -> &'a str {
    t.get(key).and_then(Value::as_str).unwrap_or("")
}

fn strings(t: &Table, key: &str) -> BTreeSet<String> {
    t.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug)]
struct Pkg {
    name: String,
    version: String,
    license: String,
    proc_macro: bool,
    /// Declared dependencies on registry crates: (name, requirement, kind).
    declared: Vec<(String, String, String)>,
}

#[derive(Debug)]
struct Meta {
    packages: BTreeMap<String, Pkg>,
    members: Vec<String>,
    /// Resolved edges: package id -> [(dependency id, kinds)].
    edges: BTreeMap<String, Vec<(String, Vec<String>)>>,
}

fn metadata(platform: Option<&str>) -> Result<Meta> {
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.args(["metadata", "--format-version", "1", "--locked"]);
    if let Some(p) = platform {
        cmd.args(["--filter-platform", p]);
    }
    let out = cmd.output().map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let m: Json = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let s = |v: &Json| v.as_str().unwrap_or("").to_string();

    let mut packages = BTreeMap::new();
    for p in m["packages"].as_array().ok_or("no packages")? {
        let declared = p["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["path"].is_null())
            .map(|d| {
                let kind = d["kind"].as_str().unwrap_or("normal").to_string();
                (s(&d["name"]), s(&d["req"]), kind)
            })
            .collect();
        let proc_macro = p["targets"].as_array().into_iter().flatten().any(|t| {
            t["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|k| k == "proc-macro"))
        });
        packages.insert(
            s(&p["id"]),
            Pkg {
                name: s(&p["name"]),
                version: s(&p["version"]),
                license: s(&p["license"]),
                proc_macro,
                declared,
            },
        );
    }
    let members = m["workspace_members"]
        .as_array()
        .ok_or("no workspace_members")?
        .iter()
        .map(s)
        .collect();
    let mut edges = BTreeMap::new();
    for n in m["resolve"]["nodes"].as_array().ok_or("no resolve nodes")? {
        let deps = n["deps"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                let kinds = d["dep_kinds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|k| edge_kind(k["kind"].as_str(), k["target"].as_str()))
                    .collect();
                (s(&d["pkg"]), kinds)
            })
            .collect();
        edges.insert(s(&n["id"]), deps);
    }
    Ok(Meta {
        packages,
        members,
        edges,
    })
}

/// Kind of a resolved dependency edge, as `classify` reads it.
fn edge_kind(kind: Option<&str>, target: Option<&str>) -> String {
    if target.is_some_and(|t| TEST_ONLY_CFGS.contains(&t)) {
        return DEV.to_string();
    }
    kind.unwrap_or("normal").to_string()
}

impl Meta {
    fn id_of(&self, name: &str) -> Option<&str> {
        self.members
            .iter()
            .find(|id| self.packages[*id].name == name)
            .map(String::as_str)
    }

    fn is_member(&self, id: &str) -> bool {
        self.members.iter().any(|m| m == id)
    }
}

/// Class of every package reachable from a workspace crate, computed per
/// target platform. A package can have several classes.
fn classify(ledger: &Table, all: &Meta) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut classes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut by_target: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for w in entries(ledger, "workspace") {
        by_target
            .entry(text(w, "target"))
            .or_default()
            .push((text(w, "name"), text(w, "role")));
    }
    for (target, roots) in by_target {
        if target.is_empty() {
            continue;
        }
        let meta = metadata(Some(target))?;
        for (name, role) in roots {
            let Some(root) = meta.id_of(name) else {
                continue;
            };
            let mut seen = BTreeSet::new();
            let mut stack = vec![(root.to_string(), role.to_string())];
            while let Some((id, class)) = stack.pop() {
                if !seen.insert((id.clone(), class.clone())) {
                    continue;
                }
                if !meta.is_member(&id) {
                    classes.entry(id.clone()).or_default().insert(class.clone());
                }
                for (dep, kinds) in meta.edges.get(&id).into_iter().flatten() {
                    let proc_macro = all.packages.get(dep).is_some_and(|p| p.proc_macro);
                    for kind in kinds {
                        let next = if kind == "build" || proc_macro || class == BUILD_HOST {
                            BUILD_HOST
                        } else if kind == "dev" || class == DEV {
                            DEV
                        } else {
                            class.as_str()
                        };
                        stack.push((dep.clone(), next.to_string()));
                    }
                }
            }
        }
    }
    Ok(classes)
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// The version without SemVer build metadata (`1.2.3+spec-1.1.0` -> `1.2.3`).
fn base_version(v: &str) -> &str {
    v.split('+').next().unwrap_or(v)
}

/// `=x.y.z` and nothing else.
fn exact_pin(req: &str) -> bool {
    req.strip_prefix('=').is_some_and(|v| {
        let parts: Vec<&str> = v.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn check_workspace(ledger: &Table, meta: &Meta, problems: &mut Vec<String>) -> Result<()> {
    let deny = read_toml(DENY)?;
    let graph_targets = deny
        .get("graph")
        .and_then(Value::as_table)
        .map(|g| strings(g, "targets"))
        .unwrap_or_default();
    let mut listed = BTreeSet::new();
    for w in entries(ledger, "workspace") {
        let name = text(w, "name");
        if !listed.insert(name) {
            problems.push(format!(
                "{LEDGER}: workspace crate '{name}' is listed twice"
            ));
        }
        if !ROLES.contains(&text(w, "role")) {
            problems.push(format!(
                "{LEDGER}: workspace crate '{name}' needs a role, one of {ROLES:?}"
            ));
        }
        let target = text(w, "target");
        if !graph_targets.contains(target) {
            problems.push(format!(
                "{LEDGER}: workspace crate '{name}' has target '{target}', which is not in {DENY} [graph] targets"
            ));
        }
        if meta.id_of(name).is_none() {
            problems.push(format!(
                "{LEDGER}: '{name}' is not a workspace crate; remove the entry"
            ));
        }
    }
    for id in &meta.members {
        let name = &meta.packages[id].name;
        if !listed.contains(name.as_str()) {
            problems.push(format!(
                "workspace crate '{name}' is not in {LEDGER}; add a [[workspace]] entry with its role and target"
            ));
        }
    }
    Ok(())
}

fn check_crates(ledger: &Table, meta: &Meta, problems: &mut Vec<String>) {
    // name -> (resolved versions, users)
    let mut used: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for member in &meta.members {
        let pkg = &meta.packages[member];
        for (dep, req, kind) in &pkg.declared {
            if !exact_pin(req) {
                problems.push(format!(
                    "{}: {kind} dependency '{dep}' has requirement '{req}'; pin it exactly as \"={}\"",
                    pkg.name,
                    req.trim_start_matches(['^', '~', '=', ' '])
                ));
            }
            let entry = used.entry(dep.as_str()).or_default();
            entry.1.insert(pkg.name.as_str());
            for (id, _) in meta.edges.get(member).into_iter().flatten() {
                if meta.packages[id].name == *dep {
                    // SemVer build metadata (`+spec-1.1.0`) is not part of
                    // the version's identity, and `=x.y.z` cannot name it.
                    entry.0.insert(base_version(&meta.packages[id].version));
                }
            }
        }
    }

    let mut listed = BTreeSet::new();
    for c in entries(ledger, "crate") {
        let name = text(c, "name");
        if !listed.insert(name) {
            problems.push(format!("{LEDGER}: crate '{name}' is listed twice"));
        }
        for k in ["version", "purpose", "admitted"] {
            if text(c, k).trim().is_empty() {
                problems.push(format!("{LEDGER}: crate '{name}' has no '{k}'"));
            }
        }
        let Some((versions, users)) = used.get(name) else {
            problems.push(format!(
                "{LEDGER}: crate '{name}' is not a direct dependency of any workspace crate; remove the entry"
            ));
            continue;
        };
        let version = text(c, "version");
        if versions.len() != 1 || !versions.contains(version) {
            problems.push(format!(
                "{LEDGER}: crate '{name}' is listed at {version}, but Cargo.lock resolves {versions:?}"
            ));
        }
        let listed_users = strings(c, "used-by");
        let users: BTreeSet<String> = users.iter().map(|u| u.to_string()).collect();
        if listed_users != users {
            problems.push(format!(
                "{LEDGER}: crate '{name}' lists used-by {listed_users:?}, but it is used by {users:?}"
            ));
        }
    }
    for (name, (_, users)) in &used {
        if !listed.contains(name) {
            problems.push(format!(
                "dependency '{name}' (used by {}) is not in {LEDGER}; add a reviewed [[crate]] entry in the same PR",
                users.iter().copied().collect::<Vec<_>>().join(", ")
            ));
        }
    }
}

fn check_toolchain(ledger: &Table, problems: &mut Vec<String>) -> Result<()> {
    let file = read_toml(TOOLCHAIN)?;
    let actual = file
        .get("toolchain")
        .and_then(Value::as_table)
        .ok_or(format!("{TOOLCHAIN}: no [toolchain]"))?;
    let Some(listed) = ledger.get("toolchain").and_then(Value::as_table) else {
        problems.push(format!("{LEDGER}: no [toolchain] entry"));
        return Ok(());
    };
    if text(listed, "channel") != text(actual, "channel") {
        problems.push(format!(
            "{LEDGER}: toolchain channel is '{}', but {TOOLCHAIN} has '{}'",
            text(listed, "channel"),
            text(actual, "channel")
        ));
    }
    for k in ["components", "targets"] {
        if strings(listed, k) != strings(actual, k) {
            problems.push(format!(
                "{LEDGER}: toolchain {k} {:?} differ from {TOOLCHAIN} {:?}",
                strings(listed, k),
                strings(actual, k)
            ));
        }
    }
    Ok(())
}

/// `name=version` for every package pins.json installs.
fn pinned_packages(pins: &Json) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(p) = pins["qemu"]["package"].as_str() {
        out.insert(p.to_string());
    }
    for fw in pins["firmware"].as_object().into_iter().flatten() {
        if let Some(p) = fw.1["package"].as_str() {
            out.insert(p.to_string());
        }
    }
    out
}

fn check_packages(ledger: &Table, problems: &mut Vec<String>) -> Result<()> {
    let pins: Json = serde_json::from_str(&read(PINS)?).map_err(|e| format!("{PINS}: {e}"))?;
    let pinned = pinned_packages(&pins);
    let mut listed = BTreeSet::new();
    for p in entries(ledger, "package") {
        let name = text(p, "name");
        for k in ["version", "kind", "scope", "purpose", "admitted"] {
            if text(p, k).trim().is_empty() {
                problems.push(format!("{LEDGER}: package '{name}' has no '{k}'"));
            }
        }
        listed.insert(format!("{name}={}", text(p, "version")));
    }
    for p in pinned.difference(&listed) {
        problems.push(format!(
            "{PINS} installs '{p}', which is not in {LEDGER} at that version"
        ));
    }
    for p in listed.difference(&pinned) {
        problems.push(format!(
            "{LEDGER}: package '{p}' is not what {PINS} installs; update or remove the entry"
        ));
    }
    Ok(())
}

/// Every `uses:` value in the workflows, with the file it is in.
fn workflow_uses() -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut files: Vec<_> = fs::read_dir(WORKFLOWS)
        .map_err(|e| format!("{WORKFLOWS}: {e}"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "yml" || e == "yaml"))
        .collect();
    files.sort();
    for f in files {
        let body = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        for line in body.lines() {
            let line = line.trim_start().trim_start_matches("- ").trim_start();
            if let Some(v) = line.strip_prefix("uses:") {
                let v = v
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches(['"', '\'']);
                out.push((f.display().to_string(), v.to_string()));
            }
        }
    }
    Ok(out)
}

fn check_actions(ledger: &Table, problems: &mut Vec<String>) -> Result<()> {
    let listed: BTreeSet<(&str, &str)> = entries(ledger, "action")
        .into_iter()
        .map(|a| (text(a, "name"), text(a, "commit")))
        .collect();
    let mut used = BTreeSet::new();
    for (file, uses) in workflow_uses()? {
        if uses.starts_with("./") {
            continue;
        }
        let Some((name, rev)) = uses.split_once('@') else {
            problems.push(format!("{file}: '{uses}' is not pinned to a commit"));
            continue;
        };
        if rev.len() != 40 || !rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            problems.push(format!(
                "{file}: '{uses}' must be pinned to a full commit SHA"
            ));
        } else if !listed.contains(&(name, rev)) {
            problems.push(format!(
                "{file}: action '{name}@{rev}' is not in {LEDGER}; add a reviewed [[action]] entry"
            ));
        }
        used.insert((name.to_string(), rev.to_string()));
    }
    for a in entries(ledger, "action") {
        let key = (text(a, "name").to_string(), text(a, "commit").to_string());
        if !used.contains(&key) {
            problems.push(format!(
                "{LEDGER}: action '{}@{}' is not used by any workflow; remove the entry",
                key.0, key.1
            ));
        }
        for k in ["version", "admitted"] {
            if text(a, k).trim().is_empty() {
                problems.push(format!("{LEDGER}: action '{}' has no '{k}'", key.0));
            }
        }
    }
    Ok(())
}

fn check_tools(ledger: &Table, problems: &mut Vec<String>) {
    for t in entries(ledger, "tool") {
        for k in ["name", "version", "install", "purpose", "admitted"] {
            if text(t, k).trim().is_empty() {
                problems.push(format!("{LEDGER}: tool '{}' has no '{k}'", text(t, "name")));
            }
        }
    }
}

fn check() -> Result<u8> {
    let ledger = read_toml(LEDGER)?;
    let meta = metadata(None)?;
    let mut problems = Vec::new();
    check_workspace(&ledger, &meta, &mut problems)?;
    check_crates(&ledger, &meta, &mut problems);
    check_toolchain(&ledger, &mut problems)?;
    check_packages(&ledger, &mut problems)?;
    check_actions(&ledger, &mut problems)?;
    check_tools(&ledger, &mut problems);

    let generated = render(&ledger, &meta)?;
    if read(REPORT).unwrap_or_default() != generated {
        problems.push(format!(
            "{REPORT} is out of date; run `cargo run -p fzkml-deps-ledger -- write` and commit the result"
        ));
    }

    println!(
        "{} packages in Cargo.lock, {} direct crate dependencies, {} actions, {} system packages",
        meta.packages.len() - meta.members.len(),
        entries(&ledger, "crate").len(),
        entries(&ledger, "action").len(),
        entries(&ledger, "package").len()
    );
    if problems.is_empty() {
        println!("dependency ledger: ok");
        Ok(0)
    } else {
        for p in &problems {
            println!("violation: {p}");
        }
        Ok(1)
    }
}

fn tool_version(name: &str) -> Result<u8> {
    let ledger = read_toml(LEDGER)?;
    let tool = entries(&ledger, "tool")
        .into_iter()
        .find(|t| text(t, "name") == name)
        .ok_or(format!("{LEDGER}: no [[tool]] named '{name}'"))?;
    println!("{}", text(tool, "version"));
    Ok(0)
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn report() -> Result<String> {
    render(&read_toml(LEDGER)?, &metadata(None)?)
}

fn render(ledger: &Table, meta: &Meta) -> Result<String> {
    let classes = classify(ledger, meta)?;
    let direct: BTreeSet<(&str, &str)> = entries(ledger, "crate")
        .into_iter()
        .map(|c| (text(c, "name"), text(c, "version")))
        .collect();
    let mut out = String::new();
    let mut line = |s: &str| {
        out.push_str(s);
        out.push('\n');
    };

    line("# Dependency ledger report (KOS-009)");
    line("");
    line("Generated by `cargo run -p fzkml-deps-ledger -- write` from");
    line("[`dependencies.toml`](dependencies.toml), `Cargo.lock`, `rust-toolchain.toml`");
    line("and `tools/qemu/pins.json`. Do not edit; `fzkml-deps-ledger check` fails if");
    line("this file is out of date. The rules are in");
    line("[`docs/DEPENDENCY-POLICY.md`](../docs/DEPENDENCY-POLICY.md).");
    line("");

    let third_party: Vec<(&String, &Pkg)> = meta
        .packages
        .iter()
        .filter(|(id, _)| !meta.is_member(id))
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, _) in &third_party {
        match classes.get(*id) {
            Some(set) => set
                .iter()
                .for_each(|c| *counts.entry(c.as_str()).or_default() += 1),
            None => *counts.entry(NOT_BUILT).or_default() += 1,
        }
    }
    line("## Summary");
    line("");
    line(&format!(
        "{} third-party crates in `Cargo.lock`, {} of them direct dependencies.",
        third_party.len(),
        direct.len()
    ));
    line("");
    line("| Class | Crates | Meaning |");
    line("|---|---|---|");
    for (class, meaning) in [
        (
            "guest",
            "Linked into code that runs on the target machine (kernel, loaders)",
        ),
        (
            "guest-test",
            "Linked into test images that boot under QEMU; never shipped",
        ),
        (
            "host-tool",
            "Linked into a host tool (CI, harness, audits); never in a guest image",
        ),
        (
            BUILD_HOST,
            "Runs on the build host only: a proc macro, a build script, or their dependencies",
        ),
        (DEV, "Used only by host-side tests"),
        (
            NOT_BUILT,
            "In `Cargo.lock` for other platforms only (e.g. wasm, Windows); never compiled here",
        ),
    ] {
        line(&format!(
            "| `{class}` | {} | {meaning} |",
            counts.get(class).copied().unwrap_or(0)
        ));
    }
    line("");
    line("A crate in more than one class is counted once per class.");
    line("");

    line("## Workspace crates");
    line("");
    line("| Crate | Role | Target |");
    line("|---|---|---|");
    for w in entries(ledger, "workspace") {
        line(&format!(
            "| `{}` | `{}` | `{}` |",
            text(w, "name"),
            text(w, "role"),
            text(w, "target")
        ));
    }
    line("");

    line("## Direct dependencies");
    line("");
    line("Each is pinned with an exact `=x.y.z` requirement and was reviewed in the PR");
    line("that added its ledger entry.");
    line("");
    line("| Crate | Version | Used by | Purpose | Admitted |");
    line("|---|---|---|---|---|");
    for c in entries(ledger, "crate") {
        let users: Vec<String> = strings(c, "used-by")
            .iter()
            .map(|u| format!("`{u}`"))
            .collect();
        line(&format!(
            "| `{}` | {} | {} | {} | {} |",
            text(c, "name"),
            text(c, "version"),
            users.join(", "),
            cell(text(c, "purpose")),
            cell(text(c, "admitted"))
        ));
    }
    line("");

    line("## Every third-party crate");
    line("");
    line("| Crate | Version | Licence | Class | Direct |");
    line("|---|---|---|---|---|");
    let mut rows: Vec<(&Pkg, String)> = third_party
        .iter()
        .map(|(id, p)| {
            let class = classes
                .get(*id)
                .map(|s| {
                    s.iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_else(|| format!("`{NOT_BUILT}`"));
            (*p, class)
        })
        .collect();
    rows.sort_by(|a, b| (&a.0.name, &a.0.version).cmp(&(&b.0.name, &b.0.version)));
    for (p, class) in rows {
        line(&format!(
            "| `{}` | {} | {} | {class} | {} |",
            p.name,
            p.version,
            cell(&p.license),
            if direct.contains(&(p.name.as_str(), base_version(&p.version))) {
                "yes"
            } else {
                ""
            }
        ));
    }
    line("");

    line("## Toolchain");
    line("");
    if let Some(t) = ledger.get("toolchain").and_then(Value::as_table) {
        let list = |k| strings(t, k).into_iter().collect::<Vec<_>>().join(", ");
        line("| Channel | Components | Targets | Source | Admitted |");
        line("|---|---|---|---|---|");
        line(&format!(
            "| {} | {} | {} | {} | {} |",
            text(t, "channel"),
            list("components"),
            list("targets"),
            cell(text(t, "source")),
            cell(text(t, "admitted"))
        ));
    }
    line("");

    line("## Emulator and firmware");
    line("");
    line("Installed from Ubuntu 24.04 packages for boot tests only. None of these ships");
    line("in, or is linked into, an FZKML OS image. File hashes are checked by");
    line("`fzkml-qemu` before every run.");
    line("");
    let pins: Json = serde_json::from_str(&read(PINS)?).map_err(|e| format!("{PINS}: {e}"))?;
    line("| Package | Version | Kind | Scope | Files (SHA-256) | Purpose | Admitted |");
    line("|---|---|---|---|---|---|---|");
    for p in entries(ledger, "package") {
        let name = text(p, "name");
        let files: Vec<String> = pins["firmware"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, fw)| {
                fw["package"]
                    .as_str()
                    .is_some_and(|s| s.split('=').next() == Some(name))
            })
            .flat_map(|(_, fw)| fw["files"].as_object().into_iter().flatten())
            .map(|(_, f)| {
                format!(
                    "`{}` `{}`",
                    f["path"].as_str().unwrap_or(""),
                    f["sha256"].as_str().unwrap_or("")
                )
            })
            .collect();
        line(&format!(
            "| `{name}` | {} | {} | {} | {} | {} | {} |",
            text(p, "version"),
            text(p, "kind"),
            text(p, "scope"),
            if files.is_empty() {
                "—".to_string()
            } else {
                files.join("<br>")
            },
            cell(text(p, "purpose")),
            cell(text(p, "admitted"))
        ));
    }
    line("");

    line("## GitHub Actions");
    line("");
    line("| Action | Commit | Version | Admitted |");
    line("|---|---|---|---|");
    for a in entries(ledger, "action") {
        line(&format!(
            "| `{}` | `{}` | {} | {} |",
            text(a, "name"),
            text(a, "commit"),
            text(a, "version"),
            cell(text(a, "admitted"))
        ));
    }
    line("");

    line("## CI tools");
    line("");
    line("| Tool | Version | Installed with | Purpose | Admitted |");
    line("|---|---|---|---|---|");
    for t in entries(ledger, "tool") {
        line(&format!(
            "| `{}` | {} | `{}` | {} | {} |",
            text(t, "name"),
            text(t, "version"),
            text(t, "install"),
            cell(text(t, "purpose")),
            cell(text(t, "admitted"))
        ));
    }
    line("");

    line("## Model assets");
    line("");
    line("None yet. Each one will be listed with its source, licence and SHA-256 when");
    line("it is first used.");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{edge_kind, exact_pin};

    #[test]
    fn edge_kinds() {
        assert_eq!(edge_kind(None, None), "normal");
        assert_eq!(edge_kind(Some("build"), None), "build");
        assert_eq!(edge_kind(Some("dev"), None), "dev");
        assert_eq!(edge_kind(None, Some("cfg(unix)")), "normal");
        // Built only under RUSTFLAGS="--cfg loom", for host tests.
        assert_eq!(edge_kind(None, Some("cfg(loom)")), "dev");
        assert_eq!(edge_kind(Some("build"), Some("cfg(loom)")), "dev");
    }

    #[test]
    fn exact_pins() {
        assert!(exact_pin("=1.0.157"));
        assert!(!exact_pin("^1.0.157"));
        assert!(!exact_pin("1.0.157"));
        assert!(!exact_pin("=1.0"));
        assert!(!exact_pin("=1.0.0-rc.1"));
        assert!(!exact_pin(">=1.0.0, <2"));
        assert!(!exact_pin("*"));
    }
}
