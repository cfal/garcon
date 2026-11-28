use std::{fmt::Write, ops::Range, sync::LazyLock};

use garcon_js::{json, trim, utf16};
use garcon_stores::shares::ShareSnapshotHeader;
use regex::Regex;

static TITLE: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: the HTML title pattern is fixed.
    Regex::new(r"<title>[^<]*</title>").expect("literal HTML title pattern")
});
static APPLE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    const S: &str =
        r"[\t-\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}]";
    // INFALLIBLE: both the meta tag pattern and its spacing class are fixed.
    Regex::new(&format!(
        r#"<meta{S}+name="apple-mobile-web-app-title"{S}+content="[^"]*"{S}*/?>"#
    ))
    .expect("literal Apple title pattern")
});
static BODY: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: the HTML body pattern is fixed.
    Regex::new(r"<body[^>]*>").expect("literal HTML body pattern")
});
const FALLBACK_ID: &str = "garcon-shared-fallback";

pub struct SharePage<'a> {
    pub snapshot: &'a ShareSnapshotHeader,
    pub token: &'a str,
    pub canonical_url: &'a str,
    pub app_title: &'a str,
    pub app_title_version: u64,
    pub base_path: &'a str,
}

impl SharePage<'_> {
    fn title(&self) -> &str {
        let title = trim(&self.snapshot.entry.title);
        if title.is_empty() {
            "Shared chat"
        } else {
            title
        }
    }

    fn agent(&self) -> &str {
        let agent = &self.snapshot.entry.agent_id;
        if agent.is_empty() { "agent" } else { agent }
    }

    fn description(&self) -> String {
        let title = trim(&self.snapshot.entry.title);
        if title.is_empty() || title == "Untitled Chat" {
            return format!("Shared {} conversation", self.agent());
        }
        if utf16::len(title) > 200 {
            let description =
                String::from_utf16_lossy(&title.encode_utf16().take(199).collect::<Vec<_>>());
            return format!("{description}\u{2026}");
        }
        title.to_owned()
    }

    fn transcript_href(&self) -> String {
        let mut path = format!("{}/shared/llm/", self.base_path);
        for byte in self.token.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                path.push(char::from(byte));
            } else {
                let _ = write!(path, "%{byte:02X}");
            }
        }
        escape_html(&path)
    }

    fn head_tags(&self) -> String {
        let title = escape_html(self.title());
        let site = escape_html(self.app_title);
        let description = escape_html(&self.description());
        let href = self.transcript_href();
        let mut tags = vec![
            format!("<title>{title} \u{b7} {site}</title>"),
            "<meta property=\"og:type\" content=\"article\" />".into(),
            format!("<meta property=\"og:site_name\" content=\"{site}\" />"),
            format!("<meta property=\"og:title\" content=\"{title}\" />"),
            format!("<meta property=\"og:description\" content=\"{description}\" />"),
        ];
        if !self.canonical_url.is_empty() {
            tags.push(format!(
                "<meta property=\"og:url\" content=\"{}\" />",
                escape_html(self.canonical_url)
            ));
        }
        tags.extend([
            "<meta name=\"twitter:card\" content=\"summary\" />".into(),
            format!("<meta name=\"twitter:title\" content=\"{title}\" />"),
            format!("<meta name=\"twitter:description\" content=\"{description}\" />"),
            format!("<link rel=\"alternate\" type=\"text/plain\" title=\"Plain-text transcript for LLMs\" href=\"{href}\" />"),
        ]);
        tags.join("\n\t\t")
    }

    fn apple_title(&self) -> String {
        format!(
            "<meta name=\"apple-mobile-web-app-title\" content=\"{}\" />",
            escape_html(self.app_title)
        )
    }

    fn fallback(&self, removable: bool) -> String {
        let mut body = format!(
            "<main id=\"{FALLBACK_ID}\"><h1>{}</h1><p>Shared {} conversation with {} messages.</p><p><a href=\"{}\">Read the full plain-text transcript</a></p></main>",
            escape_html(self.title()),
            escape_html(self.agent()),
            self.snapshot.message_count,
            self.transcript_href()
        );
        if removable {
            let _ = write!(
                body,
                "<script>document.getElementById(\"{FALLBACK_ID}\")?.remove()</script>"
            );
        }
        body
    }

    pub fn inject(&self, shell: &str) -> String {
        let head = self.head_tags();
        let mut html = if let Some(title) = TITLE.find(shell) {
            replace(shell, title.range(), &head)
        } else if let Some(end) = head_end(shell) {
            replace(shell, end, &format!("\t\t{head}\n\t</head>"))
        } else {
            shell.to_owned()
        };
        if let Some(meta) = APPLE_TITLE.find(&html) {
            html = replace(&html, meta.range(), &self.apple_title());
        }
        if let Some(end) = head_end(&html) {
            let embedded = json::stringify(
                &serde_json::json!({"title":self.app_title,"version":self.app_title_version}),
            )
            .replace('<', "\\u003c")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
            html = replace(
                &html,
                end,
                &format!(
                    "\t\t<script>globalThis.__GARCON_APP_TITLE__={embedded}</script>\n\t</head>"
                ),
            );
        }
        if let Some(body) = BODY.find(&html) {
            html.insert_str(body.end(), &self.fallback(true));
        }
        html
    }

    pub fn standalone(&self) -> String {
        format!(
            "<!doctype html>\n<html lang=\"en\">\n\t<head>\n\t\t<meta charset=\"utf-8\" />\n\t\t<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n\t\t{}\n\t\t{}\n\t</head>\n\t<body>\n\t\t{}\n\t</body>\n</html>\n",
            self.apple_title(),
            self.head_tags(),
            self.fallback(false)
        )
    }
}

fn head_end(html: &str) -> Option<Range<usize>> {
    let start = html.find("</head>")?;
    Some(start..start + "</head>".len())
}

fn replace(html: &str, range: Range<usize>, replacement: &str) -> String {
    let mut result = String::with_capacity(html.len() + replacement.len());
    result.push_str(&html[..range.start]);
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            result.push(c);
            continue;
        }
        match chars.peek() {
            Some('$') => result.push('$'),
            Some('&') => result.push_str(&html[range.clone()]),
            Some('`') => result.push_str(&html[..range.start]),
            Some('\'') => result.push_str(&html[range.end..]),
            _ => {
                result.push('$');
                continue;
            }
        }
        chars.next();
    }
    result.push_str(&html[range.end..]);
    result
}

fn escape_html(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for c in text.chars() {
        output.push_str(match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#39;",
            _ => {
                output.push(c);
                continue;
            }
        });
    }
    output
}
