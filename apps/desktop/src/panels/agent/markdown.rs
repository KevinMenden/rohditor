//! The Markdown of an agent's replies: parsed into a few block kinds, and drawn with GPUI text.
//!
//! [`parse`] is pure, so it is tested without a window. It keeps what agents write in a chat:
//! paragraphs, headings, lists, quotes, code blocks, rules, tables (as rows of cells) and the
//! inline styles bold, italic, code, strikethrough and links. Anything else is kept as text.

use std::ops::Range;

use gpui::{
    AnyElement, Entity, FontStyle, FontWeight, HighlightStyle, IntoElement, StrikethroughStyle,
    UnderlineStyle, div, prelude::*, px,
};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::theme::{RADIUS, SMALL_FONT_SIZE, mono_font_family, theme};
use crate::ui::selectable::{TextHighlight, TextSelection, selectable_styled, selectable_text};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Inline),
    Heading(Inline),
    /// `start` is the first number of a numbered list.
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Code(String),
    Quote(Vec<Block>),
    Rule,
}

/// A run of text with styled ranges.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: InlineStyle,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineStyle {
    pub strong: bool,
    pub emphasis: bool,
    pub code: bool,
    pub strikethrough: bool,
    pub link: Option<String>,
}

impl InlineStyle {
    fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// Parse `text` into blocks.
pub fn parse(text: &str) -> Vec<Block> {
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    let mut builder = Builder::default();
    for event in Parser::new_ext(text, options) {
        builder.event(event);
    }
    builder.finish()
}

/// Whether a link may be opened with a click: `http`, `https` and `mailto` only.
fn opens_safely(url: &str) -> bool {
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    ["http", "https", "mailto"]
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
}

/// A block that holds other blocks, while it is being parsed.
enum Container {
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Item(Vec<Block>),
}

#[derive(Default)]
struct Builder {
    root: Vec<Block>,
    containers: Vec<Container>,
    /// The paragraph, heading or table row being filled, and whether it is a heading.
    inline: Option<(Inline, bool)>,
    /// The styles of the open inline tags, innermost last.
    styles: Vec<InlineStyle>,
    /// The text of the code block being read.
    code: Option<String>,
    /// Whether the table cell being read is the row's first.
    first_cell: bool,
}

impl Builder {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text),
            Event::Code(code) => {
                let style = InlineStyle {
                    code: true,
                    ..self.style()
                };
                self.push_styled(&code, style);
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => {
                self.flush();
                self.push_block(Block::Rule);
            }
            Event::Html(html) | Event::InlineHtml(html) => self.text(&html),
            Event::TaskListMarker(done) => self.text(if done { "☑ " } else { "☐ " }),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::TableHead | Tag::TableRow => self.begin(false),
            Tag::Heading { .. } => self.begin(true),
            Tag::TableCell => {
                if !self.first_cell {
                    self.push_styled("   ", InlineStyle::default());
                }
                self.first_cell = false;
            }
            Tag::BlockQuote(_) => self.open(Container::Quote(Vec::new())),
            Tag::List(start) => self.open(Container::List {
                start,
                items: Vec::new(),
            }),
            Tag::Item => self.open(Container::Item(Vec::new())),
            Tag::CodeBlock(_) => {
                self.flush();
                self.code = Some(String::new());
            }
            Tag::Emphasis => self.styles.push(InlineStyle {
                emphasis: true,
                ..self.style()
            }),
            Tag::Strong => self.styles.push(InlineStyle {
                strong: true,
                ..self.style()
            }),
            Tag::Strikethrough => self.styles.push(InlineStyle {
                strikethrough: true,
                ..self.style()
            }),
            // The text stays, but only web and mail links open: the reply is model output, and
            // a click must not open a local file or another app's URL handler.
            Tag::Link { dest_url, .. } => self.styles.push(InlineStyle {
                link: opens_safely(&dest_url).then(|| dest_url.into_string()),
                ..self.style()
            }),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::TableHead | TagEnd::TableRow => {
                self.flush();
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item => self.close(),
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                self.push_block(Block::Code(code.trim_end_matches('\n').to_owned()));
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => {
                self.styles.pop();
            }
            _ => {}
        }
    }

    fn style(&self) -> InlineStyle {
        self.styles.last().cloned().unwrap_or_default()
    }

