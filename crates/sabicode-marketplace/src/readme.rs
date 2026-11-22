//! README → simple render blocks for the Extension details editor. VS Code renders the README as HTML in
//! a webview (`extensionEditor.ts` + `markdownDocumentRenderer.ts`); SabiCode keeps it native: headings,
//! paragraphs, lists, quotes, code blocks and rules. Images and raw HTML are dropped (badges, banners).

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadmeBlock {
    /// Level 1–6.
    Heading(u8, String),
    Paragraph(String),
    /// List item text and nesting depth (1 = top level); `ordered` carries its number.
    ListItem { depth: usize, ordered: Option<u64>, text: String },
    Quote(String),
    Code { lang: String, text: String },
    Rule,
}

pub fn parse_readme(markdown: &str) -> Vec<ReadmeBlock> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    let mut out = Vec::new();
    let mut text = String::new();
    // Stack of list counters: `None` for bullets, `Some(next number)` for ordered lists.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item_number: Option<u64> = None;
    let mut in_image = 0usize;
    let mut quote_depth = 0usize;
    let mut code: Option<String> = None;
    let mut heading: Option<u8> = None;

    let flush = |text: &mut String, out: &mut Vec<ReadmeBlock>, lists: &[Option<u64>], item_number: Option<u64>, quote: bool| {
        let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
        text.clear();
        if t.is_empty() {
            return;
        }
        out.push(if !lists.is_empty() {
            ReadmeBlock::ListItem { depth: lists.len(), ordered: item_number, text: t }
        } else if quote {
            ReadmeBlock::Quote(t)
        } else {
            ReadmeBlock::Paragraph(t)
        });
    };

    for ev in Parser::new_ext(markdown, opts) {
        match ev {
            Event::Start(Tag::Image { .. }) => in_image += 1,
            Event::End(TagEnd::Image) => in_image = in_image.saturating_sub(1),
            _ if in_image > 0 => {}
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
            }
            Event::End(TagEnd::Heading(_)) => {
                let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
                text.clear();
                if !t.is_empty() {
                    out.push(ReadmeBlock::Heading(heading.take().unwrap_or(1), t));
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                code = Some(match kind {
                    CodeBlockKind::Fenced(l) => l.to_string(),
                    CodeBlockKind::Indented => String::new(),
                });
            }
            Event::End(TagEnd::CodeBlock) => {
                let lang = code.take().unwrap_or_default();
                out.push(ReadmeBlock::Code { lang, text: text.trim_end().to_string() });
                text.clear();
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                item_number = lists.last_mut().and_then(|n| {
                    let cur = *n;
                    if let Some(v) = n {
                        *v += 1;
                    }
                    cur
                });
            }
            Event::End(TagEnd::Item) | Event::End(TagEnd::Paragraph) | Event::End(TagEnd::TableRow) | Event::End(TagEnd::TableHead) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut text, &mut out, &lists, item_number, true);
                quote_depth = quote_depth.saturating_sub(1);
            }
            Event::End(TagEnd::TableCell) => text.push_str(" | "),
            Event::Rule => {
                flush(&mut text, &mut out, &lists, item_number, quote_depth > 0);
                out.push(ReadmeBlock::Rule);
            }
            Event::Text(t) => text.push_str(&t),
            Event::Code(t) => {
                text.push('`');
                text.push_str(&t);
                text.push('`');
            }
            Event::SoftBreak | Event::HardBreak => text.push(if code.is_some() { '\n' } else { ' ' }),
            Event::TaskListMarker(done) => text.push_str(if done { "[x] " } else { "[ ] " }),
            // Raw HTML (centered banners, `<img>` badges) is not rendered.
            Event::Html(_) | Event::InlineHtml(_) => {}
            _ => {}
        }
    }
    flush(&mut text, &mut out, &lists, item_number, false);
    // Table rows end with a dangling separator.
    for b in &mut out {
        if let ReadmeBlock::Paragraph(t) = b
            && let Some(s) = t.strip_suffix(" |")
        {
            *t = s.to_string();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_readme_blocks() {
        let md = "# Title\n\n[![badge](https://x/b.svg)](https://x)\n\nSome *text* with `code`.\n\n- one\n- two\n  1. nested\n\n```rust\nfn main() {}\n```\n\n> quoted\n\n---\n\n<p align=\"center\">html</p>\n";
        let b = parse_readme(md);
        assert_eq!(b[0], ReadmeBlock::Heading(1, "Title".into()));
        assert!(b.contains(&ReadmeBlock::Paragraph("Some text with `code`.".into())));
        assert!(b.contains(&ReadmeBlock::ListItem { depth: 1, ordered: None, text: "one".into() }));
        assert!(b.contains(&ReadmeBlock::ListItem { depth: 2, ordered: Some(1), text: "nested".into() }));
        assert!(b.contains(&ReadmeBlock::Code { lang: "rust".into(), text: "fn main() {}".into() }));
        assert!(b.contains(&ReadmeBlock::Quote("quoted".into())));
        assert!(b.contains(&ReadmeBlock::Rule));
        assert!(!b.iter().any(|x| matches!(x, ReadmeBlock::Paragraph(t) if t.contains("badge") || t.contains("html"))));
    }
}
