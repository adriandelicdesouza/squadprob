//! In-app tutorial: embeds `docs/TUTORIAL.md` at compile time and renders each section as a card,
//! reachable from the Welcome screen's Tutorial button and from a collapsible section in Settings.

use crate::style;
use egui::{Color32, RichText};

const TUTORIAL_MD: &str = include_str!("../../../docs/TUTORIAL.md");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Heading(String),
    Bullet(String),
    Paragraph(String),
    Row(String, String),
}

/// Parse `docs/TUTORIAL.md` into titled sections of paragraphs, bullets, subheadings and table rows.
/// Text before the first `## ` heading, the `# ` title, `---` rules and blank lines are dropped.
/// Numbered items (`1. ...`) stay paragraphs; indented bullets are flattened into bullets.
pub fn parse(md: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut cur: Option<Section> = None;
    for raw in md.lines() {
        let line = raw.trim();
        if line.is_empty() || line == "---" || line.starts_with("# ") {
            continue;
        }
        if let Some(title) = line.strip_prefix("## ") {
            if let Some(s) = cur.take() {
                sections.push(s);
            }
            cur = Some(Section { title: clean(title), lines: Vec::new() });
            continue;
        }
        let Some(sec) = cur.as_mut() else { continue };
        if let Some(sub) = line.strip_prefix("### ") {
            sec.lines.push(Line::Heading(clean(sub)));
        } else if let Some(b) = line.strip_prefix("- ") {
            sec.lines.push(Line::Bullet(clean(b)));
        } else if line.starts_with('|') && line.ends_with('|') {
            // header and `| --- |` separator rows are skipped; only two-cell data rows are kept
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let is_separator = cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'));
            if cells.len() == 2 && !is_separator && cells[0] != "Action" {
                sec.lines.push(Line::Row(clean(cells[0]), clean(cells[1])));
            }
        } else if let Some(q) = line.strip_prefix("> ") {
            sec.lines.push(Line::Paragraph(clean(q)));
        } else {
            sec.lines.push(Line::Paragraph(clean(line)));
        }
    }
    if let Some(s) = cur {
        sections.push(s);
    }
    sections
}

/// Strip light inline markdown (`**`, `*`, `` ` ``) for clean plain-text display.
fn clean(s: &str) -> String {
    s.replace("**", "").replace('`', "").replace('*', "")
}

/// Full-page Tutorial view shown from the Welcome screen.
pub fn screen(ui: &mut egui::Ui) {
    ui.add_space(6.0);
    ui.label(RichText::new("Tutorial").font(style::logo_font(28.0)).color(style::ACCENT));
    ui.label(RichText::new("Quick-start guide for squadprob (embedded from docs/TUTORIAL.md).").size(12.5).color(style::TEXT_DIM));
    ui.add_space(12.0);
    render_sections(ui);
}

/// Collapsed-by-default Tutorial section for Settings.
pub fn ui(ui: &mut egui::Ui) {
    egui::CollapsingHeader::new("Tutorial").id_salt("tutorial").default_open(false).show(ui, |ui| {
        render_sections(ui);
    });
}

/// Draw the buffered two-cell table rows as a two-column grid.
fn flush_rows(ui: &mut egui::Ui, rows: &mut Vec<(&str, &str)>, id: usize) {
    if rows.is_empty() {
        return;
    }
    egui::Grid::new(("tutorial-grid", id)).num_columns(2).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
        for (a, b) in rows.drain(..) {
            ui.label(RichText::new(a).size(12.5).color(style::TEXT));
            ui.label(RichText::new(b).size(12.5).color(style::ACCENT));
            ui.end_row();
        }
    });
}

