use std::path::{Path, PathBuf};

use super::crates_root;

const LEGAL_HEADERS: [&str; 2] = [
    "garcon-agent-opencode/src/agents/opencode/jsonc.rs",
    "garcon-js/src/date_parse/parser.rs",
];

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
        if self.source.starts_with("#!") && !self.source.starts_with("#![") {
            self.skip_until('\n');
        }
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
        self.found.push(Comment { line, kind, text });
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
        self.found.push(Comment { line, kind, text });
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
}

fn comments(source: &str) -> Vec<Comment<'_>> {
    let mut lexer = Lexer {
        source,
        index: 0,
        line: 1,
        found: Vec::new(),
    };
    lexer.skip_shebang();
    while let Some(next) = lexer.peek() {
        match next {
            '/' if lexer.rest().starts_with("//") => lexer.line_comment(),
            '/' if lexer.rest().starts_with("/*") => lexer.block_comment(),
            '"' => lexer.string(),
            '\'' => lexer.quote(),
            '_' => lexer.word(),
            letter if letter.is_alphabetic() => lexer.word(),
            _ => {
                lexer.advance();
            }
        }
    }
    lexer.found
}

fn allowed(block: &[Comment<'_>], legal_header: bool) -> bool {
    let first = &block[0];
    match first.kind {
        Kind::Line => {
            first.text.starts_with("// SAFETY:")
                || (legal_header && first.line == 1)
                || block
                    .iter()
                    .any(|comment| comment.text.contains("https://"))
        }
        Kind::OuterDoc => first.text.starts_with("/// # Safety"),
        Kind::Block | Kind::InnerDoc => false,
    }
}

fn disallowed(source: &str, legal_header: bool) -> Vec<Comment<'_>> {
    let mut blocks: Vec<Vec<Comment<'_>>> = Vec::new();
    for comment in comments(source) {
        match blocks.last_mut() {
            Some(block)
                if block.last().is_some_and(|last| {
                    last.kind == comment.kind && last.line + 1 == comment.line
                }) =>
            {
                block.push(comment);
            }
            _ => blocks.push(vec![comment]),
        }
    }
    blocks
        .into_iter()
        .filter(|block| !allowed(block, legal_header))
        .flatten()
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
        for comment in disallowed(&source, LEGAL_HEADERS.contains(&path_name.as_str())) {
            found.push(format!(
                "{path_name}:{}: {}",
                comment.line,
                comment.text.lines().next().unwrap_or_default()
            ));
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
            comments(&source)
                .first()
                .is_some_and(|comment| comment.line == 1 && comment.kind == Kind::Line),
            "{path} no longer starts with a legal header; remove it from LEGAL_HEADERS"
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
fn the_scanner_skips_a_shebang_but_not_an_inner_attribute() {
    assert!(comments("#!/usr/bin/env rust-script\nfn main() {}\n").is_empty());
    assert_eq!(
        comments("#![doc = \"x\"]\n// note\n")[0].line,
        2,
        "an inner attribute is not a shebang"
    );
}

#[test]
fn safety_blocks_safety_sections_legal_headers_and_linked_notes_are_allowed() {
    let source = "// Copyright 2026 Example\n// Licensed under the MIT License.\n\nfn f() {\n    // SAFETY: the pointer is valid.\n    // It stays valid for the call.\n    unsafe {}\n}\n/// # Safety\n///\n/// The caller owns `fd`.\npub unsafe fn g() {}\n// The vendor closes early: https://github.com/example/vendor/issues/1\n// so the read retries.\nfn h() {}\n";
    assert!(disallowed(source, true).is_empty());
    let unlisted: Vec<_> = disallowed(source, false)
        .into_iter()
        .map(|comment| comment.line)
        .collect();
    assert_eq!(
        unlisted,
        [1, 2],
        "a legal header is allowed only where listed"
    );
}

#[test]
fn doc_comments_block_comments_and_plain_notes_are_refused() {
    let source = "//! Module doc.\n/// Item doc.\nfn f() {}\n/* block */\n// A plain note.\nlet x = 1; // trailing\n/// Summary.\n/// # Safety\n/// SAFETY: in a doc comment.\nfn g() {}\n/* SAFETY: in a block comment. */\n";
    let refused: Vec<_> = disallowed(source, true)
        .into_iter()
        .map(|comment| (comment.line, comment.kind))
        .collect();
    assert_eq!(
        refused,
        [
            (1, Kind::InnerDoc),
            (2, Kind::OuterDoc),
            (4, Kind::Block),
            (5, Kind::Line),
            (6, Kind::Line),
            (7, Kind::OuterDoc),
            (8, Kind::OuterDoc),
            (9, Kind::OuterDoc),
            (11, Kind::Block),
        ]
    );
}
