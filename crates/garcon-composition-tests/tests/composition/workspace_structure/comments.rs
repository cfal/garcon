use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use syn::spanned::Spanned;
use syn::visit::Visit;

use super::crates_root;

const LEGAL_HEADERS: [&str; 2] = [
    "garcon-agent-opencode/src/jsonc.rs",
    "garcon-js/src/date_parse/parser.rs",
];

const OUTSIDE_DEPENDENCY_NOTES: [(&str, &str); 0] = [];

const LEGAL_MARKERS: [&str; 3] = ["Copyright", "License", "SPDX-License-Identifier"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Line,
    Block,
    OuterDoc,
    InnerDoc,
}

#[derive(Debug, PartialEq, Eq)]
struct Comment<'a> {
    line: usize,
    standalone: bool,
    kind: Kind,
    text: &'a str,
}

struct Lexer<'a> {
    source: &'a str,
    index: usize,
    line: usize,
    found: Vec<Comment<'a>>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            index: 0,
            line: 1,
            found: Vec::new(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.source[self.index..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn advance(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.index += next.len_utf8();
        if next == '\n' {
            self.line += 1;
        }
        Some(next)
    }

    fn skip_until(&mut self, stop: char) {
        while self.peek().is_some_and(|next| next != stop) {
            self.advance();
        }
    }

    fn skip_shebang(&mut self) {
        if let Some(after) = self.source.strip_prefix("#!")
            && !starts_inner_attribute(after)
        {
            self.skip_until('\n');
        }
    }

    fn push(&mut self, start: usize, line: usize, kind: Kind) {
        let line_start = self.source[..start]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        self.found.push(Comment {
            line,
            standalone: self.source[line_start..start].trim().is_empty(),
            kind,
            text: &self.source[start..self.index],
        });
    }

    fn line_comment(&mut self) {
        let (start, line) = (self.index, self.line);
        self.skip_until('\n');
        let text = &self.source[start..self.index];
        let kind = if text.starts_with("//!") {
            Kind::InnerDoc
        } else if text.starts_with("///") && !text.starts_with("////") {
            Kind::OuterDoc
        } else {
            Kind::Line
        };
        self.push(start, line, kind);
    }

    fn block_comment(&mut self) {
        let (start, line) = (self.index, self.line);
        let mut depth = 0_usize;
        loop {
            if self.rest().starts_with("/*") {
                depth += 1;
                self.index += 2;
            } else if self.rest().starts_with("*/") {
                depth -= 1;
                self.index += 2;
                if depth == 0 {
                    break;
                }
            } else if self.advance().is_none() {
                break;
            }
        }
        let text = &self.source[start..self.index];
        let kind = if text.starts_with("/*!") {
            Kind::InnerDoc
        } else if text.starts_with("/**") && !text.starts_with("/***") && text != "/**/" {
            Kind::OuterDoc
        } else {
            Kind::Block
        };
        self.push(start, line, kind);
    }

    fn string(&mut self) {
        self.advance();
        while let Some(next) = self.advance() {
            match next {
                '\\' => {
                    self.advance();
                }
                '"' => break,
                _ => {}
            }
        }
    }

    fn raw_string(&mut self, hashes: usize) {
        self.index += hashes;
        self.advance();
        let closing = format!("\"{}", "#".repeat(hashes));
        while !self.rest().is_empty() && !self.rest().starts_with(&closing) {
            self.advance();
        }
        self.index = (self.index + closing.len()).min(self.source.len());
    }

    fn quote(&mut self) {
        self.advance();
        if self.peek() == Some('\\') {
            self.advance();
            self.advance();
            self.skip_until('\'');
            self.advance();
            return;
        }
        let mut chars = self.rest().chars();
        if chars.next().is_some() && chars.next() == Some('\'') {
            self.advance();
            self.advance();
        }
    }

    fn word(&mut self) {
        let start = self.index;
        while self
            .peek()
            .is_some_and(|next| next == '_' || next.is_alphanumeric())
        {
            self.advance();
        }
        if matches!(&self.source[start..self.index], "r" | "br" | "cr") {
            let hashes = self.rest().bytes().take_while(|byte| *byte == b'#').count();
            if self.rest()[hashes..].starts_with('"') {
                self.raw_string(hashes);
            }
        }
    }

    fn step(&mut self) {
        match self.peek() {
            Some('/') if self.rest().starts_with("//") => self.line_comment(),
            Some('/') if self.rest().starts_with("/*") => self.block_comment(),
            Some('"') => self.string(),
            Some('\'') => self.quote(),
            Some(next) if next == '_' || next.is_alphabetic() => self.word(),
            _ => {
                self.advance();
            }
        }
    }
}

fn starts_inner_attribute(after_bang: &str) -> bool {
    let mut probe = Lexer::new(after_bang);
    loop {
        match probe.peek() {
            Some(next) if next.is_whitespace() => {
                probe.advance();
            }
            Some('/') if probe.rest().starts_with("//") || probe.rest().starts_with("/*") => {
                probe.step();
                if probe
                    .found
                    .last()
                    .is_some_and(|comment| !matches!(comment.kind, Kind::Line | Kind::Block))
                {
                    return false;
                }
            }
            next => return next == Some('['),
        }
    }
}

fn comments(source: &str) -> Vec<Comment<'_>> {
    let mut lexer = Lexer::new(source);
    lexer.skip_shebang();
    while lexer.peek().is_some() {
        lexer.step();
    }
    lexer.found
}

