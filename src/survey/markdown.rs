use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Kind {
    #[default]
    Text,
    Heading,
    List,
    Table,
    Code,
    Quote,
}

pub(super) struct Block<'a> {
    pub kind: Kind,
    pub text: String,
    pub source: &'a str,
}

struct Pending {
    kind: Kind,
    text: String,
    range: Range<usize>,
}

impl Pending {
    fn new(kind: Kind, start: usize) -> Self {
        Self {
            kind,
            text: String::new(),
            range: start..start,
        }
    }

    fn finish(self, source: &str) -> Option<Block<'_>> {
        let text = self.text.trim_end().to_owned();
        (!text.trim().is_empty()).then(|| Block {
            kind: self.kind,
            text,
            source: &source[self.range],
        })
    }
}

pub(super) fn blocks(source: &str) -> Vec<Block<'_>> {
    let mut blocks = Vec::new();
    let mut pending: Option<Pending> = None;
    let mut lists = Vec::new();
    let mut quotes = 0usize;
    let mut table_headers = Vec::new();
    let mut cells = Vec::new();
    let mut finish = |pending: &mut Option<Pending>| {
        blocks.extend(pending.take().and_then(|block| block.finish(source)));
    };
    for (event, range) in Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    )
    .into_offset_iter()
    {
        match event {
            Event::Start(Tag::List(start)) => {
                finish(&mut pending);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                finish(&mut pending);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                finish(&mut pending);
                let indent = "  ".repeat(lists.len().saturating_sub(1).min(8));
                let marker = if let Some(Some(number)) = lists.last_mut() {
                    let marker = format!("{number}. ");
                    *number += 1;
                    marker
                } else {
                    "• ".into()
                };
                let mut block = Pending::new(Kind::List, range.start);
                block.text = format!("{indent}{marker}");
                pending = Some(block);
            }
            Event::Start(Tag::BlockQuote(_)) => {
                quotes += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                finish(&mut pending);
                quotes = quotes.saturating_sub(1);
            }
            Event::Start(Tag::Paragraph) => {
                pending.get_or_insert_with(|| {
                    Pending::new(
                        if quotes > 0 { Kind::Quote } else { Kind::Text },
                        range.start,
                    )
                });
            }
            Event::Start(Tag::Heading { .. }) => {
                pending = Some(Pending::new(Kind::Heading, range.start))
            }
            Event::Start(Tag::CodeBlock(_)) => {
                pending = Some(Pending::new(Kind::Code, range.start))
            }
            Event::Start(Tag::Table(_)) => table_headers.clear(),
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                pending = Some(Pending::new(Kind::Table, range.start));
                cells.clear();
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(block) = &mut pending {
                    cells.push(std::mem::take(&mut block.text));
                }
            }
            Event::End(TagEnd::TableHead) => {
                table_headers = std::mem::take(&mut cells);
                pending = None;
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(block) = &mut pending {
                    for (index, value) in cells.iter().enumerate() {
                        if index == 0 {
                            block.text.push_str(value);
                        } else if !value.is_empty() {
                            let label = table_headers
                                .get(index)
                                .map(String::as_str)
                                .unwrap_or_default();
                            block.text.push_str(&format!("\n  {label} · {value}"));
                        }
                    }
                    block.range.end = range.end;
                }
                finish(&mut pending);
            }
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock,
            ) => {
                if let Some(block) = &mut pending {
                    block.range.end = block.range.end.max(range.end);
                }
                finish(&mut pending);
            }
            Event::End(TagEnd::Item) => finish(&mut pending),
            Event::Rule => {
                finish(&mut pending);
                pending = Some(Pending {
                    kind: Kind::Text,
                    text: "────────".into(),
                    range,
                });
                finish(&mut pending);
            }
            event => {
                let content = match &event {
                    Event::Text(text)
                    | Event::Code(text)
                    | Event::Html(text)
                    | Event::InlineHtml(text) => Some(text.as_ref()),
                    Event::SoftBreak => Some(" "),
                    Event::HardBreak => Some("\n"),
                    _ => None,
                };
                if let Some(content) = content {
                    let block =
                        pending.get_or_insert_with(|| Pending::new(Kind::Text, range.start));
                    block.text.push_str(content);
                }
                if let Some(block) = &mut pending {
                    block.range.end = block.range.end.max(range.end);
                }
            }
        }
    }
    finish(&mut pending);
    blocks
}
