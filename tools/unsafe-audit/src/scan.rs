//! Finds unsafe sites in one source file.
//!
//! A site is identified by crate, file, enclosing item path, kind and a
//! digest of its tokens, not by line number. Moving code around does not
//! change the inventory; changing what an unsafe site does, does.

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::ToTokens;
use sha2::{Digest, Sha256};
use syn::visit::{self, Visit};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Site {
    pub(crate) krate: String,
    pub(crate) file: String,
    pub(crate) item: String,
    pub(crate) kind: String,
    pub(crate) digest: String,
    /// Not part of the identity; used for messages only.
    pub(crate) line: usize,
    /// Last line of the tokens the digest covers; with `line`, the span the
    /// sign-off script shows. Not part of the identity.
    pub(crate) end_line: usize,
    /// Files whose bytes the digest covers (`include_str!`/`include_bytes!`).
    pub(crate) includes: Vec<String>,
}

impl Site {
    pub(crate) fn inventory_line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.krate, self.file, self.item, self.kind, self.digest
        )
    }

    pub(crate) fn location(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }

    /// The inventory line, then the first and last line of the site and the
    /// files it includes, tab-separated: what `sites` prints.
    pub(crate) fn sites_line(&self) -> String {
        let mut s = format!(
            "{}\t{}\t{}",
            self.inventory_line(),
            self.line,
            self.end_line
        );
        for f in &self.includes {
            s.push('\t');
            s.push_str(f);
        }
        s
    }
}

/// The first and last source line any of TOKENS comes from (0, 0 when
/// none has a line: tokens made up by the scanner).
fn line_range(tokens: &TokenStream) -> (usize, usize) {
    let mut lines = Vec::new();
    collect_lines(tokens, &mut lines);
    match (lines.iter().min(), lines.iter().max()) {
        (Some(&lo), Some(&hi)) => (lo, hi),
        _ => (0, 0),
    }
}

fn collect_lines(tokens: &TokenStream, out: &mut Vec<usize>) {
    for t in tokens.clone() {
        let spans = match &t {
            TokenTree::Group(g) => {
                collect_lines(&g.stream(), out);
                vec![g.span_open(), g.span_close()]
            }
            t => vec![t.span()],
        };
        for span in spans {
            out.extend(
                [span.start().line, span.end().line]
                    .into_iter()
                    .filter(|&l| l > 0),
            );
        }
    }
}

/// Reads a file named by `include_str!`/`include_bytes!` in a site, as a
/// path relative to the workspace root; `None` when it is not a plain,
/// regular file inside the workspace.
pub(crate) type ReadIncluded<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

pub(crate) fn scan_file(
    krate: &str,
    file: &str,
    text: &str,
    read: ReadIncluded<'_>,
) -> Result<Vec<Site>, String> {
    let ast = parse_rust(text).map_err(|e| {
        let at = e.span().start();
        format!("{file}:{}:{}: cannot parse: {e}", at.line, at.column + 1)
    })?;
    let mut s = Scanner {
        krate,
        file,
        read,
        path: Vec::new(),
        sites: Vec::new(),
    };
    for attr in &ast.attrs {
        if is_allow_unsafe_code(attr) {
            s.push(
                "crate-allow-unsafe-code",
                attr.span_start(),
                attr.to_token_stream(),
            );
        }
    }
    s.visit_file(&ast);
    Ok(s.sites)
}

/// TEXT parsed as a file, refusing a first line rustc and syn could read
/// differently. rustc drops a first line starting with `#!` as a shebang
/// unless the next token (after Rust whitespace and comments) is `[`; syn
/// keeps it when the next character after any Unicode whitespace is `[`.
/// So `#!<NO-BREAK SPACE>[allow(x)] /*` is a shebang to rustc but an
/// attribute and a comment hiding the whole file to syn. Only `#![` (an
/// inner attribute to both) may start a file.
fn parse_rust(text: &str) -> syn::Result<syn::File> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    if body.starts_with("#!") && !body.starts_with("#![") {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "a first line starting with `#!` but not `#![` (a shebang) is not allowed: rustc and the scan could read it differently",
        ));
    }
    syn::parse_file(text)
}

/// Every out-of-line `mod NAME;` in a file, with the files rustc would load
/// for it (`NAME.rs` or `NAME/mod.rs` below the file's module directory).
/// DIR_OWNER: the file is a crate root or a `mod.rs`, so its children sit
/// next to it rather than in a directory named after it. A `#[path]` module
/// is left out: the scan refuses it on its own.
pub(crate) fn module_files(
    file: &str,
    text: &str,
    dir_owner: bool,
) -> Result<Vec<(usize, [String; 2])>, String> {
    let ast = parse_rust(text).map_err(|e| format!("{file}: cannot parse: {e}"))?;
    let (dir, stem) = match file.rsplit_once('/') {
        Some((d, f)) => (d.to_string(), f.trim_end_matches(".rs").to_string()),
        None => (String::new(), file.trim_end_matches(".rs").to_string()),
    };
    let base = if dir_owner {
        dir
    } else if dir.is_empty() {
        stem
    } else {
        format!("{dir}/{stem}")
    };
    let mut m = Modules {
        dirs: vec![base],
        found: Vec::new(),
    };
    m.visit_file(&ast);
    Ok(m.found)
}

struct Modules {
    /// The module directory of each enclosing inline module, innermost last.
    dirs: Vec<String>,
    found: Vec<(usize, [String; 2])>,
}

impl<'ast> Visit<'ast> for Modules {
    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        if i.attrs.iter().any(|a| {
            let n = path_name(a.path());
            n == "path" || (n == "cfg_attr" && has_path_assign(&a.meta.to_token_stream()))
        }) && i.content.is_none()
        {
            return;
        }
        let dir = self.dirs.last().cloned().unwrap_or_default();
        let name = ident_name(&i.ident);
        let here = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if i.content.is_none() {
            self.found.push((
                i.span_start().start().line,
                [format!("{here}.rs"), format!("{here}/mod.rs")],
            ));
        } else {
            self.dirs.push(here);
            visit::visit_item_mod(self, i);
            self.dirs.pop();
        }
    }
}

trait SpanStart {
    fn span_start(&self) -> Span;
}

impl<T: ToTokens> SpanStart for T {
    fn span_start(&self) -> Span {
        self.to_token_stream()
            .into_iter()
            .next()
            .map_or_else(Span::call_site, |t| t.span())
    }
}

struct Scanner<'a> {
    krate: &'a str,
    file: &'a str,
    read: ReadIncluded<'a>,
    path: Vec<String>,
    sites: Vec<Site>,
}