fn render_sections(ui: &mut egui::Ui) {
    for (idx, sec) in parse(TUTORIAL_MD).iter().enumerate() {
        egui::Frame::new()
            .fill(style::PANEL)
            .stroke(egui::Stroke::new(1.0, Color32::from_white_alpha(24)))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width((ui.available_width() - 4.0).max(0.0));
                ui.label(RichText::new(&sec.title).font(style::logo_font(17.0)).color(style::TEXT));
                ui.add_space(6.0);
                let mut rows: Vec<(&str, &str)> = Vec::new();
                for line in &sec.lines {
                    if let Line::Row(a, b) = line {
                        rows.push((a.as_str(), b.as_str()));
                        continue;
                    }
                    flush_rows(ui, &mut rows, idx);
                    match line {
                        Line::Heading(h) => {
                            ui.add_space(4.0);
                            ui.label(RichText::new(h).size(13.0).strong().color(style::TEXT));
                        }
                        Line::Bullet(b) => {
                            ui.label(RichText::new(format!("• {b}")).size(12.5).color(style::TEXT_DIM));
                        }
                        Line::Paragraph(p) => {
                            ui.label(RichText::new(p).size(12.5).color(style::TEXT_DIM));
                        }
                        Line::Row(..) => {}
                    }
                }
                flush_rows(ui, &mut rows, idx);
            });
        ui.add_space(10.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_section(body: &str) -> Vec<Line> {
        let md = format!("# Title\n\n## Sec\n\n{body}");
        let mut secs = parse(&md);
        assert_eq!(secs.len(), 1);
        secs.remove(0).lines
    }

    #[test]
    fn embeds_and_parses_all_sections() {
        let secs = parse(TUTORIAL_MD);
        assert!(secs.len() >= 6, "expected at least 6 tutorial sections, got {}", secs.len());
        assert!(secs.iter().any(|s| s.title.contains("Choose a Mode")));
        assert!(secs.iter().any(|s| s.title.contains("Quick Reference")));
        assert!(secs.iter().any(|s| s.lines.iter().any(|l| matches!(l, Line::Row(_, _)))));
    }

    #[test]
    fn every_section_is_titled_and_has_content() {
        for sec in parse(TUTORIAL_MD) {
            assert!(!sec.title.is_empty() && !sec.title.starts_with('#'), "bad title {:?}", sec.title);
            assert!(!sec.lines.is_empty(), "section {:?} has no lines", sec.title);
        }
    }

    #[test]
    fn quick_reference_table_parses_every_row() {
        let sec = parse(TUTORIAL_MD).into_iter().find(|s| s.title.contains("Quick Reference")).expect("Quick Reference section");
        let rows: Vec<&Line> = sec.lines.iter().filter(|l| matches!(l, Line::Row(_, _))).collect();
        assert_eq!(rows.len(), 7, "{rows:?}");
        assert!(sec.lines.iter().all(|l| matches!(l, Line::Row(_, _))), "no stray lines in the table: {:?}", sec.lines);
        assert!(sec.lines.contains(&Line::Row("Search flags, marks, grids".into(), "Ctrl+K".into())));
    }

    #[test]
    fn clean_strips_inline_markdown() {
        assert_eq!(clean("**Pan:** `Ctrl+K` and *zoom*"), "Pan: Ctrl+K and zoom");
        assert_eq!(clean("plain text"), "plain text");
    }

    #[test]
    fn table_rows_keep_two_cells_and_skip_header_and_separator() {
        let lines = one_section("| Action | Shortcut |\n| --- | --- |\n| `C` | **3D** pointer lock |\n| one | two | three |\n");
        assert_eq!(lines, vec![Line::Row("C".into(), "3D pointer lock".into())]);
    }

    #[test]
    fn numbered_and_nested_lists() {
        let lines = one_section("1. Search for the map\n2. Pick the layer\n  - nested **bullet**\n- top\n");
        assert_eq!(
            lines,
            vec![
                Line::Paragraph("1. Search for the map".into()),
                Line::Paragraph("2. Pick the layer".into()),
                Line::Bullet("nested bullet".into()),
                Line::Bullet("top".into()),
            ]
        );
    }

    #[test]
    fn blockquotes_headings_and_rules() {
        let lines = one_section("> **Tip:** hi\n\n---\n\n### Sub\n");
        assert_eq!(lines, vec![Line::Paragraph("Tip: hi".into()), Line::Heading("Sub".into())]);
    }

    #[test]
    fn empty_and_non_section_lines_are_ignored() {
        // text before the first `## ` and the `# ` title produce nothing
        let md = "# Title\nintro text\n\n---\n## First\n\n## Empty\n";
        let secs = parse(md);
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0].title, "First");
        assert!(secs[0].lines.is_empty());
        assert_eq!(secs[1].title, "Empty");
        assert!(secs[1].lines.is_empty());
        assert!(parse("").is_empty());
        assert!(parse("no headings at all\n- bullet\n").is_empty());
    }
}
