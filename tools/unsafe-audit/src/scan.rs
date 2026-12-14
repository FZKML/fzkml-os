//! Finds unsafe sites in one source file.
//!
//! A site is identified by crate, file, enclosing item path, kind and a
//! digest of its tokens, not by line number. Moving code around does not
//! change the inventory; changing what an unsafe site does, does.

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::ToTokens;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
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
    let ast = syn::parse_file(text).map_err(|e| {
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
    let ast = syn::parse_file(text).map_err(|e| format!("{file}: cannot parse: {e}"))?;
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
            self.path.join("::")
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
            let tokens = quote::quote! { #a #context };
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

/// A metavariable other than `$crate`: a macro body using one splices the
/// caller's tokens into what it expands to.
fn has_fragment(tokens: &TokenStream) -> bool {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tts.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Punct(p) if p.as_char() == '$' => {
            !matches!(tts.get(i + 1), Some(TokenTree::Ident(c)) if c == "crate")
        }
        TokenTree::Group(g) => has_fragment(&g.stream()),
        _ => false,
    })
}

/// Words a macro body may use bare: keywords and primitive types. Every
/// other name in a `macro_rules!` body resolves where the macro is called
/// (only local variables, labels and `$crate` are hygienic), so in a body
/// that holds unsafe code it would let each call site decide what the
/// signed unsafe code calls.
const BARE_WORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "false",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "move", "mut", "pub", "ref", "return",
    "static", "struct", "trait", "true", "type", "unsafe", "where", "while", "u8", "u16", "u32",
    "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64", "bool",
    "char", "str",
];

fn punct(t: Option<&TokenTree>, c: char) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

/// Item keywords: the name after one is defined for the whole block.
const ITEM_KEYWORDS: &[&str] = &[
    "fn", "struct", "enum", "union", "const", "static", "type", "trait", "mod",
];

fn ident_at(tts: &[TokenTree], i: usize) -> Option<String> {
    match tts.get(i) {
        Some(TokenTree::Ident(id)) => Some(ident_name(id)),
        _ => None,
    }
}

fn lone(t: Option<&TokenTree>, c: char) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == c && p.spacing() == proc_macro2::Spacing::Alone)
}

