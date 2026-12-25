//! Standalone player stat tracker (v6.0): independent from match sessions, with deterministic
//! content-hashed IDs, CSV/TSV spreadsheet ingestion, per-kit mastery tiers, and medals.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const STAT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum KitRole {
    #[default]
    Rifleman,
    SquadLeader,
    Medic,
    AutomaticRifleman,
    MachineGunner,
    Grenadier,
    LightAntiTank,
    HeavyAntiTank,
    Marksman,
    Sniper,
    CombatEngineer,
    Sapper,
    Crewman,
    Pilot,
    Commander,
    Raider,
    Unarmed,
    Other(String),
}

impl KitRole {
    pub const STANDARD: [KitRole; 16] = [
        KitRole::Rifleman,
        KitRole::SquadLeader,
        KitRole::Medic,
        KitRole::AutomaticRifleman,
        KitRole::MachineGunner,
        KitRole::Grenadier,
        KitRole::LightAntiTank,
        KitRole::HeavyAntiTank,
        KitRole::Marksman,
        KitRole::Sniper,
        KitRole::CombatEngineer,
        KitRole::Sapper,
        KitRole::Crewman,
        KitRole::Pilot,
        KitRole::Commander,
        KitRole::Raider,
    ];

    pub fn label(&self) -> &str {
        match self {
            KitRole::Rifleman => "Rifleman",
            KitRole::SquadLeader => "Squad Leader",
            KitRole::Medic => "Medic",
            KitRole::AutomaticRifleman => "Automatic Rifleman",
            KitRole::MachineGunner => "Machine Gunner",
            KitRole::Grenadier => "Grenadier",
            KitRole::LightAntiTank => "Light Anti-Tank",
            KitRole::HeavyAntiTank => "Heavy Anti-Tank",
            KitRole::Marksman => "Marksman",
            KitRole::Sniper => "Sniper",
            KitRole::CombatEngineer => "Combat Engineer",
            KitRole::Sapper => "Sapper",
            KitRole::Crewman => "Crewman",
            KitRole::Pilot => "Pilot",
            KitRole::Commander => "Commander",
            KitRole::Raider => "Raider",
            KitRole::Unarmed => "Unarmed",
            KitRole::Other(s) => s.as_str(),
        }
    }

    /// Normalize common spreadsheet/OCR kit names into a canonical `KitRole`.
    pub fn from_str_fuzzy(raw: &str) -> KitRole {
        let s = raw.trim().to_ascii_lowercase();
        if s.is_empty() {
            return KitRole::Rifleman;
        }
        match s.as_str() {
            "rifleman" | "rif" | "rifle" => KitRole::Rifleman,
            "sl" | "squad leader" | "squadleader" | "lead" => KitRole::SquadLeader,
            "medic" | "med" | "corpsman" => KitRole::Medic,
            "ar" | "auto rifleman" | "automatic rifleman" | "autorifleman" => KitRole::AutomaticRifleman,
            "mg" | "machine gunner" | "machinegunner" | "hmg" => KitRole::MachineGunner,
            "grenadier" | "gren" | "gl" => KitRole::Grenadier,
            "lat" | "light anti-tank" | "light antitank" | "light at" => KitRole::LightAntiTank,
            "hat" | "heavy anti-tank" | "heavy antitank" | "heavy at" => KitRole::HeavyAntiTank,
            "marksman" | "dmr" => KitRole::Marksman,
            "sniper" => KitRole::Sniper,
            "engineer" | "combat engineer" | "eng" => KitRole::CombatEngineer,
            "sapper" => KitRole::Sapper,
            "crewman" | "crew" | "armor" | "tanker" => KitRole::Crewman,
            "pilot" | "heli" | "helicopter pilot" => KitRole::Pilot,
            "commander" | "cmd" => KitRole::Commander,
            "raider" | "scout" => KitRole::Raider,
            "unarmed" => KitRole::Unarmed,
            _ => KitRole::Other(raw.trim().to_string()),
        }
    }

