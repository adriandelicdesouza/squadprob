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
    Driver,
    Gunner,
    Pilot,
    Commander,
    Raider,
    Unarmed,
    Other(String),
}

impl KitRole {
    pub const STANDARD: [KitRole; 18] = [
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
        KitRole::Driver,
        KitRole::Gunner,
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
            KitRole::Driver => "Driver",
            KitRole::Gunner => "Gunner",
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
            "driver" => KitRole::Driver,
            "gunner" => KitRole::Gunner,
            "pilot" | "heli" | "helicopter pilot" => KitRole::Pilot,
            "commander" | "cmd" => KitRole::Commander,
            "raider" | "scout" => KitRole::Raider,
            "unarmed" => KitRole::Unarmed,
            _ => KitRole::Other(raw.trim().to_string()),
        }
    }

    pub fn is_anti_armor(&self) -> bool {
        matches!(
            self,
            KitRole::LightAntiTank | KitRole::HeavyAntiTank | KitRole::Crewman | KitRole::Driver | KitRole::Gunner
        )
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
    /// ISO date or spreadsheet date string, e.g. "2026-12-24" or "5/3/2025".
    pub played_at: String,
    /// Spreadsheet Match ID (e.g. "#001"), if any.
    pub ext_match_id: String,
    pub rating: Option<u8>,
    pub server: String,
    pub layer: String,
    pub gamemode: String,
    pub friendly_faction: String,
    pub enemy_faction: String,
    pub matchup: String,
    pub friendly_tickets: Option<i32>,
    pub enemy_tickets: Option<i32>,
    pub ticket_diff: Option<i32>,
    pub win: Option<bool>,
    pub kit: KitRole,
    pub squad_num: Option<u32>,
    /// Playstyle / role mode (e.g. "Attack", "Defense", "FLEX", "Armor", "Recon", "QRF").
    pub play_mode: String,
    pub point: String,
    pub kills: u32,
    pub downs: u32,
    pub deaths: u32,
    pub revives: u32,
    pub mbt: u32,
    pub ifv: u32,
    pub other_vehicles: u32,
    pub teamwork_score: u32,
    pub combat_score: u32,
    pub objective_score: u32,
    pub total_score: u32,
    pub tix: i32,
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
            ext_match_id: String::new(),
            rating: None,
            server: String::new(),
            layer: String::new(),
            gamemode: String::new(),
            friendly_faction: String::new(),
            enemy_faction: String::new(),
            matchup: String::new(),
            friendly_tickets: None,
            enemy_tickets: None,
            ticket_diff: None,
            win: None,
            kit: KitRole::Rifleman,
            squad_num: None,
            play_mode: String::new(),
            point: String::new(),
            kills: 0,
            downs: 0,
            deaths: 0,
            revives: 0,
            mbt: 0,
            ifv: 0,
            other_vehicles: 0,
            teamwork_score: 0,
            combat_score: 0,
            objective_score: 0,
            total_score: 0,
            tix: 0,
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
        feed(&self.ext_match_id.trim().to_ascii_lowercase());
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
/// Supports both generic exports and the Squad Statistics Tracker V2.0 multi-row header layout.
pub fn parse_delimited_stats(text: &str, now_ms: i64) -> Result<Vec<StatEntry>, String> {
    let all_lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if all_lines.is_empty() {
        return Err("Empty spreadsheet".into());
    }

    // Find the column header row (skipping section banner rows like "Match Overview,,,...").
    let mut header_idx = None;
    let mut delim = ',';
    let mut headers: Vec<String> = Vec::new();
    for (idx, line) in all_lines.iter().take(5).enumerate() {
        let d = if line.matches('\t').count() > line.matches(',').count() { '\t' } else { ',' };
        let h: Vec<String> = split_delimited_row(line, d)
            .into_iter()
            .map(|c| c.trim().to_ascii_lowercase().replace(['_', '-'], " "))
            .collect();
        let has_kit = h.iter().any(|x| x == "kit" || x == "role");
        let has_kills = h.iter().any(|x| x == "k" || x == "kills" || x == "kill");
        let has_score = h.iter().any(|x| x == "obj" || x == "total score" || x == "score");
        if has_kit || has_kills || has_score {
            header_idx = Some(idx);
            delim = d;
            headers = h;
            break;
        }
    }

    let header_idx = header_idx.ok_or_else(|| {
        "Could not recognize stat columns (expected headers like Date, Maps/Layer, Kit, K/Kills, D/Deaths, OBJ/Score)".to_string()
    })?;

    // Exact match first so single-letter Squad headers ("r", "i", "k", "d", "o") don't collide.
    let col = |exact: &[&str], contains: &[&str]| -> Option<usize> {
        headers
            .iter()
            .position(|h| exact.iter().any(|e| h == e))
            .or_else(|| headers.iter().position(|h| contains.iter().any(|c| h.contains(c))))
    };

    let c_rtg = col(&["rtg", "rating"], &[]);
    let c_date = col(&["date", "played at", "timestamp"], &["played at"]);
    let c_match_id = col(&["match id", "id"], &[]);
    let c_server = col(&["server"], &[]);
    let c_layer = col(&["maps", "map", "layer"], &["layer"]);
    let c_gamemode = col(&["gamemode", "game mode"], &[]);
    let c_friendly = col(&["friendly faction", "friendly"], &[]);
    let c_tickets = col(&["tickets"], &[]);
    let c_enemy = col(&["enemy faction", "enemy"], &[]);
    let c_matchup = col(&["matchup", "factions", "teams", "vs"], &[]);
    let c_revives = col(&["r", "revives", "revive", "rev"], &["revive"]);
    let c_downs = col(&["i", "incaps", "downs", "down"], &["incap"]);
    let c_kills = col(&["k", "kills", "kill"], &[]);
    let c_deaths = col(&["d", "deaths", "death"], &[]);
    let c_mbt = col(&["mbt"], &[]);
    let c_ifv = col(&["ifv"], &[]);
    let c_other_veh = col(&["o", "other vehicles", "others"], &[]);
    let c_objective = col(&["obj", "objective"], &["objective"]);
    let c_teamwork = col(&["team", "teamwork"], &["teamwork"]);
    let c_combat = col(&["att", "combat", "attack"], &["combat"]);
    let c_total = col(&["total score", "total", "score"], &["total score"]);
    let c_tix = col(&["tix"], &[]);
    let c_pt = col(&["pt.", "pt", "point"], &[]);
    let c_wl = col(&["w/l", "wl", "win/loss", "result"], &[]);
    let c_ticket_diff = col(&["ticket diff", "diff"], &[]);
    let c_kit = col(&["kit", "role", "class"], &[]);
    let c_sq = col(&["sq#", "sq", "squad"], &[]);
    let c_mode = col(&["mode"], &[]);
    let c_notes = col(&["notes", "note", "comment"], &[]);

    let parse_u32 = |row: &[String], idx: Option<usize>| -> u32 {
        idx.and_then(|i| row.get(i))
            .and_then(|s| s.trim().replace(',', "").parse::<u32>().ok())
            .unwrap_or(0)
    };
    let parse_i32_opt = |row: &[String], idx: Option<usize>| -> Option<i32> {
        idx.and_then(|i| row.get(i))
            .and_then(|s| s.trim().replace(',', "").parse::<i32>().ok())
    };
    let get_str = |row: &[String], idx: Option<usize>| -> String {
        idx.and_then(|i| row.get(i)).map(|s| s.trim().to_string()).unwrap_or_default()
    };

    let mut out = Vec::new();
    for line in all_lines.into_iter().skip(header_idx + 1) {
        let row = split_delimited_row(line, delim);
        let kit_raw = get_str(&row, c_kit);
        let ext_id = get_str(&row, c_match_id);
        let played_at = get_str(&row, c_date);
        let server = get_str(&row, c_server);
        let map_raw = get_str(&row, c_layer);
        let gamemode = get_str(&row, c_gamemode);
        let friendly = get_str(&row, c_friendly);
        let enemy = get_str(&row, c_enemy);
        let mut matchup = get_str(&row, c_matchup);
        let kills = parse_u32(&row, c_kills);
        let deaths = parse_u32(&row, c_deaths);
        let revives = parse_u32(&row, c_revives);
        let downs = parse_u32(&row, c_downs);
        let objective_score = parse_u32(&row, c_objective);
        let teamwork_score = parse_u32(&row, c_teamwork);
        let combat_score = parse_u32(&row, c_combat);
        let mut total_score = parse_u32(&row, c_total);
        if total_score == 0 {
            total_score = teamwork_score + combat_score + objective_score;
        }

        // Skip blank/template rows (including pre-numbered rows like ",,#037,,,,0,,,,").
        if played_at.is_empty()
            && server.is_empty()
            && map_raw.is_empty()
            && friendly.is_empty()
            && enemy.is_empty()
            && matchup.is_empty()
            && kit_raw.is_empty()
            && kills == 0
            && downs == 0
            && deaths == 0
            && revives == 0
            && total_score == 0
        {
            continue;
        }

        if !friendly.is_empty() || !enemy.is_empty() {
            matchup = match (friendly.is_empty(), enemy.is_empty()) {
                (false, false) => format!("{friendly} vs {enemy}"),
                (false, true) => friendly.clone(),
                (true, false) => format!("vs {enemy}"),
                (true, true) => String::new(),
            };
        }

        let layer = if !map_raw.is_empty() && !gamemode.is_empty() && !map_raw.contains(&gamemode) {
            format!("{map_raw} ({gamemode})")
        } else {
            map_raw
        };

        let friendly_tickets = parse_i32_opt(&row, c_tickets);
        let enemy_tickets = parse_i32_opt(&row, c_tickets.map(|i| i + 2));
        let win = match get_str(&row, c_wl).to_ascii_uppercase().as_str() {
            "W" | "WIN" => Some(true),
            "L" | "LOSS" => Some(false),
            _ => None,
        };

        let mut entry = StatEntry {
            schema_version: STAT_SCHEMA_VERSION,
            id: String::new(),
            revision: 1,
            updated_ms: now_ms,
            played_at,
            ext_match_id: ext_id,
            rating: parse_i32_opt(&row, c_rtg).and_then(|v| u8::try_from(v).ok()),
            server,
            layer,
            gamemode,
            friendly_faction: friendly,
            enemy_faction: enemy,
            matchup,
            friendly_tickets,
            enemy_tickets,
            ticket_diff: parse_i32_opt(&row, c_ticket_diff),
            win,
            kit: KitRole::from_str_fuzzy(&kit_raw),
            squad_num: parse_i32_opt(&row, c_sq).and_then(|v| u32::try_from(v).ok()),
            play_mode: get_str(&row, c_mode),
            point: get_str(&row, c_pt),
            kills,
            downs,
            deaths,
            revives,
            mbt: parse_u32(&row, c_mbt),
            ifv: parse_u32(&row, c_ifv),
            other_vehicles: parse_u32(&row, c_other_veh),
            teamwork_score,
            combat_score,
            objective_score,
            total_score,
            tix: parse_i32_opt(&row, c_tix).unwrap_or(0),
            source: StatSource::Import,
            match_id: None,
            notes: get_str(&row, c_notes),
        };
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

    #[test]
    fn parses_squad_statistics_tracker_v2_csv_schema() {
        let csv = "\
Match Overview,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,Ratios,,,,,,,,,,,,,,,Compiled Statistics,,,,,,,,,,,,
RTG,Date,Match ID,Server,Maps,Gamemode,Friendly Faction,,Tickets,,,,Enemy Faction,R,I,K,D,MBT,IFV,O,OBJ,TEAM,ATT,TIX,Pt.,W/L,Ticket Diff,Kit,SQ#,Mode,,R/I
2,5/29/2025,#030,BAJA:SD,Fool's Road,Invasion,Western PMC,,0,vs.,386,,United States Army,0,13,9,9,0,0,1,300,40,340,5,1st,L,-386,Gunner,2,Armor,,0
3,6/23/2025,#036,NPF1,Manicouagan,RAAS,PLAAGF,,98,vs.,0,,Canadian Army,0,15,14,0,1,0,2,0,150,500,39,3rd,W,98,Driver,5,Armor,,0
,,,,,,,,,,,,,,,,,,,,,,,,,,0,,,,,,
";
        let rows = parse_delimited_stats(csv, 1000).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ext_match_id, "#030");
        assert_eq!(rows[0].server, "BAJA:SD");
        assert_eq!(rows[0].kit, KitRole::Gunner);
        assert_eq!(rows[0].win, Some(false));
        assert_eq!(rows[0].ticket_diff, Some(-386));
        assert_eq!(rows[0].other_vehicles, 1);
        assert_eq!(rows[0].tix, 5);
        assert_eq!(rows[0].play_mode, "Armor");

        assert_eq!(rows[1].kit, KitRole::Driver);
        assert_eq!(rows[1].win, Some(true));
        assert_eq!(rows[1].mbt, 1);
        assert_eq!(rows[1].other_vehicles, 2);
    }

    #[test]
    fn skips_blank_template_rows_with_match_id() {
        let csv = "\
RTG,Date,Match ID,Server,Maps,Gamemode,Friendly Faction,,Tickets,,,,Enemy Faction,R,I,K,D,MBT,IFV,O,OBJ,TEAM,ATT,TIX,Pt.,W/L,Ticket Diff,Kit,SQ#,Mode,,R/I
2,5/29/2025,#030,BAJA:SD,Fool's Road,Invasion,Western PMC,,0,vs.,386,,United States Army,0,13,9,9,0,0,1,300,40,340,5,1st,L,-386,Gunner,2,Armor,,0
,,#031,,,,,,,,,,,,,,,,,,,,0,,,,,,,,,,0
,,#032,,,,,,,,,,,,,0,0,0,0,0,0,0,0,0,0,,,,,,,0
";
        let rows = parse_delimited_stats(csv, 1000).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ext_match_id, "#030");
    }
}