fn blocks(comments: Vec<Comment<'_>>) -> Vec<Vec<Comment<'_>>> {
    let mut blocks: Vec<Vec<Comment<'_>>> = Vec::new();
    for comment in comments {
        match blocks.last_mut() {
            Some(block)
                if block.last().is_some_and(|last| {
                    last.standalone
                        && comment.standalone
                        && last.kind == comment.kind
                        && last.line + 1 == comment.line
                }) =>
            {
                block.push(comment);
            }
            _ => blocks.push(vec![comment]),
        }
    }
    blocks
}

fn is_legal_header(block: &[Comment<'_>]) -> bool {
    block[0].line == 1
        && block[0].kind == Kind::Line
        && block[0].standalone
        && block.iter().any(|comment| {
            LEGAL_MARKERS
                .iter()
                .any(|marker| comment.text.contains(marker))
        })
}

fn explicit(attribute: &syn::Attribute) -> bool {
    attribute.pound_token.span.source_text().as_deref() == Some("#")
}

fn carries_doc(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::NameValue(value) => value.path.is_ident("doc"),
        syn::Meta::List(list) if list.path.is_ident("cfg_attr") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|metas| metas.iter().skip(1).any(carries_doc)),
        syn::Meta::Path(_) | syn::Meta::List(_) => false,
    }
}

#[derive(Default)]
struct Attributes {
    prose: Vec<usize>,
    safety_sections: BTreeSet<usize>,
}

impl Attributes {
    fn safety(&mut self, attrs: &[syn::Attribute], unsafe_item: bool) {
        for attribute in attrs {
            if unsafe_item
                && !explicit(attribute)
                && let syn::Meta::NameValue(doc) = &attribute.meta
                && doc.path.is_ident("doc")
                && let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(text),
                    ..
                }) = &doc.value
                && text.value().trim() == "# Safety"
            {
                self.safety_sections.insert(attribute.span().start().line);
            }
        }
    }
}