    fn begin(&mut self, heading: bool) {
        self.flush();
        self.inline = Some((Inline::default(), heading));
        self.first_cell = true;
    }

    fn text(&mut self, text: &str) {
        if let Some(code) = &mut self.code {
            code.push_str(text);
        } else {
            self.push_styled(text, self.style());
        }
    }

    /// Append to the open paragraph, or start one: the items of a tight list hold their text
    /// without a paragraph.
    fn push_styled(&mut self, text: &str, style: InlineStyle) {
        let (inline, _) = self.inline.get_or_insert_with(Default::default);
        let start = inline.text.len();
        inline.text.push_str(text);
        if style.is_plain() {
            return;
        }
        let end = inline.text.len();
        match inline.spans.last_mut() {
            Some(last) if last.range.end == start && last.style == style => last.range.end = end,
            _ => inline.spans.push(Span {
                range: start..end,
                style,
            }),
        }
    }

    /// End the open paragraph, heading or row.
    fn flush(&mut self) {
        if let Some((inline, heading)) = self.inline.take()
            && !inline.text.trim().is_empty()
        {
            self.push_block(if heading {
                Block::Heading(inline)
            } else {
                Block::Paragraph(inline)
            });
        }
    }

    fn open(&mut self, container: Container) {
        self.flush();
        self.containers.push(container);
    }

    fn close(&mut self) {
        self.flush();
        let block = match self.containers.pop() {
            Some(Container::Quote(blocks)) => Block::Quote(blocks),
            Some(Container::List { start, items }) => Block::List { start, items },
            Some(Container::Item(blocks)) => {
                if let Some(Container::List { items, .. }) = self.containers.last_mut() {
                    items.push(blocks);
                }
                return;
            }
            None => return,
        };
        self.push_block(block);
    }

    fn push_block(&mut self, block: Block) {
        match self.containers.last_mut() {
            Some(Container::Quote(blocks) | Container::Item(blocks)) => blocks.push(block),
            // Not inside an item; markup that cannot occur, kept anyway.
            Some(Container::List { items, .. }) => items.push(vec![block]),
            None => self.root.push(block),
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        while !self.containers.is_empty() {
            self.close();
        }
        self.root
    }
}

/// Draw `blocks`. `id` must be unique in the view, for selection and clickable links.
pub fn render(id: &str, blocks: &[Block], selection: &Entity<TextSelection>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(
            blocks
                .iter()
                .enumerate()
                .map(|(index, block)| render_block(&format!("{id}.{index}"), block, selection)),
        )
        .into_any_element()
}

fn render_block(id: &str, block: &Block, selection: &Entity<TextSelection>) -> AnyElement {
    let theme = theme();
    match block {
        Block::Paragraph(inline) => render_inline(id, inline, selection),
        Block::Heading(inline) => div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(render_inline(id, inline, selection))
            .into_any_element(),
        Block::List { start, items } => div()
            .flex()
            .flex_col()
            .gap_1()
            .children(items.iter().enumerate().map(|(index, item)| {
                let marker = start.map_or_else(
                    || "•".to_owned(),
                    |start| format!("{}.", start + index as u64),
                );
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().text_color(theme.muted).child(marker))
                    .child(div().flex_1().min_w_0().child(render(
                        &format!("{id}.{index}"),
                        item,
                        selection,
                    )))
            }))
            .into_any_element(),
        Block::Code(code) => div()
            .px_2()
            .py_1p5()
            .rounded(RADIUS)
            .bg(theme.editor)
            .border_1()
            .border_color(theme.border)
            .text_size(SMALL_FONT_SIZE)
            .font_family(mono_font_family())
            .child(selectable_text(
                selection.clone(),
                id.to_owned(),
                code.clone(),
            ))
            .into_any_element(),
        Block::Quote(blocks) => div()
            .pl_2()
            .border_l_2()
            .border_color(theme.border)
            .text_color(theme.muted)
            .child(render(id, blocks, selection))
            .into_any_element(),
        Block::Rule => div().h(px(1.0)).my_1().bg(theme.border).into_any_element(),
    }
}

