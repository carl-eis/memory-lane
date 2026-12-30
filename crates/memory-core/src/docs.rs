//! Markdown, cut into sections by heading.

/// One heading of a document and the text under it, down to the next heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The file, from the project's root.
    pub file: String,
    /// The heading's text; empty for what comes before the first heading.
    pub heading: String,
    /// The heading's level, 1 to 6; 0 before the first heading.
    pub level: u8,
    /// The line the section starts on, from 1.
    pub line: usize,
    pub text: String,
}

/// The sections of a Markdown document. `#` lines inside fenced code are not headings.
pub fn sections(file: &str, text: &str) -> Vec<Section> {
    let mut out = Vec::new();
    let mut current = Section {
        file: file.to_string(),
        heading: String::new(),
        level: 0,
        line: 1,
        text: String::new(),
    };
    let mut fenced = false;
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        let level = trimmed.chars().take_while(|&c| c == '#').count();
        let is_heading =
            !fenced && (1..=6).contains(&level) && trimmed[level..].starts_with([' ', '\t']);
        if is_heading {
            if current.level > 0 || !current.text.trim().is_empty() {
                out.push(current.clone());
            }
            current.heading = trimmed[level..].trim().trim_end_matches('#').trim().into();
            current.level = level as u8;
            current.line = n + 1;
            current.text.clear();
        } else {
            current.text.push_str(line);
            current.text.push('\n');
        }
    }
    if current.level > 0 || !current.text.trim().is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "Intro about scarx_cqb only.\n\n# Weapons\n\nGeneral words.\n\n## Rifles\n\nThe scarx fills the gap\nbetween the AK and the rest.\n\nAnother paragraph.\n\n```\n# not a heading scarx\n```\n\n## Handguns ##\n\nNothing here.\n";

    #[test]
    fn a_document_is_cut_at_its_headings() {
        let all = sections("docs/DESIGN.md", DOC);
        let heads: Vec<(&str, u8, usize)> = all
            .iter()
            .map(|s| (s.heading.as_str(), s.level, s.line))
            .collect();
        assert_eq!(
            heads,
            [
                ("", 0, 1),
                ("Weapons", 1, 3),
                ("Rifles", 2, 7),
                ("Handguns", 2, 18)
            ]
        );
        assert!(all[2].text.contains("# not a heading"));
    }
}
