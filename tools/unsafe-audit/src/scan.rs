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
}

pub(crate) fn scan_file(krate: &str, file: &str, text: &str) -> Result<Vec<Site>, String> {
    let ast = syn::parse_file(text).map_err(|e| {
        let at = e.span().start();
        format!("{file}:{}:{}: cannot parse: {e}", at.line, at.column + 1)
    })?;
    let mut s = Scanner {
        krate,
        file,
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
    path: Vec<String>,
    sites: Vec<Site>,
}

impl Scanner<'_> {
    fn push(&mut self, kind: &str, span: Span, tokens: TokenStream) {
        let digest = Sha256::digest(tokens.to_string().as_bytes());
        let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        let item = if self.path.is_empty() {
            "(crate)".to_string()
        } else {
            self.path.join("::")
        };
        self.sites.push(Site {
            krate: self.krate.to_string(),
            file: self.file.to_string(),
            item,
            kind: kind.to_string(),
            digest: hex,
            line: span.start().line,
        });
    }

    fn attrs(&mut self, attrs: &[syn::Attribute]) {
        for a in attrs {
            let name = path_name(a.path());
            // Edition 2024 spells these `#[unsafe(no_mangle)]` and so on.
            if name == "unsafe" {
                let inner = match &a.meta {
                    syn::Meta::List(l) => l
                        .tokens
                        .clone()
                        .into_iter()
                        .next()
                        .map_or_else(|| "?".into(), |t| t.to_string()),
                    _ => "?".into(),
                };
                self.push(
                    &format!("unsafe-attr:{inner}"),
                    a.span_start(),
                    a.to_token_stream(),
                );
            } else if matches!(
                name.as_str(),
                "no_mangle" | "export_name" | "link_section" | "naked"
            ) {
                self.push(
                    &format!("unsafe-attr:{name}"),
                    a.span_start(),
                    a.to_token_stream(),
                );
            }
        }
    }

    fn named<F: FnOnce(&mut Self)>(&mut self, name: String, f: F) {
        self.path.push(name);
        f(self);
        self.path.pop();
    }
}

fn path_name(p: &syn::Path) -> String {
    p.segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

fn is_allow_unsafe_code(a: &syn::Attribute) -> bool {
    matches!(a.style, syn::AttrStyle::Inner(_))
        && matches!(path_name(a.path()).as_str(), "allow" | "expect")
        && a.meta.to_token_stream().to_string().contains("unsafe_code")
}

fn contains_unsafe(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|t| match t {
        TokenTree::Ident(i) => i == "unsafe",
        TokenTree::Group(g) => contains_unsafe(&g.stream()),
        _ => false,
    })
}

fn type_name(t: &syn::Type) -> String {
    t.to_token_stream().to_string().replace(' ', "")
}

impl<'ast> Visit<'ast> for Scanner<'_> {
    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        self.attrs(&i.attrs);
        if i.unsafety.is_some() {
            self.push("unsafe-mod", i.span_start(), i.to_token_stream());
        }
        self.named(i.ident.to_string(), |s| visit::visit_item_mod(s, i));
    }

    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        self.named(i.sig.ident.to_string(), |s| {
            s.attrs(&i.attrs);
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_fn(s, i);
        });
    }

    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.named(i.sig.ident.to_string(), |s| {
            s.attrs(&i.attrs);
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_impl_item_fn(s, i);
        });
    }

    fn visit_trait_item_fn(&mut self, i: &'ast syn::TraitItemFn) {
        self.named(i.sig.ident.to_string(), |s| {
            s.attrs(&i.attrs);
            if i.sig.unsafety.is_some() {
                s.push("unsafe-fn", i.span_start(), i.to_token_stream());
            }
            visit::visit_trait_item_fn(s, i);
        });
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        self.attrs(&i.attrs);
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
        self.attrs(&i.attrs);
        self.named(i.ident.to_string(), |s| {
            if i.unsafety.is_some() {
                s.push("unsafe-trait", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_trait(s, i);
        });
    }

    fn visit_item_foreign_mod(&mut self, i: &'ast syn::ItemForeignMod) {
        self.attrs(&i.attrs);
        self.named("<extern>".into(), |s| {
            s.push("extern-block", i.span_start(), i.to_token_stream());
            visit::visit_item_foreign_mod(s, i);
        });
    }

    fn visit_item_static(&mut self, i: &'ast syn::ItemStatic) {
        self.named(i.ident.to_string(), |s| {
            s.attrs(&i.attrs);
            if matches!(i.mutability, syn::StaticMutability::Mut(_)) {
                s.push("static-mut", i.span_start(), i.to_token_stream());
            }
            visit::visit_item_static(s, i);
        });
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
            _ if contains_unsafe(&m.tokens) => {
                self.push("unsafe-in-macro", m.span_start(), m.to_token_stream());
            }
            _ => {}
        }
        visit::visit_macro(self, m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<(String, String)> {
        scan_file("c", "f.rs", src)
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
        let a = scan_file("c", "f.rs", "fn f() { unsafe { g() } }").unwrap();
        let b = scan_file(
            "c",
            "f.rs",
            "\n\n// moved\nfn f() {\n    unsafe {\n        g()\n    }\n}",
        )
        .unwrap();
        let c = scan_file("c", "f.rs", "fn f() { unsafe { h() } }").unwrap();
        assert_eq!(a[0].inventory_line(), b[0].inventory_line());
        assert_ne!(a[0].inventory_line(), c[0].inventory_line());
    }
}
