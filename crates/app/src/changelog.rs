//! In-app changelog (#280): release notes from docs/releases/*.md, embedded at build time (see build.rs),
//! parsed leniently and drawn as version cards in Settings.

use crate::style;
use egui::{Color32, RichText};

include!(concat!(env!("OUT_DIR"), "/release_notes.rs"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    New,
    Improved,
    Fixed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub bold: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub label: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub semver: (u64, u64, u64),
    pub date: Option<String>,
    pub groups: Vec<Group>,
}

/// "v4.10.0" -> (4, 10, 0). Missing or bad parts count as 0.
pub fn parse_semver(s: &str) -> (u64, u64, u64) {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next().unwrap_or("");
    let mut p = core.split('.').map(|x| x.trim().parse::<u64>().unwrap_or(0));
    (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0))
}

/// MAJOR (x.0.0), HOTFIX (patch > 0), otherwise FEATURE.
pub fn badge(v: (u64, u64, u64)) -> &'static str {
    if v.1 == 0 && v.2 == 0 {
        "MAJOR"
    } else if v.2 > 0 {
        "HOTFIX"
    } else {
        "FEATURE"
    }
}

fn kind_of(heading: &str) -> Kind {
    let h = heading.to_lowercase();
    if h.contains("fix") {
        Kind::Fixed
    } else if h.contains("new") || h.contains("feature") || h.contains("added") {
        Kind::New
    } else if h.contains("improv") || h.contains("chang") {
        Kind::Improved
    } else {
        Kind::Other
    }
}

fn find_date(line: &str) -> Option<String> {
    let b = line.as_bytes();
    (0..b.len().saturating_sub(9)).find_map(|i| {
        let w = &b[i..i + 10];
        let ok = w.iter().enumerate().all(|(j, c)| if j == 4 || j == 7 { *c == b'-' } else { c.is_ascii_digit() });
        // all-ASCII window, so slicing the str is on char boundaries
        ok.then(|| line[i..i + 10].to_string())
    })
}

fn make_item(text: &str) -> Item {
    let t = text.trim();
    if let Some(rest) = t.strip_prefix("**") {
        if let Some(end) = rest.find("**") {
            return Item { bold: Some(rest[..end].to_string()), text: rest[end + 2..].trim().to_string() };
        }
    }
    Item { bold: None, text: t.replace("**", "") }
}

/// Parses one release file. Never fails: unknown headings become `Kind::Other` groups.
pub fn parse_release(name: &str, md: &str) -> Release {
    let mut groups: Vec<Group> = Vec::new();
    let mut parent = Kind::Other;
    let date = md.lines().next().and_then(find_date);
    for line in md.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(h) = t.strip_prefix("###") {
            let h = h.trim_start_matches('#').trim();
            groups.push(Group { kind: parent, label: h.to_string(), items: vec![] });
        } else if let Some(h) = t.strip_prefix('#') {
            let h = h.trim_start_matches('#').trim();
            parent = kind_of(h);
            groups.push(Group { kind: parent, label: h.to_string(), items: vec![] });
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            if groups.is_empty() {
                groups.push(Group { kind: Kind::Other, label: String::new(), items: vec![] });
            }
            groups.last_mut().unwrap().items.push(make_item(b));
        } else if let Some(last) = groups.last_mut().and_then(|g| g.items.last_mut()) {
            // wrapped continuation of the previous bullet
            last.text.push(' ');
            last.text.push_str(&t.replace("**", ""));
        } else {
            if groups.is_empty() {
                groups.push(Group { kind: Kind::Other, label: String::new(), items: vec![] });
            }
            groups.last_mut().unwrap().items.push(make_item(t));
        }
    }
    groups.retain(|g| !g.items.is_empty());
    Release { version: name.trim().to_string(), semver: parse_semver(name), date, groups }
}

/// Parses `notes` and sorts newest first.
pub fn parse_all(notes: &[(&str, &str)]) -> Vec<Release> {
    let mut v: Vec<Release> = notes.iter().map(|(n, m)| parse_release(n, m)).collect();
    v.sort_by(|a, b| b.semver.cmp(&a.semver));
    v
}

pub fn releases() -> &'static [Release] {
    static R: std::sync::OnceLock<Vec<Release>> = std::sync::OnceLock::new();
    R.get_or_init(|| parse_all(RELEASE_NOTES))
}