/// The names a pattern binds: identifiers that are not a path start or a
/// later segment, a constructor (`Some(..)`, `S { .. }`), a macro, a keyword
/// or a field name before `:`.
fn pattern_names(tts: &[TokenTree], out: &mut BTreeSet<String>) {
    for (i, t) in tts.iter().enumerate() {
        match t {
            TokenTree::Ident(id) => {
                let name = ident_name(id);
                let next = tts.get(i + 1);
                let prev = i.checked_sub(1).and_then(|j| tts.get(j));
                let path_or_call = punct(next, ':') && !lone(next, ':')
                    || punct(prev, ':')
                    || punct(next, '!')
                    || matches!(next, Some(TokenTree::Group(g)) if g.delimiter() != proc_macro2::Delimiter::None);
                let field = lone(next, ':');
                if !path_or_call && !field && !BARE_WORDS.contains(&name.as_str()) {
                    out.insert(name);
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                pattern_names(&inner, out);
            }
            _ => {}
        }
    }
}

/// The first name in TTS (one token group, bindings of the enclosing groups
/// in OUTER) that resolves where the macro is called: not bound before it
/// in this group or an enclosing one, not a keyword, a member after a lone
/// `.`, a later `::` segment, a field name or `$crate`. Bindings follow
/// Rust's scopes closely enough to err on the strict side: `let` binds for
/// the rest of the block; `if let`, `while let` and `for` only in the block
/// that follows; a function's parameters only in its body; a closure's
/// parameters up to the next `,` or `;`; items for the whole block. Match
/// arms bind nothing, so their bindings read as free names.
fn free_in(tts: &[TokenTree], outer: &BTreeSet<String>) -> Option<String> {
    let mut bound = outer.clone();
    for i in 0..tts.len() {
        let kw = ident_at(tts, i);
        if kw.as_deref().is_some_and(|k| ITEM_KEYWORDS.contains(&k))
            && let Some(name) = ident_at(tts, i + 1)
        {
            bound.insert(name);
        }
        if kw.as_deref() == Some("macro_rules")
            && punct(tts.get(i + 1), '!')
            && let Some(name) = ident_at(tts, i + 2)
        {
            bound.insert(name);
        }
    }
    // Names bound only in the `{ }` group at one index of this level (the
    // body of an `if let`, `while let`, `for` or `fn`), names a `let` binds
    // from its `;` on, and closure parameters up to the next `,`/`;`.
    let mut for_block: Option<(usize, BTreeSet<String>)> = None;
    let mut after_semi: BTreeSet<String> = BTreeSet::new();
    let mut until_sep: BTreeSet<String> = BTreeSet::new();
    let mut i = 0;
    while i < tts.len() {
        let prev = i.checked_sub(1).and_then(|j| tts.get(j));
        match &tts[i] {
            // Attributes (and doc comments) name no code the body calls.
            TokenTree::Punct(p) if p.as_char() == '#' => {
                let mut j = i + 1;
                if punct(tts.get(j), '!') {
                    j += 1;
                }
                if matches!(tts.get(j), Some(TokenTree::Group(g)) if g.delimiter() == proc_macro2::Delimiter::Bracket)
                {
                    i = j + 1;
                    continue;
                }
            }
            TokenTree::Punct(p) if p.as_char() == ',' || p.as_char() == ';' => {
                until_sep.clear();
                if p.as_char() == ';' {
                    bound.append(&mut after_semi);
                }
            }
            // A closure's parameters, where an expression starts.
            TokenTree::Punct(p)
                if p.as_char() == '|'
                    && (prev.is_none()
                        || matches!(prev, Some(TokenTree::Punct(q)) if matches!(q.as_char(), '=' | ',' | ';' | '('))
                        || matches!(prev, Some(TokenTree::Ident(k)) if ident_name(k) == "move")) =>
            {
                if let Some(end) = (i + 1..tts.len()).find(|&j| punct(tts.get(j), '|')) {
                    pattern_names(&tts[i + 1..end], &mut until_sep);
                    let mut scope = bound.clone();
                    scope.extend(until_sep.iter().cloned());
                    if let Some(n) = free_in(&tts[i + 1..end], &scope) {
                        return Some(n);
                    }
                    i = end + 1;
                    continue;
                }
            }
            TokenTree::Ident(id) => {
                let name = ident_name(id);
                if name == "let" || name == "for" {
                    // The pattern runs to `=` (`let`) or `in` (`for`).
                    let end = (i + 1..tts.len())
                        .find(|&j| {
                            (name == "let" && (lone(tts.get(j), '=') || punct(tts.get(j), ';')))
                                || (name == "for" && ident_at(tts, j).as_deref() == Some("in"))
                        })
                        .unwrap_or(tts.len());
                    let mut names = BTreeSet::new();
                    pattern_names(&tts[i + 1..end], &mut names);
                    let conditional = name == "for"
                        || matches!(prev, Some(TokenTree::Ident(k)) if matches!(ident_name(k).as_str(), "if" | "while"));
                    let mut scope = bound.clone();
                    scope.extend(names.iter().cloned());
                    // Paths and types in the pattern are checked with its
                    // own names bound.
                    if let Some(n) = free_in(&tts[i + 1..end], &scope) {
                        return Some(n);
                    }
                    if conditional {
                        // The body is the first `{ }` at this level; a head
                        // that could hold a block of its own (`= unsafe {..}`,
                        // `match`, a closure) is refused rather than guessed.
                        let body = (end + 1..tts.len()).find(|&j| {
                            matches!(&tts[j], TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Brace)
                        });
                        let head_ok = body.is_some_and(|b| {
                            b > end + 1
                                && tts[end + 1..b].iter().all(|t| match t {
                                    TokenTree::Ident(k) => !matches!(
                                        ident_name(k).as_str(),
                                        "unsafe"
                                            | "match"
                                            | "if"
                                            | "loop"
                                            | "while"
                                            | "async"
                                            | "const"
                                            | "else"
                                            | "move"
                                    ),
                                    TokenTree::Punct(q) => q.as_char() != '|',
                                    _ => true,
                                })
                        });
                        match body {
                            Some(b) if head_ok => for_block = Some((b, names)),
                            _ => return Some(format!("{name} (a head this check cannot scope)")),
                        }
                    } else {
                        // Not in its own initializer: from the `;` on.
                        after_semi.extend(names);
                    }
                    i = end;
                    continue;
                }
                if name == "fn" {
                    // fn NAME (params) ... { body }: parameters bind in the body.
                    if let Some(TokenTree::Group(params)) = tts.get(i + 2) {
                        let ptts: Vec<TokenTree> = params.stream().into_iter().collect();
                        let mut names = BTreeSet::new();
                        for (k, t) in ptts.iter().enumerate() {
                            if lone(ptts.get(k + 1), ':')
                                && let TokenTree::Ident(p) = t
                            {
                                names.insert(ident_name(p));
                            }
                        }
                        let mut scope = bound.clone();
                        scope.extend(names.iter().cloned());
                        if let Some(n) = free_in(&ptts, &scope) {
                            return Some(n);
                        }
                        let body = (i + 3..tts.len()).find(|&j| {
                            matches!(&tts[j], TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Brace)
                        });
                        if let Some(b) = body {
                            for_block = Some((b, names));
                        }
                        i += 3;
                        continue;
                    }
                }
                let path_segment = punct(prev, ':')
                    && matches!(i.checked_sub(2).and_then(|j| tts.get(j)), Some(TokenTree::Punct(p))
                        if p.as_char() == ':' && p.spacing() == proc_macro2::Spacing::Joint);
                let member = punct(prev, '.')
                    && !matches!(i.checked_sub(2).and_then(|j| tts.get(j)), Some(TokenTree::Punct(p)) if p.as_char() == '.');
                let field = lone(tts.get(i + 1), ':');
                let ok = path_segment
                    || member
                    || field
                    || punct(prev, '\'')
                    || (punct(prev, '$') && name == "crate")
                    || BARE_WORDS.contains(&name.as_str())
                    || bound.contains(&name)
                    || until_sep.contains(&name);
                if !ok {
                    return Some(name);
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let mut scope = bound.clone();
                scope.extend(until_sep.iter().cloned());
                if let Some((b, names)) = &for_block
                    && *b == i
                {
                    scope.extend(names.iter().cloned());
                    for_block = None;
                }
                if let Some(n) = free_in(&inner, &scope) {
                    return Some(n);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The bodies of the rules of every `macro_rules!` in TOKENS, or of TOKENS
/// itself when it is the rules of one (`(..) => {..}; ...`).
fn rule_bodies(tokens: &TokenStream, out: &mut Vec<TokenStream>) {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (i, t) in tts.iter().enumerate() {
        match t {
            TokenTree::Punct(p) if p.as_char() == '>' && i >= 1 && punct(tts.get(i - 1), '=') => {
                if let Some(TokenTree::Group(g)) = tts.get(i + 1) {
                    out.push(g.stream());
                }
            }
            TokenTree::Group(g) => rule_bodies(&g.stream(), out),
            _ => {}
        }
    }
}

/// A name in an unsafe-holding `macro_rules!` body that the call site
/// resolves (see `BARE_WORDS`).
fn macro_free_name(rules: &TokenStream) -> Option<String> {
    let mut bodies = Vec::new();
    rule_bodies(rules, &mut bodies);
    bodies.iter().filter(|b| contains_unsafe(b)).find_map(|b| {
        let tts: Vec<TokenTree> = b.clone().into_iter().collect();
        free_in(&tts, &BTreeSet::new())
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
    "forbidden:macro-fragment",
    "forbidden:asm-const",
    "forbidden:static-value",
    "forbidden:macro-free-name",
    "forbidden:asm-file-directive",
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

/// Whether a source file calls `include_str!`, `include_bytes!` or
/// `include!` anywhere (strings and comments aside): the audit's own source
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
/// a macro called through a metavariable (`$m!`), or an attribute built from
/// one (`#[$a]`).
fn macro_hazard(tokens: &TokenStream) -> Option<&'static str> {
    let tts: Vec<TokenTree> = tokens.clone().into_iter().collect();
    for (i, t) in tts.iter().enumerate() {
        match t {
            TokenTree::Ident(id) if ident_name(id) == "include" => {
                return Some("forbidden:include");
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
            }
            TokenTree::Punct(p) if p.as_char() == '#' => {
                let mut j = i + 1;
                if matches!(tts.get(j), Some(TokenTree::Punct(b)) if b.as_char() == '!') {
                    j += 1;
                }
                if let Some(TokenTree::Group(g)) = tts.get(j)
                    && g.delimiter() == proc_macro2::Delimiter::Bracket
                {
                    // A metavariable anywhere in an attribute, also inside
                    // `cfg_attr(.., $p = "x")`, can turn it into `path`.
                    if contains_dollar(&g.stream()) {
                        return Some("forbidden:macro-indirection");
                    }
                    if has_path_assign(&g.stream()) {
                        return Some("forbidden:path-attr");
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
/// `unsafe`), or a `macro_rules` (a macro defined inside an invocation gets
/// no `macro-def` site of its own), anywhere in a macro's tokens.
fn contains_unsafe(tokens: &TokenStream) -> bool {
    contains_ident(
        tokens,
        &[
            "unsafe",
            "asm",
            "global_asm",
            "naked_asm",
            "no_mangle",
            "export_name",
            "link_section",
            "naked",
            "macro_rules",
        ],
    )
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
                // Digest only the header: method bodies are covered by their own sites.
                let generics = &i.generics;
                let trait_path = i.trait_.as_ref().map(|(_, p, _)| p);
                let self_ty = &i.self_ty;
                let header = quote::quote! { impl #generics #trait_path for #self_ty };
                s.push("unsafe-impl", i.span_start(), header);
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
        // A macro whose body holds unsafe code and takes the caller's tokens
        // would let every call put new code into that unsafe code, and a
        // call is no site of its own: such a body may take no fragments.
        if contains_unsafe(&m.tokens) && has_fragment(&m.tokens) {
            self.push(
                "forbidden:macro-fragment",
                m.span_start(),
                m.to_token_stream(),
            );
        }
        // In a macro body that holds unsafe code, every name must be fixed
        // where the macro is defined: `$crate::..` or `::core::..`.
        if (name == "macro_rules" || contains_ident(&m.tokens, &["macro_rules"]))
            && macro_free_name(&m.tokens).is_some()
        {
            self.push(
                "forbidden:macro-free-name",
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
            macro_rules! m { () => { unsafe { } } }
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
                "forbidden:macro-fragment",
            ),
            (
                "macro_rules! ga { ($($t:tt)*) => { core::arch::global_asm!($($t)*); } }",
                "forbidden:macro-fragment",
            ),
            (
                "macro_rules! s { ($n:ident) => { #[unsafe(no_mangle)] pub extern \"C\" fn $n() {} } }",
                "forbidden:macro-fragment",
            ),
            (
                "macro_rules! m { ($t:ty) => { unsafe impl Send for $t {} } }",
                "forbidden:macro-fragment",
            ),
            (
                "items! { macro_rules! io { ($e:expr) => { unsafe { $e } } } }",
                "forbidden:macro-fragment",
            ),
            // Names in an unsafe macro body resolve where it is called.
            (
                "macro_rules! park { () => { unsafe { hlt() } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { unsafe { core::ptr::write_volatile(0 as *mut u8, 1) } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { unsafe { *P = 1 } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { unsafe { crate::cpu::hlt() } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { unsafe { self::hlt() } } }",
                "forbidden:macro-free-name",
            ),
            (
                "items! { macro_rules! p { () => { unsafe { hlt() } } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { let _r = unsafe { ..park() }; } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { let _r = unsafe { 0..=park() }; } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { unsafe { $crate::Entry { v: f(1usize) } } } }",
                "forbidden:macro-free-name",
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
                "macro_rules! p { () => { fn g(hlt: u8) -> u8 { hlt } unsafe { hlt() } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { { let hlt = 1; } unsafe { hlt() } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { let x = unsafe { x() }; } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { if let ::core::option::Option::Some(v) = unsafe { v() } { 0 } else { 0 } } }",
                "forbidden:macro-free-name",
            ),
            (
                "macro_rules! p { () => { let c = |hlt: u8| hlt; unsafe { hlt() } } }",
                "forbidden:macro-free-name",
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
            "#[cfg(test)] mod t {}",
            "use core::include; use std::fmt::Write as _; use a::b as c;",
            "#[cfg_attr(test, derive(Debug))] struct S;",
            "#[cfg(feature = \"x\")] fn f() {} #[cfg_attr(feature = \"x\", derive(Debug))] struct S;",
            "const V: &str = env!(\"CARGO_PKG_VERSION\"); static F: &[u8] = include_bytes!(\"f.bin\");",
            "fn r#match() {} fn f(r#type: u8) -> u8 { r#type }",
            "macro_rules! io { () => { unsafe { $crate::f() } } }",
            "fn f() { unsafe { core::arch::asm!(\"mov rax, {}\", const 4096, sym g) } }",
            "core::arch::global_asm!(\".quad {}\", const -1);",
            "#[unsafe(no_mangle)] static mut STACK: [u8; 4096] = [0; 4096];",
            "#[unsafe(export_name = \"v\")] static V: &'static str = \"1\";",
            "static NAMED: [u8; N] = CODE;",
            "macro_rules! park { () => { unsafe { $crate::cpu::hlt() } } }",
            "macro_rules! p { () => {\n /// Doc.\n #[allow(unsafe_code)]\n unsafe { let mut x = 0u8; ::core::ptr::write_volatile(&mut x as *mut u8, 1); x.wrapping_add(1) } } }",
            "macro_rules! p { () => { fn f(a: u8) -> u8 { a } unsafe { $crate::g(f(1)) } } }",
            "macro_rules! safe { () => { hlt() } }",
            "macro_rules! p { () => { if let ::core::option::Option::Some(v) = $crate::get() { unsafe { $crate::g(v) } } else { 0 } } }",
            "macro_rules! p { () => { let v = 1u8; unsafe { $crate::g(v) } } }",
            "macro_rules! p { () => { for i in 0..2 { unsafe { $crate::g(i) } } } }",
            "fn f() { unsafe { core::arch::asm!(\"call {f}\", \"lea rax, [rip + {s}]\", f = sym g, s = sym h) } }",
            "macro_rules! p { () => { unsafe { $crate::S { v: 1 }.run(0..2) } } }",
            "core::arch::global_asm!(\".pushsection .text.f, \\\"a\\\"\", \"F: .byte {q}\", \".popsection\", q = const cfg!(feature = \"x\") as u8);",
            "core::arch::global_asm!(include_str!(\"boot.s\"), options(att_syntax, raw));",
            "fn f() { unsafe { core::arch::asm!(\"mov rax, [rip + .Lmacro_label]\") } }",
            r#"core::arch::global_asm!(".macro ISR n, err", "isr_\\n:", "    .if \\err == 0", "    push 0", "    .endif", "    push \\n", ".endm", ".irp n, 8, 10", "ISR \\n, 1", ".endr", ".rept 2", "nop", ".endr");"#,
        ] {
            assert!(forbidden(src).is_empty(), "{src}: {:?}", kinds(src));
        }
    }
}