/// The text with its styles, selection and clickable links.
fn render_inline(id: &str, inline: &Inline, selection: &Entity<TextSelection>) -> AnyElement {
    let theme = theme();
    let highlights = inline
        .spans
        .iter()
        .map(|span| {
            let style = &span.style;
            let mut highlight = HighlightStyle::default();
            if style.strong {
                highlight.font_weight = Some(FontWeight::BOLD);
            }
            if style.emphasis {
                highlight.font_style = Some(FontStyle::Italic);
            }
            if style.code {
                highlight.background_color = Some(theme.element);
            }
            if style.strikethrough {
                highlight.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                });
            }
            if style.link.is_some() {
                highlight.color = Some(theme.accent);
                highlight.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: None,
                    wavy: false,
                });
            }
            let font_family = style.code.then(|| mono_font_family().into());
            (
                span.range.clone(),
                TextHighlight {
                    style: highlight,
                    font_family,
                },
            )
        })
        .collect::<Vec<_>>();
    let links: Vec<(Range<usize>, String)> = inline
        .spans
        .iter()
        .filter_map(|span| Some((span.range.clone(), span.style.link.clone()?)))
        .collect();
    selectable_styled(
        selection.clone(),
        id.to_owned(),
        inline.text.clone(),
        highlights,
        links,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(Inline {
            text: text.into(),
            spans: Vec::new(),
        })
    }

    #[test]
    fn paragraphs_join_soft_breaks_and_keep_inline_styles() {
        let blocks = parse("Warmer **and\nbrighter**, with `light.exposure`.\n\nDone.");
        let [Block::Paragraph(first), second] = blocks.as_slice() else {
            panic!("{blocks:#?}");
        };
        assert_eq!(first.text, "Warmer and brighter, with light.exposure.");
        let styles: Vec<_> = first
            .spans
            .iter()
            .map(|span| {
                (
                    &first.text[span.range.clone()],
                    span.style.strong,
                    span.style.code,
                )
            })
            .collect();
        assert_eq!(
            styles,
            [
                ("and brighter", true, false),
                ("light.exposure", false, true)
            ]
        );
        assert_eq!(second, &paragraph("Done."));
    }

    #[test]
    fn lists_nest_and_number_from_their_start() {
        let blocks = parse("3. one\n4. two\n   - inner\n");
        let [Block::List { start, items }] = blocks.as_slice() else {
            panic!("{blocks:#?}");
        };
        assert_eq!(*start, Some(3));
        assert_eq!(items[0], vec![paragraph("one")]);
        let [
            two,
            Block::List {
                start: None,
                items: inner,
            },
        ] = items[1].as_slice()
        else {
            panic!("{:#?}", items[1]);
        };
        assert_eq!(two, &paragraph("two"));
        assert_eq!(inner, &vec![vec![paragraph("inner")]]);
    }

    #[test]
    fn code_blocks_quotes_headings_rules_and_tables() {
        let text = "# Title\n\n> quoted\n\n```\nlet a = 1;\n```\n\n---\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let blocks = parse(text);
        assert_eq!(
            blocks,
            vec![
                Block::Heading(Inline {
                    text: "Title".into(),
                    spans: Vec::new()
                }),
                Block::Quote(vec![paragraph("quoted")]),
                Block::Code("let a = 1;".into()),
                Block::Rule,
                paragraph("a   b"),
                paragraph("1   2"),
            ]
        );
    }

    #[test]
    fn only_web_and_mail_links_open() {
        for url in [
            "file:///home/user/.ssh/id_rsa",
            "vscode://open",
            "relative/path",
        ] {
            let blocks = parse(&format!("[here]({url})"));
            assert_eq!(blocks, vec![paragraph("here")], "{url}");
        }
        for url in ["HTTPS://example.com", "mailto:a@example.com"] {
            let blocks = parse(&format!("[here]({url})"));
            let [Block::Paragraph(inline)] = blocks.as_slice() else {
                panic!("{blocks:#?}");
            };
            assert_eq!(inline.spans[0].style.link.as_deref(), Some(url));
        }
    }

    #[test]
    fn links_keep_their_target() {
        let blocks = parse("See [the docs](https://example.com/a).");
        let [Block::Paragraph(inline)] = blocks.as_slice() else {
            panic!("{blocks:#?}");
        };
        let [span] = inline.spans.as_slice() else {
            panic!("{inline:#?}");
        };
        assert_eq!(&inline.text[span.range.clone()], "the docs");
        assert_eq!(span.style.link.as_deref(), Some("https://example.com/a"));
    }
}