fn group_color(k: Kind) -> Color32 {
    match k {
        Kind::New => style::CLEARED,
        Kind::Improved => Color32::from_rgb(235, 140, 40),
        Kind::Fixed => style::ENEMY,
        Kind::Other => style::TEXT_DIM,
    }
}

/// The collapsed-by-default Changelog section.
pub fn ui(ui: &mut egui::Ui) {
    egui::CollapsingHeader::new("Changelog").id_salt("changelog").default_open(false).show(ui, |ui| {
        for r in releases() {
            card(ui, r);
        }
    });
}

fn card(ui: &mut egui::Ui, r: &Release) {
    egui::Frame::new()
        .fill(style::PANEL_2)
        .stroke(egui::Stroke::new(1.0, Color32::from_gray(70)))
        .corner_radius(6.0)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&r.version).strong().size(15.0));
                if let Some(d) = &r.date {
                    ui.label(RichText::new(d).italics().size(11.0).color(style::TEXT_DIM));
                }
                ui.label(RichText::new(badge(r.semver)).size(10.0).strong().color(Color32::WHITE).background_color(style::ACCENT));
            });
            for g in &r.groups {
                let c = group_color(g.kind);
                if !g.label.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(g.label.to_uppercase()).size(11.0).strong().color(c));
                }
                for it in &g.items {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("•").color(style::ACCENT));
                        if let Some(b) = &it.bold {
                            ui.label(RichText::new(b).strong().size(12.0));
                        }
                        ui.label(RichText::new(&it.text).size(12.0).color(style::TEXT_DIM));
                    });
                }
            }
        });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_sorts_numerically() {
        let notes = [("v4.9.0", "x\n## New\n- a"), ("v4.10.0", "x"), ("v4.9.1", "x"), ("v3.3.0", "x")];
        let names: Vec<_> = parse_all(&notes).into_iter().map(|r| r.version).collect();
        assert_eq!(names, ["v4.10.0", "v4.9.1", "v4.9.0", "v3.3.0"]);
        assert_eq!(parse_semver("v1.2"), (1, 2, 0));
    }

    #[test]
    fn badges() {
        assert_eq!(badge((5, 0, 0)), "MAJOR");
        assert_eq!(badge((4, 1, 0)), "FEATURE");
        assert_eq!(badge((4, 1, 1)), "HOTFIX");
    }

    #[test]
    fn parses_groups_subheadings_and_wraps() {
        let md = "squadprob v1.0.0 (2026-01-02)\n\n## Fixed & Improved\n### Plan mode\n- **Works (#1).** It does\n  wrap.\n## Known limits\n- plain\n## Weird\ntext";
        let r = parse_release("v1.0.0", md);
        assert_eq!(r.date.as_deref(), Some("2026-01-02"));
        assert_eq!(r.groups.len(), 3);
        assert_eq!(r.groups[0].kind, Kind::Fixed);
        assert_eq!(r.groups[0].label, "Plan mode");
        assert_eq!(r.groups[0].items[0].bold.as_deref(), Some("Works (#1)."));
        assert_eq!(r.groups[0].items[0].text, "It does wrap.");
        assert_eq!(r.groups[1].kind, Kind::Other);
        assert_eq!(r.groups[2].items[0].text, "text");
    }

    #[test]
    fn embedded_notes_parse() {
        assert!(!releases().is_empty());
        assert!(releases().windows(2).all(|w| w[0].semver >= w[1].semver));
        assert!(releases().iter().all(|r| !r.groups.is_empty()));
    }

    /// Every card needs a real YYYY-MM-DD date on its first line and only canonical top-level headings.
    #[test]
    fn embedded_notes_have_dates_and_canonical_headings() {
        for (name, md) in RELEASE_NOTES {
            let r = parse_release(name, md);
            let date = r.date.as_deref().unwrap_or_else(|| panic!("{name}: first line has no YYYY-MM-DD date"));
            let p: Vec<u32> = date.split('-').map(|x| x.parse().unwrap()).collect();
            assert!((2000..=2100).contains(&p[0]) && (1..=12).contains(&p[1]) && (1..=31).contains(&p[2]), "{name}: bad date {date}");
            for line in md.lines().filter(|l| l.starts_with('#')) {
                if line.starts_with("###") {
                    continue;
                }
                assert!(
                    ["## New", "## Improved", "## Fixed", "## Known limits"].contains(&line.trim()),
                    "{name}: non-canonical heading {line:?}"
                );
            }
        }
    }
}