impl Scanner<'_> {
    fn push(&mut self, kind: &str, span: Span, tokens: TokenStream) {
        // A site's digest covers its tokens, so whatever they read in must be
        // part of it too: the bytes of each file `include_str!` or
        // `include_bytes!` names (`global_asm!(include_str!("boot.s"))`).
        // Anything that cannot be pinned that way is refused: `include!`,
        // `env!`, a computed path, or an include inside a macro, where the
        // path is resolved against wherever the macro is expanded.
        let mut hasher = Sha256::new();
        hasher.update(tokens.to_string().as_bytes());
        let mut includes = Vec::new();
        if !kind.starts_with("forbidden:") && contains_macro_call(&tokens, INCLUDE_DATA) {
            let pinned = if matches!(kind, "macro-def" | "unsafe-in-macro") {
                None
            } else {
                self.included(&tokens)
            };
            match pinned {
                Some(files) => {
                    for (path, bytes) in files {
                        if ASM_MACROS.contains(&kind)
                            && asm_directive(&String::from_utf8_lossy(&bytes)).is_some()
                        {
                            self.push("forbidden:asm-file-directive", span, tokens.clone());
                        }
                        hasher.update(b"\0");
                        hasher.update(path.as_bytes());
                        hasher.update(b"\0");
                        hasher.update(Sha256::digest(&bytes));
                        includes.push(path);
                    }
                }
                None => self.push("forbidden:include", span, tokens.clone()),
            }
        }
        let digest = hasher.finalize();
        let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        let item = if self.path.is_empty() {
            "(crate)".to_string()
        } else {
            plain_text(&self.path.join("::"))
        };
        let (lo, hi) = line_range(&tokens);
        let line = span.start().line;
        includes.sort();
        includes.dedup();
        self.sites.push(Site {
            krate: self.krate.to_string(),
            file: self.file.to_string(),
            item,
            kind: kind.to_string(),
            digest: hex,
            line: if lo == 0 { line } else { line.min(lo) },
            end_line: hi.max(line),
            includes,
        });
    }

    /// Unsafe attributes on an item. Each site digests the attribute and
    /// CONTEXT, what the attribute makes unsafe: a fn's signature, a
    /// static's type and value, or the whole item.
    fn attrs(&mut self, attrs: &[syn::Attribute], context: &TokenStream) {
        for a in attrs {
            let mut tokens = a.to_token_stream();
            tokens.extend(context.clone());
            let name = path_name(a.path());
            // Edition 2024 spells these `#[unsafe(no_mangle)]` and so on.
            if name == "unsafe" {
                let inner = match &a.meta {
                    syn::Meta::List(l) => l.tokens.clone().into_iter().next().map_or_else(
                        || "?".into(),
                        |t| match t {
                            TokenTree::Ident(i) => ident_name(&i),
                            t => t.to_string(),
                        },
                    ),
                    _ => "?".into(),
                };
                self.push(&format!("unsafe-attr:{inner}"), a.span_start(), tokens);
            } else if name == "cfg_attr" && contains_ident(&a.meta.to_token_stream(), UNSAFE_ATTRS)
            {
                self.push("unsafe-attr:cfg_attr", a.span_start(), tokens);
            } else if matches!(
                name.as_str(),
                "no_mangle" | "export_name" | "link_section" | "naked"
            ) {
                self.push(&format!("unsafe-attr:{name}"), a.span_start(), tokens);
            }
        }
    }

    /// Every file the include macros in TOKENS read, with its bytes, or
    /// `None` if any data macro there cannot be pinned to a plain file next
    /// to this source file.
    fn included(&self, tokens: &TokenStream) -> Option<Vec<(String, Vec<u8>)>> {
        let mut out = Vec::new();
        let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
        for (i, t) in tts.iter().enumerate() {
            match t {
                TokenTree::Ident(id) if INCLUDE_DATA.contains(&ident_name(id).as_str()) => {
                    if !matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                        continue;
                    }
                    if !matches!(ident_name(id).as_str(), "include_str" | "include_bytes") {
                        return None;
                    }
                    let Some(TokenTree::Group(g)) = tts.get(i + 2) else {
                        return None;
                    };
                    let lit = syn::parse2::<syn::LitStr>(g.stream()).ok()?.value();
                    if lit.is_empty()
                        || lit.starts_with('/')
                        || lit.split('/').any(|c| c == ".." || c.is_empty())
                    {
                        return None;
                    }
                    let path = match self.file.rsplit_once('/') {
                        Some((dir, _)) => format!("{dir}/{lit}"),
                        None => lit,
                    };
                    let bytes = (self.read)(&path)?;
                    out.push((path, bytes));
                }
                TokenTree::Group(g) => out.extend(self.included(&g.stream())?),
                _ => {}
            }
        }
        Some(out)
    }

    fn named<F: FnOnce(&mut Self)>(&mut self, name: String, f: F) {
        self.path.push(name);
        f(self);
        self.path.pop();
    }
}

/// An identifier as the compiler resolves it: `r#include` names `include`.
fn ident_name(i: &proc_macro2::Ident) -> String {
    let s = i.to_string();
    match s.strip_prefix("r#") {
        Some(bare) => bare.to_string(),
        None => s,
    }
}

fn path_name(p: &syn::Path) -> String {
    p.segments
        .last()
        .map(|s| ident_name(&s.ident))
        .unwrap_or_default()
}

/// An attribute `attrs` records as a site: `#[unsafe(..)]`, a `cfg_attr`
/// that can produce one, or a pre-2024 spelling of one.
fn is_unsafe_attr(a: &syn::Attribute) -> bool {
    let name = path_name(a.path());
    name == "unsafe"
        || (name == "cfg_attr" && contains_ident(&a.meta.to_token_stream(), UNSAFE_ATTRS))
        || matches!(
            name.as_str(),
            "no_mangle" | "export_name" | "link_section" | "naked"
        )
}

/// Identifiers a static under an unsafe attribute may use in its type and
/// value: primitive types, literals' keywords and the pinned include macros.
/// A name (a const, a const fn, a type) would make what the symbol or
/// section holds depend on code outside the site's digest.
const PLAIN_DATA_IDENTS: &[&str] = &[
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "bool",
    "char",
    "str",
    "as",
    "true",
    "false",
    "mut",
    "static",
    "include_bytes",
    "include_str",
];

fn plain_data(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().all(|t| match t {
        TokenTree::Ident(i) => PLAIN_DATA_IDENTS.contains(&ident_name(&i).as_str()),
        TokenTree::Group(g) => plain_data(&g.stream()),
        _ => true,
    })
}

const ASM_MACROS: &[&str] = &["asm", "global_asm", "naked_asm"];

/// A `const` operand of an assembly macro that is not a literal. Its value
/// is pasted into the assembly text, so a named const would let code
/// outside the site's digest change the instructions.
fn asm_operands_bad(operands: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = operands.clone().into_iter().collect();
    for op in tts.split(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ',')) {
        if let Some(TokenTree::Ident(k)) = op.first()
            && ident_name(k) == "const"
        {
            let value = &op[1..];
            let literal = match value {
                [TokenTree::Literal(_)] => true,
                [TokenTree::Punct(m), TokenTree::Literal(_)] => m.as_char() == '-',
                _ => false,
            };
            if !literal {
                return true;
            }
        }
    }
    false
}

/// Any assembly macro call in TOKENS with a `const` operand that is not a
/// literal (also inside macro bodies, which the visitor never parses).
fn asm_const_named(tokens: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) if ASM_MACROS.contains(&ident_name(id).as_str()) => {
            matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                && matches!(tts.get(i + 2), Some(TokenTree::Group(g))
                    if asm_operands_bad(&g.stream()) || asm_const_named(&g.stream()))
        }
        TokenTree::Group(g) => asm_const_named(&g.stream()),
        _ => false,
    })
}

fn is_allow_unsafe_code(a: &syn::Attribute) -> bool {
    matches!(a.style, syn::AttrStyle::Inner(_))
        && matches!(path_name(a.path()).as_str(), "allow" | "expect")
        && a.meta.to_token_stream().to_string().contains("unsafe_code")
}

/// Site kinds that `check` rejects outright: each one lets the compiler read
/// code this scanner never sees, or hides what a macro expands to.
pub(crate) const FORBIDDEN_KINDS: &[&str] = &[
    "forbidden:path-attr",
    "forbidden:include",
    "forbidden:extern-crate",
    "forbidden:macro-indirection",
    "forbidden:macro-rename",
    "forbidden:feature",
    "forbidden:unparsed",
    "forbidden:asm-const",
    "forbidden:static-value",
    "forbidden:unsafe-in-macro-rules",
    "forbidden:asm-file-directive",
    "forbidden:mod-in-macro",
    "forbidden:link",
    "forbidden:unsafe-attr-in-macro",
    "forbidden:macro-in-macro",
    "forbidden:macro-tt",
    "forbidden:macro-ident",
    "forbidden:debugger-visualizer",
];

/// Macros that read a file or the build environment into the code. Inside a
/// site, only `include_str!`/`include_bytes!` of a plain path are allowed,
/// and the file's bytes become part of the site's digest.
const INCLUDE_DATA: &[&str] = &[
    "include",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
];

/// Built-in macros that compile code the scan cannot see, or unsafe
/// assembly. They may not be imported under another name.
const HAZARD_MACROS: &[&str] = &[
    "include",
    "include_str",
    "include_bytes",
    "asm",
    "global_asm",
    "naked_asm",
];

/// Attribute names that are unsafe to apply (`#[unsafe(..)]` and the
/// pre-2024 spellings), also looked for inside `cfg_attr`.
const UNSAFE_ATTRS: &[&str] = &[
    "unsafe",
    "no_mangle",
    "export_name",
    "link_section",
    "naked",
];

fn contains_ident(tokens: &TokenStream, names: &[&str]) -> bool {
    tokens.clone().into_iter().any(|t| match t {
        TokenTree::Ident(i) => names.contains(&ident_name(&i).as_str()),
        TokenTree::Group(g) => contains_ident(&g.stream(), names),
        _ => false,
    })
}

