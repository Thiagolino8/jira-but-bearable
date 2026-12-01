//! Atlassian Document Format to Markdown (for reading), and CommonMark back to ADF (for comments
//! and descriptions written in the app or by an agent).

use std::borrow::Cow;

use serde_json::{Map, Value, json};

// ---------------------------------------------------------------------------------------------
// ADF → Markdown

pub fn to_markdown(doc: &Value) -> String {
    if let Some(s) = doc.as_str() {
        return s.to_owned(); // API v2 / plain text fields
    }
    let mut out = String::new();
    blocks(&doc["content"], &mut out);
    out.trim().to_owned()
}

/// The account ids `doc` mentions (`mention` nodes' `attrs.id`), each once, in order, with the
/// name the first mention of each shows (`attrs.text`, without its `@`; empty when it has none).
pub fn mentioned(doc: &Value) -> Vec<(String, String)> {
    fn walk(v: &Value, out: &mut Vec<(String, String)>) {
        if v["type"] == "mention"
            && let Some(id) = v["attrs"]["id"].as_str().filter(|id| !id.is_empty())
            && !out.iter().any(|(x, _)| x == id)
        {
            let name = v["attrs"]["text"].as_str().unwrap_or_default();
            out.push((id.to_owned(), name.strip_prefix('@').unwrap_or(name).to_owned()));
        }
        for child in items(&v["content"]) {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(doc, &mut out);
    out
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn blocks(content: &Value, out: &mut String) {
    for node in items(content) {
        block(node, out);
    }
}

fn render_blocks(content: &Value) -> String {
    let mut s = String::new();
    blocks(content, &mut s);
    s.trim_end().to_owned()
}

/// A list item's blocks, kept tight: a nested list follows its paragraph with no blank line.
fn render_item(content: &Value) -> String {
    let mut s = String::new();
    for (i, node) in items(content).iter().enumerate() {
        let mut one = String::new();
        block(node, &mut one);
        let one = one.trim_end();
        if one.is_empty() {
            continue;
        }
        if i > 0 && !s.is_empty() {
            let list = matches!(node["type"].as_str(), Some("bulletList" | "orderedList" | "taskList"));
            s.push_str(if list { "\n" } else { "\n\n" });
        }
        s.push_str(one);
    }
    s
}

fn prefixed(text: &str, first: &str, rest: &str) -> String {
    let mut s = String::new();
    for (i, line) in text.lines().enumerate() {
        let p = if i == 0 { first } else { rest };
        if line.is_empty() {
            s.push_str(p.trim_end());
        } else {
            s.push_str(p);
            s.push_str(line);
        }
        s.push('\n');
    }
    if s.is_empty() {
        s.push_str(first.trim_end());
        s.push('\n');
    }
    s
}

fn block(node: &Value, out: &mut String) {
    let content = &node["content"];
    match node["type"].as_str().unwrap_or("") {
        "paragraph" => {
            let text = literal_lines(&inline(content));
            if !text.trim().is_empty() {
                out.push_str(&text);
                out.push_str("\n\n");
            }
        }
        "heading" => {
            let level = node["attrs"]["level"].as_u64().unwrap_or(2).clamp(1, 6) as usize;
            out.push_str(&"#".repeat(level));
            out.push(' ');
            out.push_str(&inline(content).replace('\n', " "));
            out.push_str("\n\n");
        }
        "bulletList" | "orderedList" | "taskList" | "decisionList" => {
            let ordered = node["type"] == "orderedList";
            let start = node["attrs"]["order"].as_u64().unwrap_or(1);
            for (i, item) in items(content).iter().enumerate() {
                let marker = match item["type"].as_str() {
                    Some("taskItem") => {
                        if item["attrs"]["state"] == "DONE" { "- [x] ".to_owned() } else { "- [ ] ".to_owned() }
                    }
                    _ if ordered => format!("{}. ", start + i as u64),
                    _ => "- ".to_owned(),
                };
                // Task and decision items hold inline content directly; list items hold blocks.
                let body = match item["type"].as_str() {
                    Some("taskItem" | "decisionItem") => inline(&item["content"]),
                    _ => render_item(&item["content"]),
                };
                let indent = " ".repeat(marker.len());
                out.push_str(&prefixed(&body, &marker, &indent));
            }
            out.push('\n');
        }
        "codeBlock" => {
            let lang = node["attrs"]["language"].as_str().unwrap_or("");
            let code: String = items(content).iter().filter_map(|t| t["text"].as_str()).collect();
            let fence = if code.contains("```") { "~~~~" } else { "```" };
            // Exactly as stored: the reader drops only the line end before the closing fence.
            out.push_str(&format!("{fence}{lang}\n{code}\n{fence}\n\n"));
        }
        "blockquote" => {
            out.push_str(&prefixed(&render_blocks(content), "> ", "> "));
            out.push('\n');
        }
        "panel" => {
            let label = match node["attrs"]["panelType"].as_str().unwrap_or("info") {
                "note" => "Nota",
                "warning" => "Atenção",
                "error" => "Erro",
                "success" => "Sucesso",
                "tip" => "Dica",
                _ => "Info",
            };
            let body = format!("**{label}:** {}", render_blocks(content));
            out.push_str(&prefixed(&body, "> ", "> "));
            out.push('\n');
        }
        "rule" => out.push_str("---\n\n"),
        "table" => table(node, out),
        "mediaSingle" | "mediaGroup" => {
            for media in items(content) {
                let name = media["attrs"]["alt"].as_str().filter(|s| !s.is_empty()).unwrap_or("anexo");
                out.push_str(&format!("*[{}]*\n", escape(name)));
            }
            out.push('\n');
        }
        "expand" | "nestedExpand" => {
            if let Some(title) = node["attrs"]["title"].as_str().filter(|t| !t.is_empty()) {
                out.push_str(&format!("**{}**\n\n", escape(title)));
            }
            blocks(content, out);
        }
        "blockCard" | "embedCard" => {
            if let Some(url) = node["attrs"]["url"].as_str() {
                out.push_str(&format!("<{url}>\n\n"));
            }
        }
        "text" | "hardBreak" | "mention" | "emoji" | "inlineCard" | "date" | "status" => {
            // Inline content at block level (seen in some legacy documents).
            out.push_str(&inline(&Value::Array(vec![node.clone()])));
            out.push_str("\n\n");
        }
        _ => blocks(content, out), // layoutSection, layoutColumn, bodiedExtension, …
    }
}

fn table(node: &Value, out: &mut String) {
    let rows: Vec<Vec<String>> = items(&node["content"])
        .iter()
        .map(|row| {
            items(&row["content"])
                .iter()
                .map(|cell| render_blocks(&cell["content"]).replace('\n', " ").replace('|', "\\|"))
                .collect()
        })
        .collect();
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return;
    }
    for (i, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..width {
            out.push(' ');
            out.push_str(row.get(c).map_or("", String::as_str));
            out.push_str(" |");
        }
        out.push('\n');
        if i == 0 {
            out.push('|');
            out.push_str(&" --- |".repeat(width));
            out.push('\n');
        }
    }
    out.push('\n');
}

/// Paragraph text whose lines would read back as something else (a heading, a quote, a list
/// item, a rule) gets that first character escaped. Tildes are escaped in all literal text
/// ([`escape`]), so a line starting with `~~` is always a strike mark, never a fence.
fn literal_lines(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let at = line.len() - line.trim_start().len();
            let rest = &line[at..];
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if rest.starts_with(['#', '>', '-', '+', '=', '|']) {
                format!("{}\\{rest}", &line[..at])
            } else if (1..=9).contains(&digits) && rest[digits..].starts_with(['.', ')']) {
                format!("{}{}\\{}", &line[..at], &rest[..digits], &rest[digits..])
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn escape(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let needs = match c {
            '\\' | '*' | '`' | '[' | ']' | '<' | '~' => true,
            // Intraword underscores (snake_case) never emphasise; only escape at word edges.
            '_' => {
                let before = i.checked_sub(1).and_then(|j| chars.get(j)).is_some_and(|c| c.is_alphanumeric());
                let after = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
                !(before && after)
            }
            _ => false,
        };
        if needs {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

fn inline(content: &Value) -> String {
    let mut s = String::new();
    for node in items(content) {
        match node["type"].as_str().unwrap_or("") {
            "text" => s.push_str(&marked(node)),
            "hardBreak" => s.push_str("  \n"),
            "mention" => {
                let name = node["attrs"]["text"].as_str().unwrap_or("@alguém");
                if name.starts_with('@') { s.push_str(name) } else { s.push_str(&format!("@{name}")) }
            }
            "emoji" => s.push_str(node["attrs"]["text"].as_str().or(node["attrs"]["shortName"].as_str()).unwrap_or("")),
            "inlineCard" => {
                if let Some(url) = node["attrs"]["url"].as_str() {
                    s.push_str(&format!("<{url}>"));
                }
            }
            "date" => {
                let ms = node["attrs"]["timestamp"].as_str().and_then(|t| t.parse::<i64>().ok()).or(node["attrs"]["timestamp"].as_i64());
                if let Some(ms) = ms {
                    s.push_str(crate::time::absolute(ms / 1000, 0).split(',').next().unwrap_or(""));
                }
            }
            "status" => s.push_str(&format!("`{}`", node["attrs"]["text"].as_str().unwrap_or("").to_uppercase())),
            "mediaInline" => s.push_str("*[anexo]*"),
            _ => s.push_str(&inline(&node["content"])),
        }
    }
    s
}

fn marked(node: &Value) -> String {
    let raw = node["text"].as_str().unwrap_or("");
    let marks = items(&node["marks"]);
    let has = |t: &str| marks.iter().any(|m| m["type"] == t);
    if has("code") {
        let ticks = if raw.contains('`') { "`` " } else { "`" };
        let close = if raw.contains('`') { " ``" } else { "`" };
        let mut s = format!("{ticks}{raw}{close}");
        if let Some(href) = marks.iter().find(|m| m["type"] == "link").and_then(|m| m["attrs"]["href"].as_str()) {
            s = format!("[{s}]({href})");
        }
        return s;
    }
    // Emphasis can't wrap leading/trailing spaces in CommonMark, so keep them outside.
    let core = raw.trim();
    if core.is_empty() {
        return raw.to_owned();
    }
    let lead = &raw[..raw.len() - raw.trim_start().len()];
    let trail = &raw[raw.trim_end().len()..];
    let mut s = escape(core);
    if has("strike") {
        s = format!("~~{s}~~");
    }
    if has("em") {
        s = format!("*{s}*");
    }
    if has("strong") {
        s = format!("**{s}**");
    }
    if let Some(href) = marks.iter().find(|m| m["type"] == "link").and_then(|m| m["attrs"]["href"].as_str()) {
        s = format!("[{s}]({href})");
    }
    format!("{lead}{s}{trail}")
}

// ---------------------------------------------------------------------------------------------
// Markdown → ADF

/// Converts CommonMark (with GFM tables and `~~strike~~`) into ADF for comments and
/// descriptions. Single newlines inside a paragraph stay line breaks, as people expect from a
/// comment box, and bare URLs become links.
pub fn from_markdown(md: &str) -> Value {
    use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

    let mut b = Builder::default();
    for ev in Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => b.open(json!({ "type": "paragraph", "content": [] })),
                Tag::Heading { level, .. } => {
                    let n = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    b.open(json!({ "type": "heading", "attrs": { "level": n }, "content": [] }));
                }
                Tag::BlockQuote(_) => b.open(json!({ "type": "blockquote", "content": [] })),
                Tag::CodeBlock(kind) => {
                    let mut node = json!({ "type": "codeBlock", "content": [] });
                    if let CodeBlockKind::Fenced(lang) = kind
                        && let Some(lang) = lang.split_whitespace().next()
                    {
                        node["attrs"] = json!({ "language": lang });
                    }
                    b.code = Some(String::new());
                    b.open(node);
                }
                Tag::List(Some(start)) if start != 1 => b.open(json!({ "type": "orderedList", "attrs": { "order": start }, "content": [] })),
                Tag::List(Some(_)) => b.open(json!({ "type": "orderedList", "content": [] })),
                Tag::List(None) => b.open(json!({ "type": "bulletList", "content": [] })),
                Tag::Item => b.open(json!({ "type": "listItem", "content": [] })),
                Tag::Table(_) => b.open(json!({ "type": "table", "content": [] })),
                Tag::TableHead => {
                    b.head = true;
                    b.open(json!({ "type": "tableRow", "content": [] }));
                }
                Tag::TableRow => b.open(json!({ "type": "tableRow", "content": [] })),
                Tag::TableCell => b.open(json!({ "type": if b.head { "tableHeader" } else { "tableCell" }, "content": [] })),
                Tag::Emphasis => b.marks.push(json!({ "type": "em" })),
                Tag::Strong => b.marks.push(json!({ "type": "strong" })),
                Tag::Strikethrough => b.marks.push(json!({ "type": "strike" })),
                Tag::Link { dest_url, .. } => b.marks.push(link_mark(dest_url.into_string())),
                // ADF images need an upload; the image becomes its alt text, linked to its address.
                Tag::Image { dest_url, .. } => b.image = Some((dest_url.into_string(), String::new())),
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
                    b.marks.pop();
                }
                TagEnd::Image => {
                    if let Some((dest, alt)) = b.image.take() {
                        let label = if alt.trim().is_empty() { "imagem".to_owned() } else { alt };
                        if b.marks.iter().any(|m| m["type"] == "link") {
                            // Already inside a link: one link per text, so the address goes in words.
                            b.text(&format!("{label} ({dest})"), false);
                        } else {
                            let mut marks = b.marks.clone();
                            marks.push(link_mark(dest));
                            b.inline(text_node(label, marks));
                        }
                    }
                }
                TagEnd::CodeBlock => {
                    let mut code = b.code.take().unwrap_or_default();
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    if !code.is_empty() {
                        b.push(text_node(code, Vec::new()));
                    }
                    b.close();
                }
                TagEnd::TableHead => {
                    b.head = false;
                    b.close();
                }
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::Table
                | TagEnd::TableRow
                | TagEnd::TableCell => b.close(),
                _ => {}
            },
            Event::Text(t) | Event::Code(t) if b.image.is_some() => {
                if let Some((_, alt)) = b.image.as_mut() {
                    alt.push_str(&t);
                }
            }
            Event::Text(t) => match b.code.as_mut() {
                Some(code) => code.push_str(&t),
                None => b.text(&t, true),
            },
            Event::Code(t) => {
                let mut marks: Vec<Value> = b.marks.iter().filter(|m| m["type"] == "link").cloned().collect();
                marks.push(json!({ "type": "code" }));
                b.inline(text_node(t.into_string(), marks));
            }
            Event::Html(t) | Event::InlineHtml(t) => b.text(&t, false),
            Event::SoftBreak | Event::HardBreak => b.inline(json!({ "type": "hardBreak" })),
            Event::Rule => b.block(json!({ "type": "rule" })),
            _ => {}
        }
    }
    markdown_doc(b.finish())
}

fn markdown_doc(content: Vec<Value>) -> Value {
    object([
        ("version", Value::from(1)),
        ("type", Value::String("doc".into())),
        ("content", Value::Array(content)),
    ])
}

/// Open nodes, innermost last. `implicit` marks a paragraph the builder added because ADF wants
/// inline content wrapped where Markdown allows it bare (tight list items, table cells).
#[derive(Default)]
struct Builder {
    stack: Vec<(Value, bool)>,
    done: Vec<Value>,
    marks: Vec<Value>,
    code: Option<String>,
    head: bool,
    /// An image being read: its address and the alt text so far.
    image: Option<(String, String)>,
}

impl Builder {
    fn open(&mut self, node: Value) {
        self.end_implicit();
        self.stack.push((node, false));
    }

    fn close(&mut self) {
        self.end_implicit();
        if let Some((node, _)) = self.stack.pop() {
            self.push(node);
        }
    }

    fn end_implicit(&mut self) {
        if self.stack.last().is_some_and(|(_, implicit)| *implicit) {
            let (node, _) = self.stack.pop().expect("checked");
            self.push(node);
        }
    }

    /// Appends a finished node to the innermost open one (or the document).
    fn push(&mut self, node: Value) {
        self.content().push(node);
    }

    fn content(&mut self) -> &mut Vec<Value> {
        match self.stack.last_mut() {
            Some((parent, _)) => parent["content"].as_array_mut().expect("open nodes have content"),
            None => &mut self.done,
        }
    }

    fn block(&mut self, node: Value) {
        self.end_implicit();
        self.push(node);
    }

    fn inline(&mut self, node: Value) {
        self.open_implicit();
        self.push(node);
    }

    fn open_implicit(&mut self) {
        let wants_block = self.stack.last().is_none_or(|(n, _)| matches!(n["type"].as_str(), Some("listItem" | "tableCell" | "tableHeader" | "blockquote")));
        if wants_block {
            self.stack.push((json!({ "type": "paragraph", "content": [] }), true));
        }
    }

    fn text(&mut self, t: &str, autolink: bool) {
        if t.is_empty() {
            return;
        }
        self.open_implicit();
        let marks = &self.marks;
        let out = self.stack.last_mut().expect("inline content has a parent").0["content"].as_array_mut().expect("open nodes have content");
        if autolink && !marks.iter().any(|m| m["type"] == "link") {
            push_text(out, t, marks);
        } else {
            out.push(text_node(t.to_owned(), marks.to_vec()));
        }
    }

    fn finish(mut self) -> Vec<Value> {
        while !self.stack.is_empty() {
            self.close();
        }
        self.done
    }
}

fn text_node(text: String, marks: Vec<Value>) -> Value {
    let mut fields = Map::new();
    fields.insert("type".into(), Value::String("text".into()));
    fields.insert("text".into(), Value::String(text));
    if !marks.is_empty() {
        fields.insert("marks".into(), Value::Array(marks));
    }
    Value::Object(fields)
}

fn link_mark(href: String) -> Value {
    object([
        ("type", Value::String("link".into())),
        ("attrs", object([("href", Value::String(href))])),
    ])
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        map.insert(key.into(), value);
    }
    Value::Object(map)
}

/// `text` as text nodes, with bare `http(s)://` URLs as links.
fn push_text(out: &mut Vec<Value>, text: &str, marks: &[Value]) {
    let mut rest = text;
    while let Some((start, _)) = rest.match_indices("http").find(|(at, _)| rest[at + 4..].starts_with("://") || rest[at + 4..].starts_with("s://")) {
        let end = rest[start..].find(char::is_whitespace).map_or(rest.len(), |e| start + e);
        let url = rest[start..end].trim_end_matches(['.', ',', ';', ':', ')', '!', '?']);
        let end = start + url.len();
        if start > 0 {
            out.push(text_node(rest[..start].to_owned(), marks.to_vec()));
        }
        let mut m = marks.to_vec();
        m.push(link_mark(url.to_owned()));
        out.push(text_node(url.to_owned(), m));
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        out.push(text_node(rest.to_owned(), marks.to_vec()));
    }
}

/// The first node, mark or structure in `doc` that the Markdown view can't carry back to Jira (a
/// mention, an image, a smart link, a merged cell, a coloured word…), by its ADF name. Anything
/// not known to survive counts. `None` when replacing the description from its Markdown loses
/// nothing but layout details.
pub fn lossy_node(doc: &Value) -> Option<String> {
    const NODES: [&str; 15] = [
        "doc", "paragraph", "text", "heading", "bulletList", "orderedList", "listItem", "codeBlock", "blockquote", "rule", "hardBreak", "table",
        "tableRow", "tableHeader", "tableCell",
    ];
    const MARKS: [&str; 5] = ["strong", "em", "code", "strike", "link"];
    if doc.is_null() {
        return None;
    }
    let kind = doc["type"].as_str().unwrap_or("?");
    if !NODES.contains(&kind) {
        return Some(kind.to_owned());
    }
    // Markdown tables have exactly one header row, first.
    if kind == "table" {
        let headed = items(&doc["content"]).iter().enumerate().all(|(i, row)| items(&row["content"]).iter().all(|c| (c["type"] == "tableHeader") == (i == 0)));
        if !headed {
            return Some("tabela sem uma linha de cabeçalho no topo".into());
        }
    }
    if matches!(kind, "tableCell" | "tableHeader") {
        let span = |k: &str| doc["attrs"][k].as_u64().is_some_and(|n| n > 1);
        if span("colspan") || span("rowspan") {
            return Some("célula mesclada".into());
        }
        if doc["attrs"]["background"].as_str().is_some_and(|b| !b.is_empty()) {
            return Some("célula com cor".into());
        }
        // A Markdown cell holds one line of text.
        let content = items(&doc["content"]);
        if content.len() > 1 || content.iter().any(|c| c["type"] != "paragraph" || items(&c["content"]).iter().any(|n| n["type"] == "hardBreak")) {
            return Some("célula com vários blocos".into());
        }
    }
    let marks = items(&doc["marks"]);
    if let Some(m) = marks.iter().find_map(|m| m["type"].as_str().filter(|t| !MARKS.contains(t))) {
        return Some(m.to_owned());
    }
    // Markdown keeps a link's address only: a title or a reference to media would be lost.
    let more = |m: &Value| m["type"] == "link" && m["attrs"].as_object().is_some_and(|a| a.iter().any(|(k, v)| k != "href" && !v.is_null()));
    if marks.iter().any(more) {
        return Some("link com título".into());
    }
    // Inline code in Markdown can't also be bold, italic or struck through.
    if marks.iter().any(|m| m["type"] == "code") && marks.iter().any(|m| matches!(m["type"].as_str(), Some("strong" | "em" | "strike"))) {
        return Some("código com outra formatação".into());
    }
    items(&doc["content"]).iter().find_map(lossy_node)
}

/// Why replacing `doc` with its own Markdown would change it, if it would: a node or mark
/// Markdown can't carry ([`lossy_node`]), or a structure that reads back as another. Only layout
/// details are allowed to differ (whitespace at line edges, empty paragraphs, table widths).
pub fn lossy(doc: &Value) -> Option<String> {
    if doc.is_null() {
        return None;
    }
    lossy_node(doc).or_else(|| {
        let roundtrip = from_markdown(&to_markdown(doc));
        (!Shape::new(doc).same_as(&Shape::new(&roundtrip))).then(|| "formatação que não volta igual".to_owned())
    })
}

fn code_text(content: &[Value]) -> Cow<'_, str> {
    let mut fragments = content.iter().filter_map(|t| t["text"].as_str());
    let first = fragments.next().unwrap_or("");
    match fragments.next() {
        None => Cow::Borrowed(first),
        Some(second) => Cow::Owned([first, second].into_iter().chain(fragments).collect()),
    }
}

