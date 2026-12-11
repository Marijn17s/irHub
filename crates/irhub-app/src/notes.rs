//! Release notes: Markdown to simple text blocks for the update dialog

use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    H1 = 1,
    H2 = 2,
    H3 = 3,
    Paragraph = 4,
    Bullet = 5,
    Quote = 6,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
}

/// The release notes as the update dialog's `notes` model
pub fn to_model(markdown: &str) -> slint::ModelRc<crate::NoteBlock> {
    let rows: Vec<crate::NoteBlock> = parse(markdown)
        .into_iter()
        .map(|b| crate::NoteBlock {
            kind: b.kind as i32,
            text: b.text.into(),
        })
        .collect();
    slint::ModelRc::new(slint::VecModel::from(rows))
}

pub fn parse(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current: Option<(Kind, String)> = None;
    let mut list_depth = 0usize;
    let mut quote_depth = 0usize;

    let flush = |current: &mut Option<(Kind, String)>, blocks: &mut Vec<Block>| {
        if let Some((kind, text)) = current.take() {
            let text = text.trim().to_owned();
            if !text.is_empty() {
                blocks.push(Block { kind, text });
            }
        }
    };

    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut current, &mut blocks);
                let kind = match level {
                    HeadingLevel::H1 => Kind::H1,
                    HeadingLevel::H2 => Kind::H2,
                    _ => Kind::H3,
                };
                current = Some((kind, String::new()));
            }
            Event::Start(Tag::List(_)) => list_depth += 1,
            Event::End(TagEnd::List(_)) => list_depth = list_depth.saturating_sub(1),
            Event::Start(Tag::BlockQuote(_)) => quote_depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote_depth = quote_depth.saturating_sub(1),
            Event::Start(Tag::Item) => {
                flush(&mut current, &mut blocks);
                current = Some((Kind::Bullet, String::new()));
            }
            Event::Start(Tag::Paragraph) => {
                if current.as_ref().is_none_or(|(k, _)| *k != Kind::Bullet) {
                    flush(&mut current, &mut blocks);
                    let kind = if quote_depth > 0 {
                        Kind::Quote
                    } else {
                        Kind::Paragraph
                    };
                    current = Some((kind, String::new()));
                }
            }
            Event::End(TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item) => {
                if list_depth == 0 || matches!(event, Event::End(TagEnd::Item)) {
                    flush(&mut current, &mut blocks);
                }
            }
            Event::Text(t) | Event::Code(t) => {
                current
                    .get_or_insert((Kind::Paragraph, String::new()))
                    .1
                    .push_str(&t);
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, text)) = current.as_mut() {
                    text.push(' ');
                }
            }
            _ => {}
        }
    }
    flush(&mut current, &mut blocks);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_notes() {
        let md = "# irHub changelogs\n\n## Version 1.2.0\nThis version brings fixes\n\nChanges:\n- Added `x`\n- Faster\n  startup\n\n> SHA256: abc\n";
        let blocks = parse(md);
        let kinds: Vec<Kind> = blocks.iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            vec![
                Kind::H1,
                Kind::H2,
                Kind::Paragraph,
                Kind::Paragraph,
                Kind::Bullet,
                Kind::Bullet,
                Kind::Quote
            ]
        );
        assert_eq!(blocks[4].text, "Added x");
        assert_eq!(blocks[5].text, "Faster startup");
    }
}