/// Assembler text that could read a file the site's digest does not cover:
/// `.incbin` or `.include` (any letter case), `.altmacro` (which changes
/// how macro text is put together), or a statement whose first word comes
/// from a macro argument (`\\x`), the one way to build a directive's name
/// from pieces. `.macro`, `.irp` and `.rept` stay usable: their text is all
/// in the site.
fn asm_directive(text: &str) -> Option<String> {
    // A carriage return or other control character can end a statement
    // where the split below does not look.
    if let Some(c) = text
        .chars()
        .find(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Some(format!("a control character (U+{:04X})", c as u32));
    }
    // An operand placeholder (`{x}`, filled from `sym`, `const` or a named
    // argument) can put a directive's name together.
    if text.contains(".{") {
        return Some("a directive name from a placeholder (.{)".to_string());
    }
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    for (i, _) in lower.match_indices('.') {
        let word: String = b[i + 1..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
            .map(|c| *c as char)
            .collect();
        if matches!(word.as_str(), "incbin" | "include" | "altmacro") {
            return Some(format!(".{word}"));
        }
    }
    for statement in text.split(['\n', ';', '\r']) {
        let mut rest = statement.trim_start();
        // Labels (`name:`, also `name:insn`) come first.
        loop {
            let word = rest
                .split(|c: char| c.is_whitespace() || c == ',')
                .next()
                .unwrap_or("");
            match word.find(':') {
                Some(k) => rest = rest[k + 1..].trim_start(),
                None => break,
            }
        }
        let first = rest
            .split(|c: char| c.is_whitespace() || c == ',')
            .next()
            .unwrap_or("");
        if first.contains('\\') {
            return Some(format!(
                "a statement starting with a macro argument ({first})"
            ));
        }
        if first.contains('{') {
            return Some(format!("a statement starting with a placeholder ({first})"));
        }
    }
    None
}

/// In the arguments of every assembly macro call in TOKENS: a string with
/// a file directive, or a macro call other than `include_str!` (pinned)
/// and `cfg!`, which could put such a directive together (`concat!`).
fn asm_text_bad(tokens: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) if ASM_MACROS.contains(&ident_name(id).as_str()) => {
            matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                && matches!(tts.get(i + 2), Some(TokenTree::Group(g)) if asm_args_bad(&g.stream()))
        }
        TokenTree::Group(g) => asm_text_bad(&g.stream()),
        _ => false,
    })
}

fn asm_args_bad(args: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = args.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Literal(l) => syn::parse2::<syn::LitStr>(TokenTree::Literal(l.clone()).into())
            .is_ok_and(|s| asm_directive(&s.value()).is_some()),
        TokenTree::Ident(id) => {
            matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                && !matches!(ident_name(id).as_str(), "include_str" | "cfg")
        }
        TokenTree::Group(g) => asm_args_bad(&g.stream()),
        _ => false,
    })
}

/// Whether a source file names `include`, `include_str` or `include_bytes`
/// anywhere, called or not (strings and comments aside): the audit's own source
/// may not, since the file read in would not be one the check watches.
pub(crate) fn reads_in_files(text: &str) -> Result<bool, String> {
    let tokens: TokenStream = text
        .parse()
        .map_err(|e| format!("cannot tokenize: {e:?}"))?;
    Ok(contains_ident(
        &tokens,
        &["include", "include_str", "include_bytes"],
    ))
}

/// A call `NAME!` of one of NAMES, anywhere in the stream.
fn contains_macro_call(tokens: &TokenStream, names: &[&str]) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) => {
            names.contains(&ident_name(id).as_str())
                && matches!(tts.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        }
        TokenTree::Group(g) => contains_macro_call(&g.stream(), names),
        _ => false,
    })
}

/// `NAME(..)` anywhere in the stream, as in `cfg_attr(x, feature(..))`.
fn contains_call(tokens: &TokenStream, name: &str) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) => {
            ident_name(id) == name
                && matches!(tts.get(i + 1), Some(TokenTree::Group(g))
                    if g.delimiter() == proc_macro2::Delimiter::Parenthesis)
        }
        TokenTree::Group(g) => contains_call(&g.stream(), name),
        _ => false,
    })
}

/// Whether a `macro_rules!` matcher binds a fragment of kind KIND
/// (`$x:tt`, `$x:ident`), at any depth.
fn has_fragment(tokens: &TokenStream, kind: &str) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Punct(p) if p.as_char() == '$' => {
            matches!(tts.get(i + 1), Some(TokenTree::Ident(_)))
                && matches!(tts.get(i + 2), Some(TokenTree::Punct(c)) if c.as_char() == ':')
                && matches!(tts.get(i + 3), Some(TokenTree::Ident(f)) if ident_name(f) == kind)
        }
        TokenTree::Group(g) => has_fragment(&g.stream(), kind),
        _ => false,
    })
}

/// Whether any arm's matcher (the group before `=>`) of a `macro_rules!`
/// holds a `!`.
fn matcher_has_bang(arms: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = arms.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| {
        matches!(t, TokenTree::Group(g) if contains_punct(&g.stream(), '!'))
            && matches!(tts.get(i + 1), Some(TokenTree::Punct(e)) if e.as_char() == '=')
            && matches!(tts.get(i + 2), Some(TokenTree::Punct(a)) if a.as_char() == '>')
    })
}

fn contains_punct(tokens: &TokenStream, c: char) -> bool {
    tokens.clone().into_iter().any(|t| match t {
        TokenTree::Punct(p) => p.as_char() == c,
        TokenTree::Group(g) => contains_punct(&g.stream(), c),
        _ => false,
    })
}

fn contains_dollar(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|t| match t {
        TokenTree::Punct(p) => p.as_char() == '$',
        TokenTree::Group(g) => contains_dollar(&g.stream()),
        _ => false,
    })
}

/// Crates every toolchain provides; `extern crate` of anything else could load
/// a prebuilt library from a `-L` search path.
const SYSROOT_CRATES: &[&str] = &["core", "alloc", "std", "test", "proc_macro"];

/// `path` followed by a lone `=`, anywhere in the stream: the `#[path = ..]`
/// attribute, also inside `cfg_attr` or written inside a macro.
fn has_path_assign(tokens: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) => {
            ident_name(id) == "path"
                && matches!(tts.get(i + 1), Some(TokenTree::Punct(p))
                    if p.as_char() == '=' && p.spacing() == proc_macro2::Spacing::Alone)
        }
        TokenTree::Group(g) => has_path_assign(&g.stream()),
        _ => false,
    })
}