/// Only the part of a node that must survive the trip through Markdown.
struct Shape<'a> {
    kind: &'a str,
    attrs: &'a Value,
    content: ShapeContent<'a>,
}

enum ShapeContent<'a> {
    Code(Cow<'a, str>),
    Inline(Vec<Run<'a>>),
    Blocks(&'a [Value]),
}

impl<'a> Shape<'a> {
    fn new(node: &'a Value) -> Self {
        let kind = node["type"].as_str().unwrap_or("");
        let content = items(&node["content"]);
        let content = if kind == "codeBlock" {
            ShapeContent::Code(code_text(content))
        } else if content.iter().any(|n| matches!(n["type"].as_str(), Some("text" | "hardBreak"))) {
            ShapeContent::Inline(inline_shape(content))
        } else {
            ShapeContent::Blocks(content)
        };
        Self { kind, attrs: &node["attrs"], content }
    }

    fn same_as(&self, other: &Self) -> bool {
        if self.kind != other.kind {
            return false;
        }
        match self.kind {
            "heading" if self.attrs["level"] != other.attrs["level"] => return false,
            "orderedList" if order(self.attrs) != order(other.attrs) => return false,
            _ => {}
        }
        match (&self.content, &other.content) {
            (ShapeContent::Code(a), ShapeContent::Code(b)) => {
                self.attrs["language"].as_str().unwrap_or("") == other.attrs["language"].as_str().unwrap_or("") && a == b
            }
            (ShapeContent::Inline(a), ShapeContent::Inline(b)) => a == b,
            (ShapeContent::Blocks(a), ShapeContent::Blocks(b)) => {
                let mut a = a.iter().map(Self::new).filter(|s| !s.empty_paragraph());
                let mut b = b.iter().map(Self::new).filter(|s| !s.empty_paragraph());
                loop {
                    match (a.next(), b.next()) {
                        (Some(a), Some(b)) if a.same_as(&b) => (),
                        (None, None) => return true,
                        _ => return false,
                    }
                }
            }
            _ => false,
        }
    }

    fn empty_paragraph(&self) -> bool {
        self.kind == "paragraph" && match &self.content {
            ShapeContent::Inline(runs) => runs.is_empty(),
            _ => true,
        }
    }
}

fn order(attrs: &Value) -> u64 {
    attrs["order"].as_u64().unwrap_or(1)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark<'a> {
    Name(&'a str),
    Link(&'a str),
}

#[derive(PartialEq, Eq)]
struct TextRun<'a> {
    marks: Vec<Mark<'a>>,
    text: Cow<'a, str>,
}

// None is a line break.
type Run<'a> = Option<TextRun<'a>>;

fn append_text<'a>(dest: &mut Cow<'a, str>, text: Cow<'a, str>) {
    if dest.is_empty() {
        *dest = text;
    } else if !text.is_empty() {
        dest.to_mut().push_str(&text);
    }
}

/// Inline content as runs of text with the same marks, and line breaks.
fn inline_shape<'a>(content: &'a [Value]) -> Vec<Run<'a>> {
    let mut runs: Vec<Run<'a>> = Vec::new();
    let push = |runs: &mut Vec<Run<'a>>, marks: Vec<Mark<'a>>, text: &'a str| match runs.last_mut() {
        Some(Some(run)) if run.marks == marks => append_text(&mut run.text, Cow::Borrowed(text)),
        _ => runs.push(Some(TextRun { marks, text: Cow::Borrowed(text) })),
    };
    for n in content {
        if n["type"] == "hardBreak" {
            runs.push(None);
            continue;
        }
        let raw = n["text"].as_str().unwrap_or("");
        // A link to itself is what a bare address becomes; Markdown adds those.
        let mut marks: Vec<_> = items(&n["marks"])
            .iter()
            .filter_map(|m| {
                let kind = m["type"].as_str().unwrap_or("");
                if kind == "link" && let Some(href) = m["attrs"]["href"].as_str() {
                    (href != raw).then_some(Mark::Link(href))
                } else {
                    Some(Mark::Name(kind))
                }
            })
            .collect();
        marks.sort_unstable();
        marks.dedup();
        let untrimmed = marks.is_empty() || marks.contains(&Mark::Name("code"));
        for (i, line) in raw.split('\n').enumerate() {
            if i > 0 {
                runs.push(None);
            }
            // Spaces at the edges of emphasis sit outside it in Markdown.
            let core = if untrimmed { line } else { line.trim() };
            let lead = line.find(core).unwrap_or(0);
            push(&mut runs, Vec::new(), &line[..lead]);
            push(&mut runs, marks.clone(), core);
            push(&mut runs, Vec::new(), &line[lead + core.len()..]);
        }
    }
    // Trim only the runs that originally touched a line edge, then discard empty runs.
    let mut out: Vec<Run<'_>> = Vec::new();
    let mut runs = runs.into_iter().peekable();
    let mut starts = true;
    while let Some(run) = runs.next() {
        let Some(mut run) = run else {
            out.push(None);
            starts = true;
            continue;
        };
        let ends = runs.peek().is_none_or(Option::is_none);
        let text = &mut run.text;
        let start = if starts { text.len() - text.trim_start().len() } else { 0 };
        let len = if ends { text[start..].trim_end().len() } else { text.len() - start };
        starts = false;
        if len == 0 {
            continue;
        }
        if start != 0 || len != text.len() {
            match text {
                Cow::Borrowed(s) => *s = &s[start..start + len],
                Cow::Owned(s) => {
                    s.truncate(start + len);
                    drop(s.drain(..start));
                }
            }
        }
        match out.last_mut() {
            Some(Some(prev)) if prev.marks == run.marks => append_text(&mut prev.text, run.text),
            _ => out.push(Some(run)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_mention_once_at_any_depth() {
        let doc = json!({"type":"doc","content":[
            {"type":"paragraph","content":[{"type":"mention","attrs":{"id":"ana","text":"@Ana"}},{"type":"text","text":" e "},{"type":"mention","attrs":{"id":"caio","text":"@Caio"}}]},
            {"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"mention","attrs":{"id":"ana"}},{"type":"mention","attrs":{"text":"@sem id"}}]}]}]}
        ]});
        assert_eq!(mentioned(&doc), [("ana".to_owned(), "Ana".to_owned()), ("caio".to_owned(), "Caio".to_owned())]);
    }

    #[test]
    fn snake_case_stays_plain() {
        let adf = from_markdown("use user_id_field here");
        assert_eq!(adf["content"][0]["content"], json!([{ "type": "text", "text": "use user_id_field here" }]));
        assert_eq!(to_markdown(&adf), "use user_id_field here");
    }

    #[test]
    fn reads_jira_nodes() {
        let doc = json!({"type":"doc","version":1,"content":[
            {"type":"panel","attrs":{"panelType":"warning"},"content":[{"type":"paragraph","content":[{"type":"text","text":"cuidado"}]}]},
            {"type":"paragraph","content":[{"type":"mention","attrs":{"text":"@Ana"}},{"type":"text","text":" veja "},{"type":"inlineCard","attrs":{"url":"https://a.b"}}]},
            {"type":"taskList","content":[{"type":"taskItem","attrs":{"state":"DONE"},"content":[{"type":"text","text":"feito"}]}]},
            {"type":"table","content":[{"type":"tableRow","content":[{"type":"tableHeader","content":[{"type":"paragraph","content":[{"type":"text","text":"A"}]}]}]},{"type":"tableRow","content":[{"type":"tableCell","content":[{"type":"paragraph","content":[{"type":"text","text":"1"}]}]}]}]}
        ]});
        let md = to_markdown(&doc);
        assert_eq!(md, "> **Atenção:** cuidado\n\n@Ana veja <https://a.b>\n\n- [x] feito\n\n| A |\n| --- |\n| 1 |");
    }

    #[test]
    fn lossy_reports_unsupported_nodes_and_marks_even_when_nested() {
        let panel = json!({"type":"doc","content":[{"type":"panel","content":[{"type":"paragraph"}]}]});
        let card = json!({"type":"doc","content":[{"type":"paragraph","content":[{"type":"inlineCard","attrs":{"url":"https://a.b"}}]}]});
        let merged = json!({"type":"doc","content":[{"type":"table","content":[{"type":"tableRow","content":[{"type":"tableHeader","attrs":{"colspan":2},"content":[{"type":"paragraph"}]}]}]}]});
        let plain = from_markdown("> text");
        let mut marked = plain.clone();
        marked["content"][0]["content"][0]["content"][0]["marks"] = json!([{ "type": "underline" }, { "type": "subsup" }]);
        let titled = json!({"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"doc","marks":[{"type":"link","attrs":{"href":"https://a.b","title":"Guia"}}]}]}]});
        for (doc, why) in [
            (titled, Some("link com título")),
            (panel, Some("panel")),
            (card, Some("inlineCard")),
            (merged, Some("célula mesclada")),
            (json!({"type":"doc","content":[{"type":"table","content":[{"type":"tableRow","content":[{"type":"tableHeader","attrs":{"background":"#ff0000"},"content":[{"type":"paragraph"}]}]}]}]}), Some("célula com cor")),
            (marked, Some("underline")),
            (plain, None),
            (Value::Null, None),
            (from_markdown("só **texto** e [link](https://a.b)\n\n| A |\n| - |\n| 1 |"), None),
        ] {
            assert_eq!(lossy(&doc).as_deref(), why, "{doc}");
        }
    }

    #[test]
    fn code_survives_intact() {
        let md = "````\n```\ninside\n```\n````\n\nC:\\src\\app e ``a `b` c``";
        let adf = from_markdown(md);
        assert_eq!(adf["content"][0]["type"], "codeBlock");
        assert_eq!(adf["content"][0]["content"][0]["text"], "```\ninside\n```");
        let para = &adf["content"][1]["content"];
        assert_eq!(para[0]["text"], "C:\\src\\app e ");
        assert_eq!(para[1]["text"], "a `b` c");
        assert_eq!(para[1]["marks"], json!([{ "type": "code" }]));
        assert!(para.as_array().unwrap().iter().all(|n| n["type"] != "text" || !n["text"].as_str().unwrap().is_empty()));
    }

    #[test]
    fn tight_list_items_and_cells_get_paragraphs() {
        let adf = from_markdown("- um\n- dois\n\n| A | B |\n| - | - |\n| 1 | 2 |");
        let items = adf["content"][0]["content"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        for (item, text) in items.iter().zip(["um", "dois"]) {
            assert_eq!(item["content"], json!([{ "type": "paragraph", "content": [{ "type": "text", "text": text }] }]));
        }
        assert_eq!(adf["content"][1]["type"], "table");
        assert_eq!(adf["content"][1]["content"][0]["content"][0]["type"], "tableHeader");
        assert_eq!(adf["content"][1]["content"][1]["content"][1]["content"][0]["content"][0]["text"], "2");
    }

    #[test]
    fn images_keep_their_address() {
        let adf = from_markdown("![](https://x.io/a.png) e [![logo](https://x.io/l.png)](https://x.io)");
        let para = adf["content"][0]["content"].as_array().unwrap();
        assert_eq!(para[0]["text"], "imagem");
        assert_eq!(para[0]["marks"][0]["attrs"]["href"], "https://x.io/a.png");
        let inner = para.iter().find(|n| n["text"].as_str().is_some_and(|t| t.starts_with("logo"))).unwrap();
        assert_eq!(inner["text"], "logo (https://x.io/l.png)");
        assert_eq!(inner["marks"], json!([{ "type": "link", "attrs": { "href": "https://x.io" } }]));
    }

    #[test]
    fn text_that_looks_like_markdown_stays_text() {
        for line in ["---", "# não é título", "> nem citação", "- nem item", "1. nem lista", "2) nem essa", "=== ", "~~~"] {
            let doc = json!({"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":line}]}]});
            let md = to_markdown(&doc);
            let back = from_markdown(&md);
            assert_eq!(back["content"][0]["type"], "paragraph", "{line} → {md}");
            assert_eq!(to_markdown(&back), md, "{line}");
            let text: String = back["content"][0]["content"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
            assert_eq!(text.trim(), line.trim(), "{line} → {md}");
            assert_eq!(lossy(&doc), None, "{line}");
        }
    }

    #[test]
    fn code_keeps_its_blank_lines() {
        for code in ["linha\n\n", "\nlinha", "", "a\n\n\nb\n"] {
            let doc = json!({"type":"doc","version":1,"content":[{"type":"codeBlock","attrs":{},"content":[{"type":"text","text":code}]}]});
            let back = from_markdown(&to_markdown(&doc));
            assert_eq!(back["content"][0]["type"], "codeBlock", "{code:?}");
            let text = back["content"][0]["content"][0]["text"].as_str().unwrap_or("");
            assert_eq!(text, code);
            assert_eq!(lossy(&doc), None, "{code:?}");
        }
    }

    #[test]
    fn a_struck_line_reads_as_struck() {
        let doc = json!({"type":"doc","version":1,"content":[{"type":"paragraph","content":[
            {"type":"text","text":"feito","marks":[{"type":"strike"}]},{"type":"text","text":" e ~ til"}]}]});
        assert_eq!(to_markdown(&doc), "~~feito~~ e \\~ til");
        assert_eq!(lossy(&doc), None);
    }

    #[test]
    fn what_markdown_reads_back_as_something_else_is_refused() {
        let cell = |kind: &str, t: &str| json!({"type":kind,"content":[{"type":"paragraph","content":[{"type":"text","text":t}]}]});
        let headless = json!({"type":"doc","version":1,"content":[{"type":"table","content":[
            {"type":"tableRow","content":[cell("tableCell","a")]},{"type":"tableRow","content":[cell("tableCell","b")]}]}]});
        assert_eq!(lossy(&headless).as_deref(), Some("tabela sem uma linha de cabeçalho no topo"));
        let ragged = json!({"type":"doc","version":1,"content":[{"type":"table","content":[
            {"type":"tableRow","content":[cell("tableHeader","A"),cell("tableHeader","B")]},{"type":"tableRow","content":[cell("tableCell","1")]}]}]});
        assert_eq!(lossy(&ragged).as_deref(), Some("formatação que não volta igual"), "a short row comes back padded");
        let split = json!({"type":"doc","version":1,"content":[{"type":"heading","attrs":{"level":2},"content":[
            {"type":"text","text":"um"},{"type":"hardBreak"},{"type":"text","text":"dois"}]}]});
        assert_eq!(lossy(&split).as_deref(), Some("formatação que não volta igual"), "a heading holds one line");
    }

    #[test]
    fn everyday_descriptions_can_be_replaced() {
        let md = "# Título\n\nUm **forte**, *leve*, ~~riscado~~ e `code` com [link](https://x.io).\nSegunda linha\n\n- um\n- dois\n  - dois.um\n\n1. a\n2. b\n\n> citação\n\n3. a\n4. b\n\n```rust\nfn main() {}\n```\n\n---\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nVeja https://example.com.";
        let doc = from_markdown(md);
        let expected = md.replace(".\nSegunda linha", ".  \nSegunda linha").replace("https://example.com", "[https://example.com](https://example.com)");
        assert_eq!(to_markdown(&doc), expected);
        assert_eq!(lossy(&doc), None);
    }

    #[test]
    fn jira_s_whitespace_and_bare_urls_can_be_replaced() {
        // Spaces at the edges of a bold word, and a bare address, as Jira stores them.
        let doc = json!({"type":"doc","version":1,"content":[{"type":"paragraph","content":[
            {"type":"text","text":"veja "},{"type":"text","text":" isto ","marks":[{"type":"strong"}]},{"type":"text","text":"em https://a.b"}]},
            {"type":"paragraph","content":[]}]});
        assert_eq!(lossy(&doc), None, "{}", to_markdown(&doc));
    }
}