    pub fn is_anti_armor(&self) -> bool {
        matches!(self, KitRole::LightAntiTank | KitRole::HeavyAntiTank | KitRole::Crewman)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StatSource {
    Screenshot,
    Import,
    #[default]
    Manual,
}

impl StatSource {
    pub fn label(self) -> &'static str {
        match self {
            StatSource::Screenshot => "Screenshot",
            StatSource::Import => "Import",
            StatSource::Manual => "Manual",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatEntry {
    pub schema_version: u32,
    pub id: String,
    pub revision: u64,
    pub updated_ms: i64,
    /// ISO date or date-time string, e.g. "2026-12-24" or "2026-12-24 21:30".
    pub played_at: String,
    pub layer: String,
    pub matchup: String,
    pub kit: KitRole,
    pub kills: u32,
    pub downs: u32,
    pub deaths: u32,
    pub revives: u32,
    pub teamwork_score: u32,
    pub combat_score: u32,
    pub objective_score: u32,
    pub total_score: u32,
    pub source: StatSource,
    pub match_id: Option<String>,
    pub notes: String,
}

impl Default for StatEntry {
    fn default() -> Self {
        Self {
            schema_version: STAT_SCHEMA_VERSION,
            id: String::new(),
            revision: 1,
            updated_ms: 0,
            played_at: String::new(),
            layer: String::new(),
            matchup: String::new(),
            kit: KitRole::Rifleman,
            kills: 0,
            downs: 0,
            deaths: 0,
            revives: 0,
            teamwork_score: 0,
            combat_score: 0,
            objective_score: 0,
            total_score: 0,
            source: StatSource::Manual,
            match_id: None,
            notes: String::new(),
        }
    }
}

impl StatEntry {
    /// Deterministic, version-independent FNV-1a 64-bit hex ID from stable match stat fields.
    /// Never includes `schema_version`, `revision`, `updated_ms`, or app version, so re-importing
    /// or syncing across different Squad Prob versions never creates duplicates.
    pub fn compute_id(&self) -> String {
        const FNV_OFFSET: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x100000001b3;
        let mut h = FNV_OFFSET;
        let mut feed = |s: &str| {
            for b in s.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(FNV_PRIME);
            }
            h ^= 0xff;
            h = h.wrapping_mul(FNV_PRIME);
        };
        feed(&self.played_at.trim().to_ascii_lowercase());
        feed(&self.layer.trim().to_ascii_lowercase());
        feed(&self.matchup.trim().to_ascii_lowercase());
        feed(&self.kit.label().to_ascii_lowercase());
        feed(&self.kills.to_string());
        feed(&self.downs.to_string());
        feed(&self.deaths.to_string());
        feed(&self.revives.to_string());
        feed(&self.total_score.to_string());
        format!("st-{h:016x}")
    }

    pub fn ensure_id(&mut self) {
        if self.id.trim().is_empty() {
            self.id = self.compute_id();
        }
    }

    pub fn kd(&self) -> f32 {
        if self.deaths == 0 {
            self.kills as f32
        } else {
            self.kills as f32 / self.deaths as f32
        }
    }
}

/// Mastery tier for a kit, requiring both cumulative kills and minimum rounds played
/// so a single outlier game doesn't over-rank a kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MasteryTier {
    Recruit,
    Bronze,
    Silver,
    Gold,
    Veteran,
    Ace,
}

impl MasteryTier {
    pub fn label(self) -> &'static str {
        match self {
            MasteryTier::Recruit => "Recruit",
            MasteryTier::Bronze => "Bronze",
            MasteryTier::Silver => "Silver",
            MasteryTier::Gold => "Gold",
            MasteryTier::Veteran => "Veteran",
            MasteryTier::Ace => "Ace",
        }
    }

    pub fn for_kit(matches: u32, kills: u32, revives: u32) -> Self {
        let effective = kills + revives / 2;
        if matches >= 40 && effective >= 300 {
            MasteryTier::Ace
        } else if matches >= 25 && effective >= 175 {
            MasteryTier::Veteran
        } else if matches >= 15 && effective >= 90 {
            MasteryTier::Gold
        } else if matches >= 8 && effective >= 40 {
            MasteryTier::Silver
        } else if matches >= 3 && effective >= 12 {
            MasteryTier::Bronze
        } else {
            MasteryTier::Recruit
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitSummary {
    pub kit: KitRole,
    pub matches: u32,
    pub kills: u32,
    pub downs: u32,
    pub deaths: u32,
    pub revives: u32,
    pub total_score: u64,
    pub kd: f32,
    pub avg_kills: f32,
    pub avg_revives: f32,
    pub avg_score: f32,
    pub tier: MasteryTier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CareerSummary {
    pub matches: u32,
    pub kills: u32,
    pub downs: u32,
    pub deaths: u32,
    pub revives: u32,
    pub total_score: u64,
    pub kd: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Medal {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub description: String,
    pub earned: bool,
    pub progress: String,
}

pub fn compute_career_summary(entries: &[StatEntry]) -> CareerSummary {
    let mut s = CareerSummary {
        matches: entries.len() as u32,
        kills: 0,
        downs: 0,
        deaths: 0,
        revives: 0,
        total_score: 0,
        kd: 0.0,
    };
    for e in entries {
        s.kills += e.kills;
        s.downs += e.downs;
        s.deaths += e.deaths;
        s.revives += e.revives;
        s.total_score += e.total_score as u64;
    }
    s.kd = if s.deaths == 0 {
        s.kills as f32
    } else {
        s.kills as f32 / s.deaths as f32
    };
    s
}

pub fn compute_kit_summaries(entries: &[StatEntry]) -> Vec<KitSummary> {
    let mut by_kit: BTreeMap<String, (KitRole, Vec<&StatEntry>)> = BTreeMap::new();
    for e in entries {
        let key = e.kit.label().to_string();
        by_kit.entry(key).or_insert_with(|| (e.kit.clone(), Vec::new())).1.push(e);
    }
    let mut out: Vec<KitSummary> = by_kit
        .into_values()
        .map(|(kit, list)| {
            let matches = list.len() as u32;
            let kills: u32 = list.iter().map(|e| e.kills).sum();
            let downs: u32 = list.iter().map(|e| e.downs).sum();
            let deaths: u32 = list.iter().map(|e| e.deaths).sum();
            let revives: u32 = list.iter().map(|e| e.revives).sum();
            let total_score: u64 = list.iter().map(|e| e.total_score as u64).sum();
            let m = matches.max(1) as f32;
            let kd = if deaths == 0 { kills as f32 } else { kills as f32 / deaths as f32 };
            KitSummary {
                tier: MasteryTier::for_kit(matches, kills, revives),
                kit,
                matches,
                kills,
                downs,
                deaths,
                revives,
                total_score,
                kd,
                avg_kills: kills as f32 / m,
                avg_revives: revives as f32 / m,
                avg_score: total_score as f32 / m,
            }
        })
        .collect();
    out.sort_by(|a, b| b.matches.cmp(&a.matches).then_with(|| b.kd.total_cmp(&a.kd)));
    out
}

pub fn compute_medals(entries: &[StatEntry]) -> Vec<Medal> {
    let career = compute_career_summary(entries);
    let kits = compute_kit_summaries(entries);
    let max_kills = entries.iter().map(|e| e.kills).max().unwrap_or(0);
    let max_revives_medic = entries
        .iter()
        .filter(|e| matches!(e.kit, KitRole::Medic))
        .map(|e| e.revives)
        .max()
        .unwrap_or(0);
    let untouchable = entries.iter().any(|e| e.kills >= 5 && e.deaths <= 1);
    let armor_hunter = entries
        .iter()
        .any(|e| e.kit.is_anti_armor() && e.combat_score >= 800);

    // Hot streak: 3+ consecutive entries (in chronological order) with K/D >= 2.0
    let mut sorted: Vec<&StatEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.played_at.cmp(&b.played_at));
    let mut streak = 0u32;
    let mut best_streak = 0u32;
    for e in sorted {
        if e.kd() >= 2.0 && e.kills >= 4 {
            streak += 1;
            best_streak = best_streak.max(streak);
        } else {
            streak = 0;
        }
    }

    let specialist = kits
        .iter()
        .filter(|k| k.matches >= 5)
        .max_by(|a, b| a.kd.total_cmp(&b.kd));

    vec![
        Medal {
            id: "first_blood",
            name: "First Blood",
            category: "Milestone",
            description: "Reach 10 career kills".into(),
            earned: career.kills >= 10,
            progress: format!("{}/10 kills", career.kills.min(10)),
        },
        Medal {
            id: "centurion",
            name: "Centurion",
            category: "Milestone",
            description: "Reach 100 career kills".into(),
            earned: career.kills >= 100,
            progress: format!("{}/100 kills", career.kills.min(100)),
        },
        Medal {
            id: "reaper",
            name: "Reaper",
            category: "Milestone",
            description: "Reach 500 career kills".into(),
            earned: career.kills >= 500,
            progress: format!("{}/500 kills", career.kills.min(500)),
        },
        Medal {
            id: "warlord",
            name: "Warlord",
            category: "Milestone",
            description: "Reach 1,000 career kills".into(),
            earned: career.kills >= 1000,
            progress: format!("{}/1000 kills", career.kills.min(1000)),
        },
        Medal {
            id: "double_digits",
            name: "Double Digits",
            category: "Match",
            description: "Score 10+ kills in a single match".into(),
            earned: max_kills >= 10,
            progress: format!("Best: {max_kills} kills"),
        },
        Medal {
            id: "one_man_army",
            name: "One-Man Army",
            category: "Match",
            description: "Score 20+ kills in a single match".into(),
            earned: max_kills >= 20,
            progress: format!("Best: {max_kills} kills"),
        },
        Medal {
            id: "untouchable",
            name: "Untouchable",
            category: "Match",
            description: "5+ kills with at most 1 death in a match".into(),
            earned: untouchable,
            progress: if untouchable { "Unlocked".into() } else { "0/1".into() },
        },
        Medal {
            id: "combat_medic",
            name: "Combat Medic",
            category: "Match",
            description: "10+ revives in a single match as Medic".into(),
            earned: max_revives_medic >= 10,
            progress: format!("Best: {max_revives_medic} revives"),
        },
        Medal {
            id: "armor_hunter",
            name: "Armor Hunter",
            category: "Match",
            description: "800+ combat score as LAT, HAT, or Crewman".into(),
            earned: armor_hunter,
            progress: if armor_hunter { "Unlocked".into() } else { "0/1".into() },
        },
        Medal {
            id: "hot_streak",
            name: "Hot Streak",
            category: "Consistency",
            description: "3+ consecutive matches with 2.0+ K/D and 4+ kills".into(),
            earned: best_streak >= 3,
            progress: format!("Best streak: {best_streak}/3"),
        },
        Medal {
            id: "kit_specialist",
            name: "Kit Specialist",
            category: "Consistency",
            description: "Play 5+ matches with a kit to crown your top specialist".into(),
            earned: specialist.is_some(),
            progress: match specialist {
                Some(k) => format!("{} ({:.2} K/D)", k.kit.label(), k.kd),
                None => "Need 5 matches on one kit".into(),
            },
        },
    ]
}

/// Parse a CSV or TSV spreadsheet export into `StatEntry` rows.
/// Column matching is header-based and case-insensitive.
pub fn parse_delimited_stats(text: &str, now_ms: i64) -> Result<Vec<StatEntry>, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header_line = lines.next().ok_or_else(|| "Empty spreadsheet".to_string())?;
    let delim = if header_line.matches('\t').count() > header_line.matches(',').count() {
        '\t'
    } else {
        ','
    };
    let headers: Vec<String> = split_delimited_row(header_line, delim)
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase().replace(['_', '-'], " "))
        .collect();

    let col = |names: &[&str]| -> Option<usize> {
        headers.iter().position(|h| names.iter().any(|n| h == n || h.contains(n)))
    };

    let c_date = col(&["date", "played at", "time", "timestamp"]);
    let c_layer = col(&["layer", "map"]);
    let c_matchup = col(&["matchup", "factions", "teams", "vs"]);
    let c_kit = col(&["kit", "role", "class"]);
    let c_kills = col(&["kills", "kill"]);
    let c_downs = col(&["downs", "down", "incap"]);
    let c_deaths = col(&["deaths", "death"]);
    let c_revives = col(&["revives", "revive", "rev"]);
    let c_teamwork = col(&["teamwork"]);
    let c_combat = col(&["combat"]);
    let c_objective = col(&["objective", "obj"]);
    let c_total = col(&["total score", "total", "score"]);
    let c_notes = col(&["notes", "note", "comment"]);

    if c_kit.is_none() && c_kills.is_none() && c_total.is_none() {
        return Err("Could not recognize stat columns (expected headers like Date, Layer, Kit, Kills, Deaths, Score)".into());
    }

    let parse_u32 = |row: &[String], idx: Option<usize>| -> u32 {
        idx.and_then(|i| row.get(i))
            .and_then(|s| s.trim().replace(',', "").parse::<u32>().ok())
            .unwrap_or(0)
    };
    let get_str = |row: &[String], idx: Option<usize>| -> String {
        idx.and_then(|i| row.get(i)).map(|s| s.trim().to_string()).unwrap_or_default()
    };

    let mut out = Vec::new();
    for line in lines {
        let row = split_delimited_row(line, delim);
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mut entry = StatEntry {
            schema_version: STAT_SCHEMA_VERSION,
            id: String::new(),
            revision: 1,
            updated_ms: now_ms,
            played_at: get_str(&row, c_date),
            layer: get_str(&row, c_layer),
            matchup: get_str(&row, c_matchup),
            kit: KitRole::from_str_fuzzy(&get_str(&row, c_kit)),
            kills: parse_u32(&row, c_kills),
            downs: parse_u32(&row, c_downs),
            deaths: parse_u32(&row, c_deaths),
            revives: parse_u32(&row, c_revives),
            teamwork_score: parse_u32(&row, c_teamwork),
            combat_score: parse_u32(&row, c_combat),
            objective_score: parse_u32(&row, c_objective),
            total_score: parse_u32(&row, c_total),
            source: StatSource::Import,
            match_id: None,
            notes: get_str(&row, c_notes),
        };
        if entry.total_score == 0 {
            entry.total_score = entry.teamwork_score + entry.combat_score + entry.objective_score;
        }
        entry.ensure_id();
        out.push(entry);
    }
    Ok(out)
}

fn split_delimited_row(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if c == delim && !in_quotes {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_id_ignores_version_and_revision() {
        let mut a = StatEntry {
            played_at: "2026-12-24".into(),
            layer: "Gorodok_RAAS_v1".into(),
            matchup: "USA vs RGF".into(),
            kit: KitRole::HeavyAntiTank,
            kills: 11,
            downs: 13,
            deaths: 4,
            revives: 1,
            total_score: 1450,
            schema_version: 1,
            revision: 1,
            ..Default::default()
        };
        let mut b = a.clone();
        b.schema_version = 99;
        b.revision = 42;
        b.updated_ms = 999999;
        a.ensure_id();
        b.ensure_id();
        assert_eq!(a.id, b.id);
        assert!(a.id.starts_with("st-"));
    }

    #[test]
    fn parse_csv_and_compute_kit_summaries_and_medals() {
        let csv = "\
Date,Layer,Matchup,Kit,Kills,Downs,Deaths,Revives,Combat,Teamwork,Objective,Total Score
2026-12-20,Yehorivka_AAS_v1,USA vs RGF,HAT,12,14,3,0,920,210,300,1430
2026-12-21,Fallujah_RAAS_v2,USMC vs INS,Medic,4,5,2,12,300,800,250,1350
2026-12-22,Mutaha_RAAS_v1,BAF vs MEA,Rifleman,10,12,1,2,650,200,300,1150
";
        let rows = parse_delimited_stats(csv, 1000).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].kit, KitRole::HeavyAntiTank);
        assert_eq!(rows[1].kit, KitRole::Medic);
        assert_eq!(rows[2].kit, KitRole::Rifleman);

        let kits = compute_kit_summaries(&rows);
        assert_eq!(kits.len(), 3);

        let medals = compute_medals(&rows);
        assert!(medals.iter().find(|m| m.id == "first_blood").unwrap().earned);
        assert!(medals.iter().find(|m| m.id == "double_digits").unwrap().earned);
        assert!(medals.iter().find(|m| m.id == "untouchable").unwrap().earned);
        assert!(medals.iter().find(|m| m.id == "combat_medic").unwrap().earned);
        assert!(medals.iter().find(|m| m.id == "armor_hunter").unwrap().earned);
        assert!(medals.iter().find(|m| m.id == "hot_streak").unwrap().earned);
    }
}