/// What a macro's tokens may hide from the scanner: an `include` anywhere,
/// a `mod` anywhere (syn leaves macro tokens unparsed, so a `mod x;` there
/// would load a file no module rule sees), a macro called through a
/// metavariable (`$m!`, `$($m)*!`), an attribute built from one (`#[$a]`,
/// or `# $a` whose brackets come from the call), the name of an assembly or
/// include macro handed on as a token instead of called, a `link(..)`, or
/// an unsafe attribute. Each check works on one token stream, so a call and
/// a body could each hold half of a construct none of them sees whole: an
/// attribute passed in from the call to a `static` in the body, say.
fn macro_hazard(tokens: &TokenStream) -> Option<&'static str> {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (i, t) in tts.iter().enumerate() {
        match t {
            TokenTree::Ident(id) if ident_name(id) == "include" => {
                return Some("forbidden:include");
            }
            TokenTree::Ident(id) if ident_name(id) == "mod" => {
                return Some("forbidden:mod-in-macro");
            }
            // A macro an expansion defines is never read by the scan, and can
            // take `unsafe` from the outer call: `mk!(unsafe)` with a body
            // `macro_rules! raw { ($e:expr) => { $u { $e } } }`.
            TokenTree::Ident(id) if ident_name(id) == "macro_rules" => {
                return Some("forbidden:macro-in-macro");
            }
            // `$( .. ) SEP op !`, with a separator of any length (`::` is two
            // tokens here): a repetition ends in `*`, `+` or `?`, and a `!`
            // right after one calls a macro whose name the repetition pastes.
            TokenTree::Punct(p)
                if p.as_char() == '!'
                    && i > 0
                    && matches!(&tts[i - 1], TokenTree::Punct(o) if matches!(o.as_char(), '*' | '+' | '?')) =>
            {
                return Some("forbidden:macro-indirection");
            }
            TokenTree::Ident(id) if HAZARD_MACROS.contains(&ident_name(id).as_str()) => {
                let called = matches!(tts.get(i + 1), Some(TokenTree::Punct(b)) if b.as_char() == '!')
                    && matches!(tts.get(i + 2), Some(TokenTree::Group(_)));
                if !called {
                    return Some("forbidden:macro-indirection");
                }
            }
            TokenTree::Ident(id) if ident_name(id) == "link" => {
                if matches!(tts.get(i + 1), Some(TokenTree::Group(g))
                    if g.delimiter() == proc_macro2::Delimiter::Parenthesis)
                {
                    return Some("forbidden:link");
                }
            }
            // `use` with a metavariable in its tree (`use core::arch::$i as
            // $n`, `use $p as n`) imports or renames a name the call chose:
            // an assembly macro under a name no check knows.
            TokenTree::Ident(id) if ident_name(id) == "use" => {
                let tree: TokenStream = tts[i + 1..]
                    .iter()
                    .take_while(|t| !matches!(t, TokenTree::Punct(s) if s.as_char() == ';'))
                    .cloned()
                    .collect();
                if contains_dollar(&tree) {
                    return Some("forbidden:macro-rename");
                }
            }
            TokenTree::Ident(id) if ident_name(id) == "extern" => {
                if matches!(tts.get(i + 1), Some(TokenTree::Ident(c)) if ident_name(c) == "crate") {
                    return Some("forbidden:extern-crate");
                }
            }
            TokenTree::Punct(p) if p.as_char() == '$' => {
                if matches!(tts.get(i + 2), Some(TokenTree::Punct(b)) if b.as_char() == '!')
                    && matches!(tts.get(i + 1), Some(TokenTree::Ident(_)))
                {
                    return Some("forbidden:macro-indirection");
                }
                // `$( .. ) sep? op` then `!`: a repetition expands to the
                // macro's name.
                if let Some(TokenTree::Group(_)) = tts.get(i + 1) {
                    let is_op = |t: Option<&TokenTree>| matches!(t, Some(TokenTree::Punct(o)) if matches!(o.as_char(), '*' | '+' | '?'));
                    let k = if is_op(tts.get(i + 2)) {
                        i + 3
                    } else if is_op(tts.get(i + 3)) {
                        i + 4
                    } else {
                        i + 2
                    };
                    if matches!(tts.get(k), Some(TokenTree::Punct(b)) if b.as_char() == '!') {
                        return Some("forbidden:macro-indirection");
                    }
                }
            }
            TokenTree::Punct(p) if p.as_char() == '#' => {
                let mut j = i + 1;
                if matches!(tts.get(j), Some(TokenTree::Punct(b)) if b.as_char() == '!') {
                    j += 1;
                }
                // Brackets that come from a metavariable (`# $a`) make an
                // attribute no check here reads.
                if !matches!(tts.get(j), Some(TokenTree::Group(g))
                    if g.delimiter() == proc_macro2::Delimiter::Bracket)
                {
                    return Some("forbidden:macro-indirection");
                }
                if let Some(TokenTree::Group(g)) = tts.get(j)
                    && g.delimiter() == proc_macro2::Delimiter::Bracket
                {
                    if contains_ident(&g.stream(), UNSAFE_ATTRS) {
                        return Some("forbidden:unsafe-attr-in-macro");
                    }
                    // A metavariable anywhere in an attribute, also inside
                    // `cfg_attr(.., $p = "x")`, can turn it into `path`.
                    if contains_dollar(&g.stream()) {
                        return Some("forbidden:macro-indirection");
                    }
                    if has_path_assign(&g.stream()) {
                        return Some("forbidden:path-attr");
                    }
                    if contains_call(&g.stream(), "link") {
                        return Some("forbidden:link");
                    }
                    if contains_call(&g.stream(), "debugger_visualizer") {
                        return Some("forbidden:debugger-visualizer");
                    }
                }
            }
            TokenTree::Group(g) => {
                if let Some(k) = macro_hazard(&g.stream()) {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// The `unsafe` keyword, an assembly macro (which needs no `unsafe` in some
/// positions), an unsafe attribute (edition 2021 spells them without
/// `unsafe`), or a `macro_rules`, anywhere in a macro's tokens. The
/// `macro_rules` match only makes such a call a site, so it is never
/// skipped; `macro_hazard` refuses it (`forbidden:macro-in-macro`).
fn contains_unsafe(tokens: &TokenStream) -> bool {
    contains_ident(tokens, UNSAFE_CODE) || contains_ident(tokens, &["macro_rules"])
}

/// What makes code unsafe in a macro's tokens: the `unsafe` keyword, an
/// assembly macro or an unsafe attribute's name.
const UNSAFE_CODE: &[&str] = &[
    "unsafe",
    "asm",
    "global_asm",
    "naked_asm",
    "no_mangle",
    "export_name",
    "link_section",
    "naked",
];

/// TEXT with every character outside printable ASCII, and `\\`, escaped
/// (`\\t`, `\\n`, `\\u{..}`): a name can hold a string literal
/// (`impl W<{ "..".len() }>`), and a tab or newline in it would split the
/// inventory line into fields or lines the PR chose.
pub(crate) fn plain_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if (' '..='~').contains(&c) && c != '\\' {
            out.push(c);
        } else {
            out.extend(c.escape_default());
        }
    }
    out
}

fn type_name(t: &syn::Type) -> String {
    t.to_token_stream().to_string().replace(' ', "")
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        self.attrs(&i.attrs, &i.to_token_stream());
        if i.unsafety.is_some() {
            self.push("unsafe-mod", i.span_start(), i.to_token_stream());
        }
        self.named(ident_name(&i.ident), |s| visit::visit_item_mod(s, i));
    }

    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        self.named(ident_name(&i.sig.ident), |s| {
            s.attrs(&i.attrs, &i.sig.to_token_stream());
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_fn(s, i);
        });
    }

    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.named(ident_name(&i.sig.ident), |s| {
            s.attrs(&i.attrs, &i.sig.to_token_stream());
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_impl_item_fn(s, i);
        });
    }

    fn visit_trait_item_fn(&mut self, i: &'ast syn::TraitItemFn) {
        self.named(ident_name(&i.sig.ident), |s| {
            s.attrs(&i.attrs, &i.sig.to_token_stream());
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_trait_item_fn(s, i);
        });
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        self.attrs(&i.attrs, &i.to_token_stream());
        let name = match &i.trait_ {
            Some((_, path, _)) => format!(
                "<impl {} for {}>",
                path.to_token_stream().to_string().replace(' ', ""),
                type_name(&i.self_ty)
            ),
            None => format!("<impl {}>", type_name(&i.self_ty)),
        };
        self.named(name, |s| {
            if i.unsafety.is_some() {
                // The whole impl: its where clause and its safe items are
                // what the unsafe contract is about.
                s.push("unsafe-impl", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_impl(s, i);
        });
    }

    fn visit_item_trait(&mut self, i: &'ast syn::ItemTrait) {
        self.attrs(&i.attrs, &i.to_token_stream());
        self.named(ident_name(&i.ident), |s| {
            if i.unsafety.is_some() {
                s.push("unsafe-trait", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_trait(s, i);
        });
    }

    fn visit_item_foreign_mod(&mut self, i: &'ast syn::ItemForeignMod) {
        self.attrs(&i.attrs, &i.to_token_stream());
        self.named("<extern>".into(), |s| {
            s.push("extern-block", i.span_start(), i.to_token_stream());
            visit::visit_item_foreign_mod(s, i);
        });
    }

    fn visit_item_static(&mut self, i: &'ast syn::ItemStatic) {
        self.named(ident_name(&i.ident), |s| {
            s.attrs(&i.attrs, &i.to_token_stream());
            if i.attrs.iter().any(is_unsafe_attr)
                && !(plain_data(&i.ty.to_token_stream()) && plain_data(&i.expr.to_token_stream()))
            {
                s.push(
                    "forbidden:static-value",
                    i.span_start(),
                    i.to_token_stream(),
                );
            }
            if matches!(i.mutability, syn::StaticMutability::Mut(_)) {
                s.push("static-mut", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_static(s, i);
        });
    }

    fn visit_attribute(&mut self, a: &'ast syn::Attribute) {
        let name = path_name(a.path());
        let meta = a.meta.to_token_stream();
        if name == "path" || (name == "cfg_attr" && has_path_assign(&meta)) {
            self.push("forbidden:path-attr", a.span_start(), a.to_token_stream());
        }
        // Language features need a nightly toolchain and can bring syntax
        // the parser keeps as unparsed tokens (`macro` 2.0, for one).
        if name == "feature" || (name == "cfg_attr" && contains_call(&meta, "feature")) {
            self.push("forbidden:feature", a.span_start(), a.to_token_stream());
        }
        // `#[link(name = "../x/libfw.a", modifiers = "+verbatim")]` links a
        // committed file whose bytes no digest covers; a plain name a search
        // path supplies is no better. Linking anything is refused.
        if name == "link" || contains_call(&meta, "link") {
            self.push("forbidden:link", a.span_start(), a.to_token_stream());
        }
        // `#![debugger_visualizer(gdb_script_file = "../docs/x.py")]` copies a
        // file no digest covers into the binary, where gdb may run it as
        // Python; `natvis_file` hands one to the linker. Refused like `link`.
        if name == "debugger_visualizer" || contains_call(&meta, "debugger_visualizer") {
            self.push(
                "forbidden:debugger-visualizer",
                a.span_start(),
                a.to_token_stream(),
            );
        }
        visit::visit_attribute(self, a);
    }

    fn visit_use_rename(&mut self, r: &'ast syn::UseRename) {
        if HAZARD_MACROS.contains(&ident_name(&r.ident).as_str()) {
            self.push(
                "forbidden:macro-rename",
                r.span_start(),
                r.to_token_stream(),
            );
        }
        visit::visit_use_rename(self, r);
    }

    fn visit_item_macro(&mut self, i: &'ast syn::ItemMacro) {
        // A `macro_rules!` body can expand into an unsafe block anywhere, so
        // every definition is a site: changing a body changes the inventory.
        if let Some(name) = &i.ident
            && path_name(&i.mac.path) == "macro_rules"
        {
            self.path.push(format!("{}!", ident_name(name)));
            self.push("macro-def", i.span_start(), i.mac.tokens.clone());
            self.path.pop();
        }
        visit::visit_item_macro(self, i);
    }

    fn visit_item_extern_crate(&mut self, i: &'ast syn::ItemExternCrate) {
        if !SYSROOT_CRATES.contains(&ident_name(&i.ident).as_str()) {
            self.push(
                "forbidden:extern-crate",
                i.span_start(),
                i.to_token_stream(),
            );
        }
        visit::visit_item_extern_crate(self, i);
    }

    // syn keeps syntax it does not parse (`macro` 2.0, `safe fn`, unstable
    // forms) as raw tokens, and the visitor never looks inside them.
    fn visit_item(&mut self, i: &'ast syn::Item) {
        if let syn::Item::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_item(self, i);
    }

    fn visit_expr(&mut self, i: &'ast syn::Expr) {
        if let syn::Expr::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_expr(self, i);
    }

    fn visit_pat(&mut self, i: &'ast syn::Pat) {
        if let syn::Pat::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_pat(self, i);
    }

    fn visit_type(&mut self, i: &'ast syn::Type) {
        if let syn::Type::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_type(self, i);
    }

    fn visit_foreign_item(&mut self, i: &'ast syn::ForeignItem) {
        if let syn::ForeignItem::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_foreign_item(self, i);
    }

    fn visit_impl_item(&mut self, i: &'ast syn::ImplItem) {
        if let syn::ImplItem::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_impl_item(self, i);
    }

    fn visit_trait_item(&mut self, i: &'ast syn::TraitItem) {
        if let syn::TraitItem::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_trait_item(self, i);
    }

    fn visit_type_param_bound(&mut self, i: &'ast syn::TypeParamBound) {
        if let syn::TypeParamBound::Verbatim(t) = i {
            self.push("forbidden:unparsed", i.span_start(), t.clone());
        }
        visit::visit_type_param_bound(self, i);
    }

    fn visit_expr_unsafe(&mut self, i: &'ast syn::ExprUnsafe) {
        self.push("unsafe-block", i.span_start(), i.to_token_stream());
        visit::visit_expr_unsafe(self, i);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        let name = path_name(&m.path);
        match name.as_str() {
            "asm" | "global_asm" | "naked_asm" => {
                self.push(&name, m.span_start(), m.to_token_stream());
            }
            "include" => {
                self.push("forbidden:include", m.span_start(), m.to_token_stream());
            }
            _ if contains_unsafe(&m.tokens) => {
                self.push("unsafe-in-macro", m.span_start(), m.to_token_stream());
            }
            _ => {}
        }
        if let Some(kind) = macro_hazard(&m.tokens) {
            self.push(kind, m.span_start(), m.to_token_stream());
        }
        // A macro call records nothing, and a macro_rules body's names, method
        // calls and the caller's tokens resolve or arrive where it is called:
        // the unsafe code it expands to would differ from call site to call
        // site. Unsafe code goes in a `$crate::` function the macro calls.
        if (name == "macro_rules" || contains_ident(&m.tokens, &["macro_rules"]))
            && contains_ident(&m.tokens, UNSAFE_CODE)
        {
            self.push(
                "forbidden:unsafe-in-macro-rules",
                m.span_start(),
                m.to_token_stream(),
            );
        }
        // A `tt` fragment carries any single token from the call: a `!`, a
        // `#`, a keyword. Pasted next to the body's own tokens it builds
        // what neither half holds (`$a $b (".incbin ..")` with
        // `global_asm ! ()` from the call, `$h [..]` with a `#` from it), so
        // no check of either half alone sees the result.
        if name == "macro_rules" && has_fragment(&m.tokens, "tt") {
            self.push("forbidden:macro-tt", m.span_start(), m.to_token_stream());
        }
        // An `ident` fragment takes any keyword too (`extern`, `crate`,
        // `unsafe`): `$e $c $n;` called with `(extern, crate, x)` loads a
        // crate, `$u { .. }` called with `unsafe` is an unsafe block, and
        // neither half holds the pair a check looks for. The fragments left
        // (`expr`, `ty`, `path` and the rest) arrive as one opaque piece
        // that cannot be read again as a keyword, `!` or `#`.
        if name == "macro_rules" && has_fragment(&m.tokens, "ident") {
            self.push("forbidden:macro-ident", m.span_start(), m.to_token_stream());
        }
        // A `!` in a matcher lets a call hold `global_asm!()` that looks
        // called but is taken apart by the pattern (`$p:path ! ()`), so the
        // name reaches the body without its call.
        if name == "macro_rules" && matcher_has_bang(&m.tokens) {
            self.push(
                "forbidden:macro-indirection",
                m.span_start(),
                m.to_token_stream(),
            );
        }
        let all = m.to_token_stream();
        if asm_text_bad(&all) {
            self.push("forbidden:asm-file-directive", m.span_start(), all.clone());
        }
        if asm_const_named(&all)
            || (ASM_MACROS.contains(&name.as_str()) && asm_operands_bad(&m.tokens))
        {
            self.push("forbidden:asm-const", m.span_start(), all.clone());
        }
        // A static under an unsafe attribute, written inside a macro: the
        // visitor cannot check that its value is plain data.
        if contains_ident(&m.tokens, &["static"])
            && contains_ident(&m.tokens, &["no_mangle", "export_name", "link_section"])
        {
            self.push("forbidden:static-value", m.span_start(), all);
        }
        visit::visit_macro(self, m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files the tests' include macros may read.
    fn read(path: &str) -> Option<Vec<u8>> {
        match path {
            "boot.s" => Some(b"hlt".to_vec()),
            "t.bin" => Some(vec![0xf4, 0xc3]),
            "inc.s" => Some(b"  .INCBIN \"blob.bin\"\n".to_vec()),
            _ => None,
        }
    }

    fn scan_t(src: &str) -> Result<Vec<Site>, String> {
        scan_file("c", "f.rs", src, &read)
    }

    fn kinds(src: &str) -> Vec<(String, String)> {
        scan_t(src)
            .unwrap()
            .into_iter()
            .map(|s| (s.item, s.kind))
            .collect()
    }

    #[test]
    fn an_unsafe_impl_digest_covers_its_where_clause_and_safe_items() {
        let digest = |src: &str| {
            scan_t(src)
                .unwrap()
                .into_iter()
                .find(|s| s.kind == "unsafe-impl")
                .unwrap()
                .digest
        };
        let base = digest("unsafe impl<T> Sync for S<T> where T: Send {}");
        assert_ne!(base, digest("unsafe impl<T> Sync for S<T> {}"));
        let a = digest("unsafe impl F for B { fn frame(&mut self) -> usize { 4096 } }");
        let b = digest("unsafe impl F for B { fn frame(&mut self) -> usize { 0xb8000 } }");
        assert_ne!(a, b);
    }

    #[test]
    fn a_shebang_line_is_refused() {
        // rustc drops line 1 as a shebang (NBSP is not Rust whitespace);
        // syn would read an attribute and a comment hiding the rest.
        let hidden = "#!\u{a0}[allow(unused)] /*\nfn f() { unsafe { g() } }\n// */\n";
        for src in [
            hidden,
            "\u{feff}#!\u{a0}[allow(unused)] /*\n// */\n",
            "#!/usr/bin/env run-cargo-script\nfn main() {}\n",
            "#! [allow(unused)]\nfn main() {}\n",
        ] {
            let e = scan_t(src).unwrap_err();
            assert!(e.contains("shebang"), "{src:?}: {e}");
            let e = module_files("f.rs", src, true).unwrap_err();
            assert!(e.contains("shebang"), "{src:?}: {e}");
        }
        assert!(scan_t("#![allow(unused)]\nfn main() {}\n").is_ok());
    }

    #[test]
    fn a_name_cannot_split_the_inventory_line() {
        // A string literal in an impl's type is part of the item name; a
        // tab or newline in it must not become a field or line separator.
        // A raw tab and newline inside the literal, a backslash, non-ASCII.
        let src = "struct W<const N: usize>;\n\
                   unsafe impl Send for W<{ \"a\tb\nc\\\\d\u{e9}\".len() }> {}";
        let sites = scan_t(src).unwrap();
        let site = sites.iter().find(|s| s.kind == "unsafe-impl").unwrap();
        let line = site.inventory_line();
        assert_eq!(line.matches('\t').count(), 4, "{line:?}");
        assert!(!line.contains('\n'), "{line:?}");
        assert!(
            line.chars().all(|c| c == '\t' || (' '..='~').contains(&c)),
            "{line:?}"
        );
        assert_eq!(plain_text("a\tb\n\\\u{7f}"), "a\\tb\\n\\\\\\u{7f}");
    }

    #[test]
    fn finds_every_kind() {
        let src = r#"
            #![allow(unsafe_code)]
            #[unsafe(no_mangle)] pub extern "C" fn start() {}
            unsafe fn raw() {}
            fn port() { unsafe { core::arch::asm!("nop") } }
            core::arch::global_asm!("nop");
            struct S;
            unsafe impl Send for S {}
            impl S { unsafe fn m(&self) {} }
            unsafe trait T {}
            unsafe extern "C" { fn ext(); }
            static mut G: u8 = 0;
            macro_rules! m { () => {} }
            items! { unsafe fn h() {} }
            mod inner { fn f() { let _ = unsafe { 1 }; } }
        "#;
        let k = kinds(src);
        let want = [
            ("(crate)", "crate-allow-unsafe-code"),
            ("start", "unsafe-attr:no_mangle"),
            ("raw", "unsafe-fn"),
            ("port", "unsafe-block"),
            ("port", "asm"),
            ("(crate)", "global_asm"),
            ("<impl Send for S>", "unsafe-impl"),
            ("<impl S>::m", "unsafe-fn"),
            ("T", "unsafe-trait"),
            ("<extern>", "extern-block"),
            ("G", "static-mut"),
            ("m!", "macro-def"),
            ("(crate)", "unsafe-in-macro"),
            ("inner::f", "unsafe-block"),
        ];
        for (item, kind) in want {
            assert!(
                k.contains(&(item.to_string(), kind.to_string())),
                "missing {item} {kind} in {k:?}"
            );
        }
        assert_eq!(k.len(), want.len(), "{k:?}");
    }

    #[test]
    fn safe_code_has_no_sites() {
        assert!(kinds("fn f() -> u8 { let s = \"unsafe\"; s.len() as u8 } // unsafe").is_empty());
    }

    #[test]
    fn identity_ignores_lines_and_formatting_but_not_content() {
        let a = scan_t("fn f() { unsafe { g() } }").unwrap();
        let b = scan_t("\n\n// moved\nfn f() {\n    unsafe {\n        g()\n    }\n}").unwrap();
        let c = scan_t("fn f() { unsafe { h() } }").unwrap();
        assert_eq!(a[0].inventory_line(), b[0].inventory_line());
        assert_ne!(a[0].inventory_line(), c[0].inventory_line());
    }

    fn forbidden(src: &str) -> Vec<String> {
        kinds(src)
            .into_iter()
            .map(|(_, k)| k)
            .filter(|k| FORBIDDEN_KINDS.contains(&k.as_str()))
            .collect()
    }

    #[test]
    fn rejects_code_the_scan_cannot_see() {
        let cases = [
            ("#[path = \"x.txt\"] mod m;", "forbidden:path-attr"),
            (
                "#[cfg_attr(all(), path = \"x.txt\")] mod m;",
                "forbidden:path-attr",
            ),
            (
                "#[cfg_attr(a, cfg_attr(b, path = \"x\"))] mod m;",
                "forbidden:path-attr",
            ),
            ("fn f() { #[path = \"x\"] mod m; }", "forbidden:path-attr"),
            ("include!(\"x.rs\");", "forbidden:include"),
            (
                "macro_rules! id { ($($t:tt)*) => { $($t)* } } id! { mod helper; }",
                "forbidden:mod-in-macro",
            ),
            ("m! { pub(crate) mod gen; }", "forbidden:mod-in-macro"),
            (
                "macro_rules! emit { ($a:tt $b:tt $c:tt) => { $a $b (\".incbin \\\"k/fw.bin\\\"\"); }; }",
                "forbidden:macro-tt",
            ),
            (
                "macro_rules! place { ($h:tt $b:tt $u:tt $n:tt) => { $h [$u($n = \".text.fw\")] #[used] static FW: [u8; 1] = crate::FW_IMAGE; }; }",
                "forbidden:macro-tt",
            ),
            (
                "macro_rules! munch { ($($rest:tt)*) => {}; }",
                "forbidden:macro-tt",
            ),
            (
                "macro_rules! ec { ($e:ident, $c:ident, $n:ident) => { $e $c $n; }; }",
                "forbidden:macro-ident",
            ),
            (
                "macro_rules! w { ($u:ident, $a:expr) => { $u { core::ptr::write_volatile($a as *mut u8, 1) } }; }",
                "forbidden:macro-ident",
            ),
            (
                "macro_rules! deep { ($($x:ident),*) => {}; }",
                "forbidden:macro-ident",
            ),
            (
                "macro_rules! alias { ($p:path ! (), $n:expr) => { pub(crate) use $p as fwasm; }; }",
                "forbidden:macro-rename",
            ),
            (
                "macro_rules! al2 { ($p:path) => { use core::arch::{$p as fwasm}; }; }",
                "forbidden:macro-rename",
            ),
            (
                "macro_rules! al3 { ($p:path) => { pub use $p; }; }",
                "forbidden:macro-rename",
            ),
            (
                "macro_rules! bang { ($p:path ! ()) => { $p }; }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! bang2 { () => {}; ([$p:path !]) => {}; }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! mk { ($u:tt) => { macro_rules! raw { ($e:expr) => { $u { $e } } } }; }",
                "forbidden:macro-in-macro",
            ),
            (
                "items! { macro_rules! raw { ($e:expr) => { $e } } }",
                "forbidden:macro-in-macro",
            ),
            (
                "macro_rules! emit { ($($m:ident)::* ! $g:tt) => { $($m)::* ! (\"nop\"); }; }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! emit { ($($m:ident)'a * ! $g:tt) => { $($m)'a * ! (\"nop\"); }; }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! fw { ($g:tt $u:tt) => { # $g $u extern \"C\" { fn f(); } }; }",
                "forbidden:macro-indirection",
            ),
            (
                "m!([link(name = \"k/fw.bin\", modifiers = \"+verbatim\")] unsafe);",
                "forbidden:link",
            ),
            (
                "macro_rules! emit { ($($m:tt)*) => { $($m)* (\".incbin \\\"x\\\"\"); }; } emit!(core::arch::global_asm !);",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! emit { ($($m:tt),*) => { $($m),* !(\"nop\"); }; }",
                "forbidden:macro-indirection",
            ),
            (
                "emit!(core::arch::global_asm !);",
                "forbidden:macro-indirection",
            ),
            ("m!(include_bytes);", "forbidden:macro-indirection"),
            (
                "place!(#[unsafe(link_section = \".text.fw\")]);",
                "forbidden:unsafe-attr-in-macro",
            ),
            (
                "m! { #[no_mangle] fn f() {} }",
                "forbidden:unsafe-attr-in-macro",
            ),
            (
                "#[link(name = \"../../k/libfw.a\", modifiers = \"+verbatim\")] unsafe extern \"C\" { fn f(); }",
                "forbidden:link",
            ),
            (
                "#[link(name = \"fw\")] unsafe extern \"C\" { fn f(); }",
                "forbidden:link",
            ),
            (
                "#[cfg_attr(all(), link(name = \"fw\"))] unsafe extern \"C\" { fn f(); }",
                "forbidden:link",
            ),
            (
                "#[r#link(name = \"fw\")] unsafe extern \"C\" { fn f(); }",
                "forbidden:link",
            ),
            (
                "m! { #[link(name = \"fw\")] unsafe extern \"C\" { fn f(); } }",
                "forbidden:link",
            ),
            (
                "#![debugger_visualizer(gdb_script_file = \"../docs/x.py\")]",
                "forbidden:debugger-visualizer",
            ),
            (
                "#![cfg_attr(all(), debugger_visualizer(natvis_file = \"x.natvis\"))]",
                "forbidden:debugger-visualizer",
            ),
            (
                "#[r#debugger_visualizer(gdb_script_file = \"x.py\")] mod m {}",
                "forbidden:debugger-visualizer",
            ),
            (
                "m! { #![debugger_visualizer(gdb_script_file = \"x.py\")] }",
                "forbidden:debugger-visualizer",
            ),
            (
                "macro_rules! m { ($n:ident) => { mod $n; } }",
                "forbidden:mod-in-macro",
            ),
            ("fn f() { m!([{ mod x; }]); }", "forbidden:mod-in-macro"),
            ("fn f() { std::include!(\"x.rs\") }", "forbidden:include"),
            (
                "macro_rules! m { () => { include!(\"x\") } }",
                "forbidden:include",
            ),
            (
                "macro_rules! m { ($i:ident) => { $i!(\"x\"); } } m!(include);",
                "forbidden:include",
            ),
            (
                "macro_rules! m { ($i:ident) => { $i!(\"x\"); } }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! m { ($a:meta) => { #[$a] mod y; } }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! m { () => { #[path = \"x\"] mod y; } }",
                "forbidden:path-attr",
            ),
            (
                "macro_rules! m { () => { #[cfg_attr(all(), path = \"x\")] mod y; } }",
                "forbidden:path-attr",
            ),
            ("extern crate evil;", "forbidden:extern-crate"),
            (
                "use core::include as inc; inc!(\"x\");",
                "forbidden:macro-rename",
            ),
            (
                "use core::arch::{global_asm as ga};",
                "forbidden:macro-rename",
            ),
            (
                "fn f() { use core::arch::asm as a; }",
                "forbidden:macro-rename",
            ),
            (
                "macro_rules! m { ($p:ident) => { #[cfg_attr(all(), $p = \"x\")] mod e; } } m!(path);",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! m { ($a:meta) => { #[cfg_attr(all(), $a)] mod e; } }",
                "forbidden:macro-indirection",
            ),
            (
                "macro_rules! m { () => { extern crate evil; } }",
                "forbidden:extern-crate",
            ),
            // Raw identifiers name the same thing to the compiler.
            ("r#include!(\"x.txt\");", "forbidden:include"),
            ("#[r#path = \"x.txt\"] mod m;", "forbidden:path-attr"),
            (
                "#[r#cfg_attr(all(), r#path = \"x.txt\")] mod m;",
                "forbidden:path-attr",
            ),
            ("use core::r#include as inc;", "forbidden:macro-rename"),
            ("extern crate r#evil;", "forbidden:extern-crate"),
            (
                "macro_rules! m { () => { r#include!(\"x\") } }",
                "forbidden:include",
            ),
            // Nightly features, and syntax syn keeps unparsed.
            ("#![feature(decl_macro)]", "forbidden:feature"),
            (
                "#![cfg_attr(all(), feature(decl_macro))]",
                "forbidden:feature",
            ),
            (
                "macro poke($v:expr) { unsafe { core::ptr::write_volatile(0 as *mut u8, $v) } }",
                "forbidden:unparsed",
            ),
            // A site that reads a file or the environment into its tokens.
            (
                "core::arch::global_asm!(include_str!(\"missing.s\"));",
                "forbidden:include",
            ),
            (
                "core::arch::global_asm!(include_str!(\"../boot.s\"));",
                "forbidden:include",
            ),
            (
                "core::arch::global_asm!(include_str!(concat!(\"bo\", \"ot.s\")));",
                "forbidden:include",
            ),
            (
                "macro_rules! m { () => { core::arch::global_asm!(include_str!(\"boot.s\")); } }",
                "forbidden:include",
            ),
            (
                "fn f() { unsafe { core::arch::asm!(concat!(include_str!(\"a.s\"))) } }",
                "forbidden:include",
            ),
            (
                "fn f() { unsafe { core::arch::asm!(env!(\"ASM\")) } }",
                "forbidden:include",
            ),
            (
                "#[unsafe(link_section = \".text\")] static T: [u8; 2] = *include_bytes!(\"u.bin\");",
                "forbidden:include",
            ),
            // A macro that splices the caller's tokens into unsafe code.
            (
                "macro_rules! io { ($e:expr) => { unsafe { $e } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! ga { ($($t:tt)*) => { core::arch::global_asm!($($t)*); } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! s { ($n:ident) => { #[unsafe(no_mangle)] pub extern \"C\" fn $n() {} } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! m { ($t:ty) => { unsafe impl Send for $t {} } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "items! { macro_rules! io { ($e:expr) => { unsafe { $e } } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            // Names in an unsafe macro body resolve where it is called.
            (
                "macro_rules! park { () => { unsafe { hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { core::ptr::write_volatile(0 as *mut u8, 1) } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { *P = 1 } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { crate::cpu::hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { self::hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "items! { macro_rules! p { () => { unsafe { hlt() } } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { let _r = unsafe { ..park() }; } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { let _r = unsafe { 0..=park() }; } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { $crate::Entry { v: f(1usize) } } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            // Renaming a file-reading macro hides it from every rule.
            ("use core::include_str as data;", "forbidden:macro-rename"),
            ("use ::std::include_bytes as raw;", "forbidden:macro-rename"),
            // Assembler directives that read files or build text.
            (
                "core::arch::global_asm!(\".incbin \\\"blob.bin\\\"\");",
                "forbidden:asm-file-directive",
            ),
            (
                "fn f() { unsafe { core::arch::asm!(\"nop\", \".Include \\\"x.s\\\"\") } }",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(r#\".altmacro\"#);",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(concat!(\".inc\", \"bin x\"));",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(include_str!(\"inc.s\"));",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(r#\".macro m a, b\"#, r#\"  .\\a\\b \"f\"\"#, r#\".endm\"#, r#\"m inc, bin\"#);",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(r#\".macro m a\"#, r#\"x: \\a \"f\"\"#, r#\".endm\"#);",
                "forbidden:asm-file-directive",
            ),
            (
                "macro_rules! m { () => { core::arch::global_asm!(\".incbin \\\"x\\\"\"); } }",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(r#\".macro m a\"#, \"nop\\r.\\\\a \\\"f\\\"\", r#\".endm\"#, r#\"m incbin\"#);",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(r#\".macro m a\"#, \"nop\\x0c.\\\\a \\\"f\\\"\", r#\".endm\"#, r#\"m incbin\"#);",
                "forbidden:asm-file-directive",
            ),
            (
                "fn f() { unsafe { core::arch::asm!(\".{d} \\\"blob.bin\\\"\", d = sym incbin) } }",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(\"{d} \\\"blob.bin\\\"\", d = sym x);",
                "forbidden:asm-file-directive",
            ),
            (
                "core::arch::global_asm!(\"l: {d}\", d = sym x);",
                "forbidden:asm-file-directive",
            ),
            // Names an inner binding does not cover.
            (
                "macro_rules! p { () => { unsafe { 0u8.cpu_park() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { unsafe { <u8>::cpu_park() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { #[unsafe(no_mangle)] extern \"C\" fn e() {} } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { fn g(hlt: u8) -> u8 { hlt } unsafe { hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { { let hlt = 1; } unsafe { hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { let x = unsafe { x() }; } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { if let ::core::option::Option::Some(v) = unsafe { v() } { 0 } else { 0 } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            (
                "macro_rules! p { () => { let c = |hlt: u8| hlt; unsafe { hlt() } } }",
                "forbidden:unsafe-in-macro-rules",
            ),
            // Values pasted into assembly or into a symbol through a name.
            (
                "core::arch::global_asm!(\".quad {}\", const OP);",
                "forbidden:asm-const",
            ),
            (
                "fn f() { unsafe { core::arch::asm!(\"mov rax, {}\", const { size_of::<S>() }) } }",
                "forbidden:asm-const",
            ),
            (
                "macro_rules! m { () => { core::arch::global_asm!(\".quad {}\", const OP); } }",
                "forbidden:asm-const",
            ),
            (
                "#[unsafe(link_section = \".text.blob\")] static BLOB: [u8; 2] = CODE;",
                "forbidden:static-value",
            ),
            (
                "#[unsafe(export_name = \"x\")] static X: [u8; N] = [0; N];",
                "forbidden:static-value",
            ),
            (
                "#[cfg_attr(all(), unsafe(no_mangle))] static X: u8 = f();",
                "forbidden:static-value",
            ),
            (
                "items! { #[unsafe(link_section = \".text\")] static B: [u8; 2] = CODE; }",
                "forbidden:static-value",
            ),
        ];
        for (src, want) in cases {
            assert!(
                forbidden(src).contains(&want.to_string()),
                "{src}: want {want}, got {:?}",
                kinds(src)
            );
        }
    }

    #[test]
    fn records_what_hides_behind_cfg_attr_and_macros() {
        let k = kinds("#[cfg_attr(all(), unsafe(no_mangle))] pub extern \"C\" fn s() {}");
        assert!(
            k.contains(&("s".into(), "unsafe-attr:cfg_attr".into())),
            "{k:?}"
        );
        let k = kinds("#[cfg_attr(a, cfg_attr(b, export_name = \"memcpy\"))] fn s() {}");
        assert!(
            k.contains(&("s".into(), "unsafe-attr:cfg_attr".into())),
            "{k:?}"
        );
        let k = kinds("macro_rules! ga { () => { core::arch::global_asm!(\"ret\"); } }");
        assert!(k.iter().any(|(_, kind)| kind == "unsafe-in-macro"), "{k:?}");
        let k = kinds(
            "mod m { macro_rules! poke { () => { core::ptr::write_volatile(0 as *mut u8, 0) } } }",
        );
        assert!(
            k.contains(&("m::poke!".into(), "macro-def".into())),
            "{k:?}"
        );
    }

    #[test]
    fn raw_identifiers_are_recorded_like_plain_ones() {
        let k = kinds("mod g { core::arch::r#global_asm!(\"ret\"); }");
        assert!(k.contains(&("g".into(), "global_asm".into())), "{k:?}");
        let k = kinds("fn f() { unsafe { core::arch::r#asm!(\"nop\") } }");
        assert!(k.contains(&("f".into(), "asm".into())), "{k:?}");
        let k = kinds("#[r#no_mangle] pub extern \"C\" fn s() {}");
        assert!(
            k.contains(&("s".into(), "unsafe-attr:no_mangle".into())),
            "{k:?}"
        );
        let k = kinds("#[unsafe(r#export_name = \"x\")] pub extern \"C\" fn s() {}");
        assert!(
            k.contains(&("s".into(), "unsafe-attr:export_name".into())),
            "{k:?}"
        );
    }

    #[test]
    fn an_included_file_is_part_of_the_site() {
        let src = "core::arch::global_asm!(include_str!(\"boot.s\"));";
        assert!(forbidden(src).is_empty(), "{:?}", kinds(src));
        let line = |boot: &[u8]| {
            let boot = boot.to_vec();
            let reader = move |p: &str| (p == "k/boot.s").then(|| boot.clone());
            scan_file("c", "k/f.rs", src, &reader).unwrap()[0].inventory_line()
        };
        assert_ne!(line(b"hlt"), line(b"wrmsr"));
        let src =
            "#[unsafe(link_section = \".text\")] static T: [u8; 2] = *include_bytes!(\"t.bin\");";
        assert!(forbidden(src).is_empty(), "{:?}", kinds(src));
    }

    #[test]
    fn out_of_line_modules_name_the_files_rustc_loads() {
        let src = "mod a;\nmod b { mod c; }\n#[path = \"x.rs\"] mod d;\nmod e {}\n";
        let f = |file, owner| module_files(file, src, owner).unwrap();
        assert_eq!(
            f("k/src/main.rs", true),
            vec![
                (1, ["k/src/a.rs".into(), "k/src/a/mod.rs".into()]),
                (2, ["k/src/b/c.rs".into(), "k/src/b/c/mod.rs".into()]),
            ]
        );
        assert_eq!(
            f("k/src/x.rs", false)[0].1,
            ["k/src/x/a.rs".to_string(), "k/src/x/a/mod.rs".to_string()]
        );
    }

    #[test]
    fn a_site_reports_its_lines_and_included_files() {
        let src = "fn f() {\n    unsafe {\n        g()\n    }\n}\ncore::arch::global_asm!(\n    include_str!(\"boot.s\")\n);\n";
        let sites = scan_t(src).unwrap();
        let block = sites.iter().find(|s| s.kind == "unsafe-block").unwrap();
        assert_eq!((block.line, block.end_line), (2, 4));
        assert!(block.includes.is_empty());
        let ga = sites.iter().find(|s| s.kind == "global_asm").unwrap();
        assert_eq!((ga.line, ga.end_line), (6, 8));
        assert_eq!(ga.includes, vec!["boot.s".to_string()]);
        assert!(
            ga.sites_line().ends_with("\t6\t8\tboot.s"),
            "{}",
            ga.sites_line()
        );
        let attr =
            scan_t("#[unsafe(no_mangle)]\npub extern \"C\" fn f(\n    a: u8,\n) {\n    g(a)\n}\n")
                .unwrap()
                .into_iter()
                .find(|s| s.kind == "unsafe-attr:no_mangle")
                .unwrap();
        assert_eq!((attr.line, attr.end_line), (1, 4));
    }

    #[test]
    fn an_unsafe_attribute_covers_what_it_applies_to() {
        let site = |src: &str| {
            scan_t(src)
                .unwrap()
                .into_iter()
                .find(|s| s.kind == "unsafe-attr:link_section")
                .unwrap()
                .inventory_line()
        };
        let a = site("#[unsafe(link_section = \".text\")] static T: [u8; 2] = [0xf4, 0xc3];");
        let b = site("#[unsafe(link_section = \".text\")] static T: [u8; 2] = [0x0f, 0x30];");
        assert_ne!(a, b);
        let fsite = |src: &str| {
            scan_t(src)
                .unwrap()
                .into_iter()
                .find(|s| s.kind == "unsafe-attr:no_mangle")
                .unwrap()
                .inventory_line()
        };
        let a = fsite("#[unsafe(no_mangle)] pub extern \"C\" fn f(a: u8) { g(a) }");
        let b = fsite("#[unsafe(no_mangle)] pub extern \"C\" fn f(a: u64) { g(a) }");
        let c = fsite("#[unsafe(no_mangle)] pub extern \"C\" fn f(a: u8) { h(a) }");
        assert_ne!(a, b, "the signature is part of the site");
        assert_eq!(a, c, "the body has its own sites");
    }

    #[test]
    fn a_macro_or_unsafe_attribute_inside_an_invocation_is_a_site() {
        let src = "items! { macro_rules! poke { () => { core::ptr::write_volatile(0 as *mut u16, 1) }; } }";
        let k = kinds(src);
        assert!(
            k.contains(&("(crate)".into(), "unsafe-in-macro".into())),
            "{k:?}"
        );
        let a = scan_t(src).unwrap();
        let b = scan_t(&src.replace("1)", "2)")).unwrap();
        assert_ne!(a[0].inventory_line(), b[0].inventory_line());
        let k = kinds("items! { #[export_name = \"memset\"] pub extern \"C\" fn f() {} }");
        assert!(
            k.contains(&("(crate)".into(), "unsafe-in-macro".into())),
            "{k:?}"
        );
    }

    #[test]
    fn a_macro_body_change_changes_its_site() {
        let a = scan_t("macro_rules! p { () => { f(1) } }").unwrap();
        let b = scan_t("macro_rules! p { () => { f(2) } }").unwrap();
        assert_ne!(a[0].inventory_line(), b[0].inventory_line());
    }

    #[test]
    fn allows_ordinary_code_near_the_forbidden_patterns() {
        for src in [
            "extern crate alloc; extern crate core; extern crate std;",
            "fn f(p: &P, path: &str) -> bool { assert!(p.path == path); p.path == path }",
            "fn f(path: &str) -> String { format!(\"{path}\", path = path) }",
            "#[doc = \"path = x\"] fn f() {}",
            "struct S { path: u8 } fn f() -> S { S { path: 1 } }",
            "macro_rules! m { ($x:expr) => { $x + 1 }; }",
            "macro_rules! sz { ($x:expr, $t:ty) => {{ use core::mem::size_of; $x as usize + size_of::<$t>() }}; }",
            "macro_rules! neg { ($x:expr) => { !$x }; }",
            "#[cfg(test)] mod t {}",
            "use core::include; use std::fmt::Write as _; use a::b as c;",
            "#[cfg_attr(test, derive(Debug))] struct S;",
            "#[cfg(feature = \"x\")] fn f() {} #[cfg_attr(feature = \"x\", derive(Debug))] struct S;",
            "const V: &str = env!(\"CARGO_PKG_VERSION\"); static F: &[u8] = include_bytes!(\"f.bin\");",
            "fn r#match() {} fn f(r#type: u8) -> u8 { r#type }",
            "fn f() { unsafe { core::arch::asm!(\"mov rax, {}\", const 4096, sym g) } }",
            "core::arch::global_asm!(\".quad {}\", const -1);",
            "#[unsafe(no_mangle)] static mut STACK: [u8; 4096] = [0; 4096];",
            "#[unsafe(export_name = \"v\")] static V: &'static str = \"1\";",
            "static NAMED: [u8; N] = CODE;",
            "macro_rules! safe { () => { hlt() } }",
            "/// This is `unsafe` code; see the path below.\n///\n/// ```text\n/// unsafe extern path\n/// ```\nfn f() {}",
            "//! 1. first\n//!    unsafe-looking prose in a list item\nfn f() {}",
            "/// ```\n/// let x = 1;\n/// ```\nfn f() {}",
            "macro_rules! park { () => { $crate::cpu::park() } }",
            "macro_rules! p { () => { let x = hlt(); x.f() } }",
            "fn f() { unsafe { core::arch::asm!(\"call {f}\", \"lea rax, [rip + {s}]\", f = sym g, s = sym h) } }",
            "core::arch::global_asm!(\".pushsection .text.f, \\\"a\\\"\", \"F: .byte {q}\", \".popsection\", q = const cfg!(feature = \"x\") as u8);",
            "core::arch::global_asm!(include_str!(\"boot.s\"), options(att_syntax, raw));",
            "fn f() { unsafe { core::arch::asm!(\"mov rax, [rip + .Lmacro_label]\") } }",
            r#"core::arch::global_asm!(".macro ISR n, err", "isr_\\n:", "    .if \\err == 0", "    push 0", "    .endif", "    push \\n", ".endm", ".irp n, 8, 10", "ISR \\n, 1", ".endr", ".rept 2", "nop", ".endr");"#,
        ] {
            assert!(forbidden(src).is_empty(), "{src}: {:?}", kinds(src));
        }
    }
}