impl<'ast> Visit<'ast> for Attributes {
    fn visit_attribute(&mut self, attribute: &'ast syn::Attribute) {
        if explicit(attribute) && carries_doc(&attribute.meta) {
            self.prose.push(attribute.span().start().line);
        }
        syn::visit::visit_attribute(self, attribute);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.safety(&item.attrs, item.sig.unsafety.is_some());
        syn::visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.safety(&item.attrs, item.sig.unsafety.is_some());
        syn::visit::visit_impl_item_fn(self, item);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.safety(&item.attrs, item.sig.unsafety.is_some());
        syn::visit::visit_trait_item_fn(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.safety(&item.attrs, item.unsafety.is_some());
        syn::visit::visit_item_trait(self, item);
    }
}

fn violations(
    source: &str,
    legal_header: bool,
    notes: &[&str],
) -> Result<Vec<(usize, String)>, syn::Error> {
    let mut attributes = Attributes::default();
    attributes.visit_file(&syn::parse_file(source)?);
    let mut found: Vec<(usize, String)> = attributes
        .prose
        .iter()
        .map(|line| (*line, "a #[doc = ...] attribute".to_owned()))
        .collect();
    for block in blocks(comments(source)) {
        let first = &block[0];
        let allowed = match first.kind {
            Kind::Line => {
                first.text.starts_with("// SAFETY:")
                    || (legal_header && is_legal_header(&block))
                    || notes.contains(&first.text.trim_end())
            }
            Kind::OuterDoc => {
                first.text.trim_end() == "/// # Safety"
                    && attributes.safety_sections.contains(&first.line)
            }
            Kind::Block | Kind::InnerDoc => false,
        };
        if !allowed {
            found.extend(block.iter().map(|comment| {
                (
                    comment.line,
                    comment.text.lines().next().unwrap_or_default().to_owned(),
                )
            }));
        }
    }
    found.sort();
    Ok(found)
}

fn refused_lines(source: &str, legal_header: bool) -> Vec<usize> {
    refused_with_notes(source, legal_header, &[])
}

fn refused_with_notes(source: &str, legal_header: bool, notes: &[&str]) -> Vec<usize> {
    violations(source, legal_header, notes)
        .unwrap()
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

fn all_rust_sources(path: &Path, files: &mut Vec<PathBuf>) {
    for entry in path.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("target" | "node_modules")
            ) {
                all_rust_sources(&path, files);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(crates_root())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn rust_sources_carry_no_comments_beyond_the_allowed_forms() {
    let mut files = Vec::new();
    all_rust_sources(crates_root(), &mut files);
    assert!(
        files.len() > 1000,
        "found only {} Rust sources",
        files.len()
    );
    let mut found = Vec::new();
    for path in files {
        let path_name = relative(&path);
        let source = std::fs::read_to_string(&path).unwrap();
        let legal_header = LEGAL_HEADERS.contains(&path_name.as_str());
        let notes: Vec<&str> = OUTSIDE_DEPENDENCY_NOTES
            .iter()
            .filter(|(path, _)| *path == path_name)
            .map(|(_, note)| *note)
            .collect();
        for (line, text) in violations(&source, legal_header, &notes)
            .unwrap_or_else(|error| panic!("{path_name} does not parse: {error}"))
        {
            found.push(format!("{path_name}:{line}: {text}"));
        }
    }
    assert!(
        found.is_empty(),
        "comments outside the forms the Comment Style in AGENTS.md allows; \
         put rationale in the commit message or pull request instead:\n{}",
        found.join("\n")
    );
}

#[test]
fn every_listed_legal_header_is_still_present() {
    for path in LEGAL_HEADERS {
        let source = std::fs::read_to_string(crates_root().join(path)).unwrap();
        assert!(
            blocks(comments(&source))
                .first()
                .is_some_and(|block| is_legal_header(block)),
            "{path} no longer starts with a legal header; remove it from LEGAL_HEADERS"
        );
    }
}

#[test]
fn every_listed_outside_dependency_note_is_still_present() {
    for (path, note) in OUTSIDE_DEPENDENCY_NOTES {
        let source = std::fs::read_to_string(crates_root().join(path)).unwrap();
        assert!(
            blocks(comments(&source))
                .iter()
                .any(|block| block[0].text.trim_end() == note),
            "{path} no longer carries {note:?}; remove it from OUTSIDE_DEPENDENCY_NOTES"
        );
    }
}

#[test]
fn the_scanner_ignores_comment_markers_inside_literals_and_lifetimes() {
    let source = r##"let a = "// not a comment /* nor this */";
let b = r#"raw "// inside" "#;
let c = br#"/*"#;
let d = '/'; let e = '"'; let f = b'/';
fn g<'a>(x: &'a str) -> &'a str { 'outer: loop { break 'outer x; } }
let h = "escaped \" // still a string";
let i = '\''; let j = '\u{2F}'; let k = '\\';
let l = r#type;
let m = c"/* c string */";
let n = "multi
line // string";
// plain
/* block /* nested */ still block */
/// outer doc
//! inner doc
/** outer block doc */
/*! inner block doc */
//// four slashes
/***/
/**/
"##;
    let found: Vec<_> = comments(source)
        .into_iter()
        .map(|comment| (comment.line, comment.kind, comment.text))
        .collect();
    assert_eq!(
        found,
        [
            (12, Kind::Line, "// plain"),
            (13, Kind::Block, "/* block /* nested */ still block */"),
            (14, Kind::OuterDoc, "/// outer doc"),
            (15, Kind::InnerDoc, "//! inner doc"),
            (16, Kind::OuterDoc, "/** outer block doc */"),
            (17, Kind::InnerDoc, "/*! inner block doc */"),
            (18, Kind::Line, "//// four slashes"),
            (19, Kind::Block, "/***/"),
            (20, Kind::Block, "/**/"),
        ]
    );
}

#[test]
fn a_shebang_is_skipped_but_an_inner_attribute_after_whitespace_or_comments_is_read() {
    assert!(comments("#!/usr/bin/env rust-script // not a comment\nfn main() {}\n").is_empty());
    for source in [
        "#! [allow(dead_code)] // disallowed",
        "#! /* disallowed */ [allow(dead_code)]",
        "#! // disallowed\n[allow(dead_code)]",
    ] {
        let found = comments(source);
        assert_eq!(found.len(), 1, "{source:?}");
        assert_eq!(found[0].line, 1, "{source:?}");
        assert!(found[0].text.contains("disallowed"), "{source:?}");
    }
}

#[test]
fn safety_blocks_safety_sections_and_legal_headers_are_allowed() {
    let source = "// Copyright 2026 Example\n// Licensed under the MIT License.\n\nfn f() {\n    // SAFETY: the pointer is valid.\n    // It stays valid for the call.\n    unsafe {}\n}\n/// # Safety\n///\n/// The caller owns `fd`.\npub unsafe fn g() {}\n/// # Safety\n/// Implementors uphold the contract.\npub unsafe trait T {}\n";
    assert!(refused_lines(source, true).is_empty());
    assert_eq!(
        refused_lines(source, false),
        [1, 2],
        "a legal header is allowed only where listed"
    );
}

#[test]
fn a_linked_note_is_allowed_only_where_it_is_reviewed() {
    let source = "fn f() {}\n// The vendor closes early: https://github.com/example/vendor/issues/1\n// so the read retries.\nfn h() {}\n";
    assert_eq!(refused_lines(source, true), [2, 3]);
    assert!(
        refused_with_notes(
            source,
            false,
            &["// The vendor closes early: https://github.com/example/vendor/issues/1"]
        )
        .is_empty()
    );
}

#[test]
fn trailing_comments_never_join_an_allowed_block() {
    assert_eq!(
        refused_lines(
            "fn f(p: *const u8) {\n    // SAFETY: p is valid.\n    let v = unsafe { *p }; // arbitrary note\n    let w = v + 1; // another note\n}\n",
            false
        ),
        [3, 4]
    );
    assert_eq!(
        refused_with_notes(
            "fn f() {\n    let a = 1; // arbitrary note\n    let b = 2; // another note\n    // https://example.com\n}\n",
            false,
            &["// https://example.com"]
        ),
        [2, 3]
    );
    assert_eq!(refused_lines("use foo; // arbitrary note\n", true), [1]);
    assert_eq!(
        refused_lines(
            "// Copyright 2026 Example\n// Licensed under the MIT License.\nuse foo; // arbitrary note\n",
            true
        ),
        [3]
    );
}

#[test]
fn doc_attributes_are_refused_like_doc_comments() {
    let source = "#![doc = \"Module prose\"]\n#[doc = \"Arbitrary prose\"]\nfn a() {}\n#[cfg_attr(test, doc = \"Prose\")]\nfn b() {}\n#[doc(hidden)]\nfn c() {}\n";
    assert_eq!(refused_lines(source, false), [1, 2, 4]);
    assert_eq!(refused_lines("/// sugared\nfn d() {}\n", false), [1]);
}

#[test]
fn a_safety_section_must_be_an_exact_heading_on_an_unsafe_item() {
    assert_eq!(
        refused_lines("/// # Safety-note\npub unsafe fn f() {}\n", false),
        [1]
    );
    assert_eq!(
        refused_lines("/// # Safety\n/// None needed.\npub fn g() {}\n", false),
        [1, 2]
    );
    assert!(
        refused_lines(
            "impl S {\n    /// # Safety\n    pub unsafe fn h() {}\n}\n",
            false
        )
        .is_empty()
    );
}

#[test]
fn a_listed_file_needs_a_legal_marker_in_its_header() {
    assert_eq!(
        refused_lines("// Just a note.\n// More of it.\nfn f() {}\n", true),
        [1, 2]
    );
}

#[test]
fn doc_comments_block_comments_and_plain_notes_are_refused() {
    let source = "//! Module doc.\n/// Item doc.\nfn f() {}\n/* block */\n// A plain note.\nconst X: u8 = 1; // trailing\n/// Summary.\n/// # Safety\n/// SAFETY: in a doc comment.\nunsafe fn g() {}\n/* SAFETY: in a block comment. */\n";
    assert_eq!(refused_lines(source, true), [1, 2, 4, 5, 6, 7, 8, 9, 11]);
}
