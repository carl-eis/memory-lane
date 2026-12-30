//! Markdown as it is read: a task's description and its comments. Real heading sizes, and a
//! rule under the first two levels of heading. Taken from Asset Studio.

use eframe::egui::{self, Color32, Stroke, TextStyle, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::theme;

const BRIGHT: Color32 = Color32::from_rgb(0xF1, 0xF3, 0xF5);

/// The level of a heading's line, 1 to 6.
fn heading_level(line: &str) -> Option<usize> {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    ((1..=6).contains(&hashes) && line[hashes..].starts_with(' ')).then_some(hashes)
}

/// Whether a line opens or closes a fenced block of code.
fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// A piece of a document: some Markdown, and whether a rule is drawn under it.
#[derive(Debug, PartialEq, Eq)]
struct Block<'a> {
    pub text: &'a str,
    pub rule: bool,
    /// The heading's level, for a block that is a heading of the first two levels.
    pub level: usize,
}

/// Cut a document at its headings of the first two levels, which get a rule under them.
/// Fenced code is left whole.
fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut fenced = false;
    let mut from = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        if is_fence(body) {
            fenced = !fenced;
        } else if !fenced
            && let Some(level) = heading_level(body)
            && level <= 2
        {
            if !text[from..at].trim().is_empty() {
                out.push(Block {
                    text: &text[from..at],
                    rule: false,
                    level: 0,
                });
            }
            out.push(Block {
                text: &text[at..at + line.len()],
                rule: true,
                level,
            });
            from = at + line.len();
        }
        at += line.len();
    }
    if !text[from..].trim().is_empty() {
        out.push(Block {
            text: &text[from..],
            rule: false,
            level: 0,
        });
    }
    out
}

/// A heading line's words: without its `#`, and without the marks of bold and code.
fn heading_text(line: &str) -> String {
    line.trim()
        .trim_start_matches('#')
        .trim()
        .replace("**", "")
        .replace('`', "")
}

/// Draw `text` as Markdown at a body size of `size`.
pub fn show(ui: &mut Ui, cache: &mut CommonMarkCache, text: &str, size: f32) {
    ui.scope(|ui| {
        let style = ui.style_mut();
        style.text_styles.insert(TextStyle::Body, theme::body(size));
        style
            .text_styles
            .insert(TextStyle::Monospace, theme::mono(size - 1.0));
        // The first two levels of heading are drawn here; the viewer sizes the rest
        // between the body's size and this one.
        style
            .text_styles
            .insert(TextStyle::Heading, theme::strong((size * 1.2).round()));
        style.spacing.item_spacing.y = (size * 0.5).round();
        let v = &mut style.visuals;
        v.hyperlink_color = theme::BLUE;
        v.widgets.noninteractive.fg_stroke.color = theme::TEXT_DIM;
        // Bold text and headings are brighter than the text, not the accent colour.
        v.widgets.active.fg_stroke.color = BRIGHT;
        for (n, block) in blocks(text).iter().enumerate() {
            if block.level > 0 && n > 0 {
                ui.add_space(size * if block.level == 1 { 0.9 } else { 0.7 });
            }
            if block.level > 0 {
                let scale = if block.level == 1 { 1.75 } else { 1.3 };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(heading_text(block.text))
                            .font(theme::strong((size * scale).round()))
                            .color(BRIGHT),
                    )
                    .wrap(),
                );
            } else {
                ui.push_id(n, |ui| {
                    CommonMarkViewer::new().show(ui, cache, block.text);
                });
            }
            if block.rule {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter().hline(
                    rect.x_range(),
                    rect.center().y,
                    Stroke::new(
                        1.0,
                        if block.level == 1 {
                            theme::BORDER
                        } else {
                            theme::DIVIDER
                        },
                    ),
                );
                ui.add_space(size * 0.25);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_cut_at_its_first_two_levels_of_heading() {
        let text = "# A\nintro\n## B\n- x\n### C\ny\n```\n# not\n```\n";
        let got = blocks(text);
        assert_eq!(got.len(), 4);
        assert_eq!((got[0].text, got[0].rule, got[0].level), ("# A\n", true, 1));
        assert_eq!((got[1].text, got[1].rule), ("intro\n", false));
        assert_eq!((got[2].text, got[2].level), ("## B\n", 2));
        assert_eq!(got[3].text, "- x\n### C\ny\n```\n# not\n```\n");
        // Every byte is in one block.
        let all: String = got.iter().map(|b| b.text).collect();
        assert_eq!(all, text);
        assert_eq!(heading_text("## **Built** in `x`\n"), "Built in x");
        assert!(blocks("").is_empty());
        assert_eq!(blocks("plain")[0].text, "plain");
    }
}
