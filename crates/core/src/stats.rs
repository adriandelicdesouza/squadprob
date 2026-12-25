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

    pub fn vehicle_kills(&self) -> u32 {
        self.mbt + self.ifv + self.other_vehicles
    }

    /// A Manual entry pre-filled from a match that just ended in Live mode, for the Stat Tracker
    /// review modal. Blank sides are omitted from the matchup the way the spreadsheet importer does
    /// it; date, match ID, kit, and scoreboard numbers are left for the player to fill in.
    pub fn from_live_match(
        server: &str,
        layer: &str,
        gamemode: &str,
        friendly_faction: &str,
        enemy_faction: &str,
        won: Option<bool>,
    ) -> StatEntry {
        let (friendly, enemy) = (friendly_faction.trim(), enemy_faction.trim());
        let matchup = match (friendly.is_empty(), enemy.is_empty()) {
            (false, false) => format!("{friendly} vs {enemy}"),
            (false, true) => friendly.to_string(),
            (true, false) => format!("vs {enemy}"),
            (true, true) => String::new(),
        };
        StatEntry {
            server: server.trim().to_string(),
            layer: layer.trim().to_string(),
            gamemode: gamemode.trim().to_string(),
            friendly_faction: friendly.to_string(),
            enemy_faction: enemy.to_string(),
            matchup,
            win: won,
            source: StatSource::Manual,
            ..Default::default()
        }
    }
}

// Estimated ticket values. These are commonly quoted Squad ticket costs: an infantry respawn
// costs 1 ticket, and destroyed vehicles cost roughly 15 for an MBT, 10 for an IFV, and 5 for
// lighter vehicles. Real values vary by vehicle and layer and were not verified against game files
// here, so treat them as a guess and the result as an estimate.
/// Estimated enemy tickets lost per infantry kill.
pub const TICKETS_PER_KILL: f32 = 1.0;
/// Estimated friendly tickets lost per death.
pub const TICKETS_PER_DEATH: f32 = 1.0;
/// Estimated friendly tickets saved per revive (the downed teammate didn't give up).
pub const TICKETS_PER_REVIVE: f32 = 1.0;
/// Estimated enemy tickets lost per main battle tank destroyed.
pub const TICKETS_PER_MBT: f32 = 15.0;
/// Estimated enemy tickets lost per IFV destroyed.
pub const TICKETS_PER_IFV: f32 = 10.0;
/// Estimated enemy tickets lost per other vehicle destroyed.
pub const TICKETS_PER_OTHER_VEHICLE: f32 = 5.0;

/// Estimated net tickets one match swung toward our side: enemy tickets from kills and vehicle
/// kills, plus friendly tickets saved by revives, minus friendly tickets lost to our deaths.
/// Estimate only: not every kill costs a ticket, and vehicle ticket values vary by layer.
pub fn estimate_ticket_impact(e: &StatEntry) -> f32 {
    e.kills as f32 * TICKETS_PER_KILL - e.deaths as f32 * TICKETS_PER_DEATH
        + e.revives as f32 * TICKETS_PER_REVIVE
        + e.mbt as f32 * TICKETS_PER_MBT
        + e.ifv as f32 * TICKETS_PER_IFV
        + e.other_vehicles as f32 * TICKETS_PER_OTHER_VEHICLE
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
    /// Average estimated ticket impact per match (see `estimate_ticket_impact`).
    pub avg_ticket_impact: f32,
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
            let impact: f32 = list.iter().map(|e| estimate_ticket_impact(e)).sum();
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
                avg_ticket_impact: impact / m,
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

// Analytics: map/mode/matchup/play-mode breakdowns, recent form strip, and UTC date helpers.

fn ratio(kills: u32, deaths: u32) -> f32 {
    if deaths == 0 {
        kills as f32
    } else {
        kills as f32 / deaths as f32
    }
}

/// UTC calendar date `"YYYY-MM-DD"` for a Unix epoch timestamp in milliseconds.
pub fn utc_date_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Civil date from days since 1970-01-01 (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Calendar date of a `played_at` string as `(year, month, day)`. Reads ISO dates (`"2026-12-24"`,
/// optionally followed by a time) and US spreadsheet dates (`"5/29/2025"` or `"5/29/25"`).
pub fn parse_played_date(s: &str) -> Option<(i32, u32, u32)> {
    let head = s.trim().split([' ', 'T']).next().unwrap_or("");
    let valid = |y: i32, m: u32, d: u32| y > 0 && (1..=12).contains(&m) && (1..=31).contains(&d);
    if let Some((y, rest)) = head.split_once('-') {
        let (m, d) = rest.split_once('-')?;
        let (y, m, d) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
        return valid(y, m, d).then_some((y, m, d));
    }
    let mut parts = head.split('/');
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    let y_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let mut y: i32 = y_raw.parse().ok()?;
    if y_raw.len() <= 2 {
        y += 2000;
    }
    valid(y, m, d).then_some((y, m, d))
}

fn match_number(e: &StatEntry) -> Option<u32> {
    e.ext_match_id.trim().trim_start_matches('#').parse().ok()
}

/// Oldest first: by played date, then spreadsheet match number, then save time. Entries without a
/// readable date sort last.
pub fn chrono_cmp(a: &StatEntry, b: &StatEntry) -> std::cmp::Ordering {
    let da = parse_played_date(&a.played_at);
    let db = parse_played_date(&b.played_at);
    da.is_none()
        .cmp(&db.is_none())
        .then(da.cmp(&db))
        .then_with(|| a.played_at.cmp(&b.played_at))
        .then_with(|| match_number(a).cmp(&match_number(b)))
        .then_with(|| a.updated_ms.cmp(&b.updated_ms))
        .then_with(|| a.id.cmp(&b.id))
}

/// Entries ordered oldest first (see `chrono_cmp`).
pub fn chronological(entries: &[StatEntry]) -> Vec<&StatEntry> {
    let mut list: Vec<&StatEntry> = entries.iter().collect();
    list.sort_by(|a, b| chrono_cmp(a, b));
    list
}

/// Base map name of a layer: `"Gorodok_RAAS_v1"`, `"Gorodok RAAS v1"`, and `"Gorodok (RAAS)"`
/// all yield `"Gorodok"`. Falls back to the full trimmed layer, or `"Unknown"` if empty.
pub fn map_name(layer: &str) -> String {
    const MODES: [&str; 16] = [
        "aas", "raas", "fraas", "invasion", "inv", "tc", "territory", "skirmish", "destruction", "insurgency", "ins",
        "seed", "training", "track", "ta", "conquest",
    ];
    let base = layer.split('(').next().unwrap_or("").replace('_', " ");
    let mut words = Vec::new();
    for w in base.split_whitespace() {
        let lw = w.to_ascii_lowercase();
        let is_version = lw.len() > 1 && lw.starts_with('v') && lw[1..].chars().all(|c| c.is_ascii_digit());
        if is_version || MODES.contains(&lw.as_str()) {
            break;
        }
        words.push(w);
    }
    let name = words.join(" ");
    if !name.is_empty() {
        name
    } else if !layer.trim().is_empty() {
        layer.trim().to_string()
    } else {
        "Unknown".into()
    }
}

/// Our faction in a match: `friendly_faction`, else the left side of `matchup`, else `"Unknown"`.
pub fn friendly_side(e: &StatEntry) -> String {
    let f = e.friendly_faction.trim();
    if !f.is_empty() {
        return f.to_string();
    }
    let m = e.matchup.trim();
    let lower = m.to_ascii_lowercase();
    let side = if lower.starts_with("vs") {
        ""
    } else if let Some(i) = lower.find(" vs") {
        m[..i].trim()
    } else {
        m
    };
    if side.is_empty() {
        "Unknown".into()
    } else {
        side.to_string()
    }
}

/// Enemy faction in a match: `enemy_faction`, else the right side of `matchup`, else `"Unknown"`.
pub fn enemy_side(e: &StatEntry) -> String {
    let f = e.enemy_faction.trim();
    if !f.is_empty() {
        return f.to_string();
    }
    let m = e.matchup.trim();
    let lower = m.to_ascii_lowercase();
    let rest = if lower.starts_with("vs") {
        &m[2..]
    } else if let Some(i) = lower.find(" vs") {
        &m[i + 3..]
    } else {
        ""
    };
    let side = rest.trim_start_matches('.').trim();
    if side.is_empty() {
        "Unknown".into()
    } else {
        side.to_string()
    }
}

/// `"USA vs RGF"` from factions or `matchup`, with `"Unknown"` for a missing side, or `"Unknown"`
/// when neither side is known.
pub fn matchup_name(e: &StatEntry) -> String {
    let (ours, theirs) = (friendly_side(e), enemy_side(e));
    if ours == "Unknown" && theirs == "Unknown" {
        "Unknown".into()
    } else {
        format!("{ours} vs {theirs}")
    }
}

fn canonical_game_mode(word: &str) -> Option<&'static str> {
    Some(match word.trim().to_ascii_lowercase().as_str() {
        "aas" => "AAS",
        "raas" => "RAAS",
        "fraas" => "FRAAS",
        "invasion" | "inv" => "Invasion",
        "tc" | "territory" | "territory control" => "Territory Control",
        "skirmish" => "Skirmish",
        "destruction" => "Destruction",
        "insurgency" | "ins" => "Insurgency",
        "seed" | "seeding" => "Seed",
        "training" => "Training",
        "track" | "ta" | "track attack" => "Track Attack",
        "conquest" => "Conquest",
        _ => return None,
    })
}

/// Match game mode: `gamemode` (canonicalized so `"raas"` and `"RAAS"` group), else the mode word
/// inside `layer`, else `"Unknown"`.
pub fn game_mode_name(e: &StatEntry) -> String {
    let logged = e.gamemode.trim();
    if !logged.is_empty() {
        return canonical_game_mode(logged).map_or_else(|| logged.to_string(), str::to_string);
    }
    e.layer
        .split(|c: char| c == '_' || c == '(' || c == ')' || c.is_whitespace())
        .find_map(canonical_game_mode)
        .unwrap_or("Unknown")
        .to_string()
}

/// A match's ticket difference: logged `ticket_diff`, else `friendly_tickets - enemy_tickets`.
pub fn ticket_diff_of(e: &StatEntry) -> Option<i32> {
    e.ticket_diff.or(match (e.friendly_tickets, e.enemy_tickets) {
        (Some(f), Some(t)) => Some(f - t),
        _ => None,
    })
}

/// Aggregated results for one map, game mode, faction matchup, or play mode.
#[derive(Debug, Clone, PartialEq)]
pub struct Breakdown {
    pub name: String,
    pub matches: u32,
    pub wins: u32,
    pub losses: u32,
    /// Wins over decided matches; `None` when no match has a result.
    pub win_rate: Option<f32>,
    pub kills: u32,
    pub deaths: u32,
    /// Kills over deaths across these matches.
    pub avg_kd: f32,
    pub avg_score: f32,
    /// Average ticket difference over matches that have one (see `ticket_diff_of`).
    pub avg_ticket_diff: Option<f32>,
    /// Average objective (OBJ) score per match.
    pub avg_obj_score: f32,
    /// Average teamwork (TEAM) score per match.
    pub avg_team_score: f32,
    /// Average combat (ATT) score per match.
    pub avg_attack_score: f32,
    /// Average estimated ticket impact per match (see `estimate_ticket_impact`).
    pub avg_ticket_impact: f32,
}

fn breakdown_by(entries: &[StatEntry], key: impl Fn(&StatEntry) -> String) -> Vec<Breakdown> {
    let mut groups: BTreeMap<String, (String, Vec<&StatEntry>)> = BTreeMap::new();
    for e in entries {
        let name = key(e);
        groups.entry(name.to_lowercase()).or_insert_with(|| (name, Vec::new())).1.push(e);
    }
    let mut out: Vec<Breakdown> = groups
        .into_values()
        .map(|(name, list)| {
            let matches = list.len() as u32;
            let wins = list.iter().filter(|e| e.win == Some(true)).count() as u32;
            let losses = list.iter().filter(|e| e.win == Some(false)).count() as u32;
            let kills: u32 = list.iter().map(|e| e.kills).sum();
            let deaths: u32 = list.iter().map(|e| e.deaths).sum();
            let score: u64 = list.iter().map(|e| e.total_score as u64).sum();
            let m = matches.max(1) as f32;
            let avg_of = |f: fn(&StatEntry) -> u32| list.iter().map(|e| f(e) as f64).sum::<f64>() as f32 / m;
            let diffs: Vec<i32> = list.iter().filter_map(|e| ticket_diff_of(e)).collect();
            let impact: f32 = list.iter().map(|e| estimate_ticket_impact(e)).sum();
            Breakdown {
                name,
                matches,
                wins,
                losses,
                win_rate: (wins + losses > 0).then(|| wins as f32 / (wins + losses) as f32),
                kills,
                deaths,
                avg_kd: ratio(kills, deaths),
                avg_score: score as f32 / m,
                avg_ticket_diff: (!diffs.is_empty())
                    .then(|| diffs.iter().map(|&d| d as f64).sum::<f64>() as f32 / diffs.len() as f32),
                avg_obj_score: avg_of(|e| e.objective_score),
                avg_team_score: avg_of(|e| e.teamwork_score),
                avg_attack_score: avg_of(|e| e.combat_score),
                avg_ticket_impact: impact / m,
            }
        })
        .collect();
    out.sort_by(|a, b| b.matches.cmp(&a.matches).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Results per map (see `map_name`), most played first.
pub fn breakdown_by_map(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, |e| map_name(&e.layer))
}

/// Results per game mode (see `game_mode_name`), most played first.
pub fn breakdown_by_gamemode(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, game_mode_name)
}

/// Results per faction matchup (see `matchup_name`), most played first.
pub fn breakdown_by_matchup(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, matchup_name)
}

/// Results per play mode (`"Attack"`, `"Defense"`, `"Armor"`, etc.), most played first.
pub fn breakdown_by_play_mode(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, |e| {
        let m = e.play_mode.trim();
        if m.is_empty() { "Unknown".into() } else { m.to_string() }
    })
}

/// A match result on the recent form strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormOutcome {
    Win,
    Loss,
    Unknown,
}

impl FormOutcome {
    pub fn of(win: Option<bool>) -> Self {
        match win {
            Some(true) => FormOutcome::Win,
            Some(false) => FormOutcome::Loss,
            None => FormOutcome::Unknown,
        }
    }

    /// `"W"`, `"L"`, or `"-"`.
    pub fn letter(self) -> &'static str {
        match self {
            FormOutcome::Win => "W",
            FormOutcome::Loss => "L",
            FormOutcome::Unknown => "-",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FormOutcome::Win => "Win",
            FormOutcome::Loss => "Loss",
            FormOutcome::Unknown => "No result",
        }
    }
}

/// One match on the recent form strip.
#[derive(Debug, Clone, PartialEq)]
pub struct FormPoint {
    pub id: String,
    pub played_at: String,
    pub ext_match_id: String,
    pub outcome: FormOutcome,
    pub map: String,
    pub layer: String,
    pub kit: String,
    pub kills: u32,
    pub deaths: u32,
    pub ticket_diff: Option<i32>,
    /// Estimated ticket impact (see `estimate_ticket_impact`).
    pub ticket_impact: f32,
}

/// The latest `n` matches, oldest first, for the form strip.
pub fn last_n_form(entries: &[StatEntry], n: usize) -> Vec<FormPoint> {
    let list = chronological(entries);
    let start = list.len().saturating_sub(n);
    list[start..]
        .iter()
        .map(|e| FormPoint {
            id: e.id.clone(),
            played_at: e.played_at.clone(),
            ext_match_id: e.ext_match_id.clone(),
            outcome: FormOutcome::of(e.win),
            map: map_name(&e.layer),
            layer: e.layer.clone(),
            kit: e.kit.label().to_string(),
            kills: e.kills,
            deaths: e.deaths,
            ticket_diff: ticket_diff_of(e),
            ticket_impact: estimate_ticket_impact(e),
        })
        .collect()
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

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn sample_fixture() -> Vec<StatEntry> {
        let mk = |id: &str,
                  date: &str,
                  layer: &str,
                  gamemode: &str,
                  ours: &str,
                  theirs: &str,
                  win: Option<bool>,
                  kit: KitRole,
                  kills: u32,
                  deaths: u32,
                  revives: u32,
                  mbt: u32,
                  ifv: u32,
                  score: u32| StatEntry {
            id: id.into(),
            ext_match_id: id.into(),
            played_at: date.into(),
            layer: layer.into(),
            gamemode: gamemode.into(),
            friendly_faction: ours.into(),
            enemy_faction: theirs.into(),
            matchup: if ours.is_empty() && theirs.is_empty() {
                String::new()
            } else {
                format!("{ours} vs {theirs}")
            },
            win,
            kit,
            kills,
            deaths,
            revives,
            mbt,
            ifv,
            objective_score: score / 4,
            teamwork_score: score / 4,
            combat_score: score / 2,
            total_score: score,
            ..Default::default()
        };
        vec![
            mk("#001", "2026-12-01", "Gorodok_RAAS_v1", "RAAS", "USA", "RGF", Some(true), KitRole::Medic, 2, 4, 10, 0, 0, 1200),
            mk("#002", "2026-12-02", "Yehorivka_Invasion_v1", "", "RGF", "USA", Some(true), KitRole::HeavyAntiTank, 8, 2, 0, 1, 1, 1400),
            mk("#003", "12/3/2026", "Gorodok RAAS v2", "", "USA", "RGF", Some(false), KitRole::Rifleman, 6, 3, 1, 0, 0, 900),
            mk("#004", "2026-12-04", "Narva_AAS_v1", "AAS", "USA", "MEA", Some(false), KitRole::Rifleman, 4, 0, 2, 0, 0, 700),
            StatEntry {
                id: "#005".into(),
                ext_match_id: "#005".into(),
                played_at: "2026-12-05".into(),
                layer: "Narva (AAS)".into(),
                matchup: "USA vs MEA".into(),
                win: Some(true),
                kit: KitRole::LightAntiTank,
                kills: 3,
                deaths: 3,
                mbt: 0,
                ifv: 1,
                objective_score: 150,
                teamwork_score: 150,
                combat_score: 300,
                total_score: 600,
                ..Default::default()
            },
            mk("#006", "2026-12-06", "Gorodok_RAAS_v1", "", "USA", "RGF", None, KitRole::Rifleman, 5, 5, 0, 0, 0, 800),
        ]
    }

    #[test]
    fn ticket_impact_adds_kills_revives_and_vehicles_and_subtracts_deaths() {
        // 7 kills - 3 deaths + 4 revives + 2 MBT (30) + 1 IFV (10) + 3 others (15) = 63.
        let e = StatEntry { kills: 7, deaths: 3, revives: 4, mbt: 2, ifv: 1, other_vehicles: 3, ..Default::default() };
        assert!(close(estimate_ticket_impact(&e), 63.0));
        // Downs and scores don't count; a rough match goes negative.
        let e = StatEntry { kills: 1, deaths: 9, downs: 12, total_score: 900, ..Default::default() };
        assert!(close(estimate_ticket_impact(&e), -8.0));
        assert!(close(estimate_ticket_impact(&StatEntry::default()), 0.0));

        let rows = sample_fixture();
        // #001 2-4+10 = 8, #002 8-2+15+10 = 31, #003 6-3+1 = 4, #004 4-0+2 = 6, #005 3-3+10 = 10, #006 5-5 = 0.
        for (id, want) in [("#001", 8.0), ("#002", 31.0), ("#003", 4.0), ("#004", 6.0), ("#005", 10.0), ("#006", 0.0)] {
            let entry = rows.iter().find(|r| r.ext_match_id == id).unwrap();
            assert!(close(estimate_ticket_impact(entry), want), "{id}");
        }

        // Rifleman is #003, #004, #006 -> (4 + 6 + 0) / 3.
        let kits = compute_kit_summaries(&rows);
        let rif = kits.iter().find(|k| k.kit == KitRole::Rifleman).unwrap();
        assert!(close(rif.avg_ticket_impact, 10.0 / 3.0));
        let maps = breakdown_by_map(&rows);
        assert_eq!(maps[0].name, "Gorodok");
        assert!(close(maps[0].avg_ticket_impact, 4.0));
    }

    #[test]
    fn game_mode_and_map_names_normalize_variants() {
        assert_eq!(map_name("Gorodok_RAAS_v1"), "Gorodok");
        assert_eq!(map_name("Gorodok RAAS v2"), "Gorodok");
        assert_eq!(map_name("Narva (AAS)"), "Narva");
        assert_eq!(map_name(""), "Unknown");

        let gm = |gamemode: &str, layer: &str| {
            game_mode_name(&StatEntry { gamemode: gamemode.into(), layer: layer.into(), ..Default::default() })
        };
        assert_eq!(gm("raas", "Gorodok_AAS_v1"), "RAAS");
        assert_eq!(gm(" Invasion ", ""), "Invasion");
        assert_eq!(gm("TC", ""), "Territory Control");
        assert_eq!(gm("", "Gorodok_RAAS_v1"), "RAAS");
        assert_eq!(gm("", "Fool's Road (Invasion)"), "Invasion");
        assert_eq!(gm("", "Manicouagan"), "Unknown");
    }

    #[test]
    fn breakdowns_group_by_gamemode_matchup_and_play_mode() {
        let mut rows = sample_fixture();
        rows[0].ticket_diff = Some(120);
        rows[2].friendly_tickets = Some(0);
        rows[2].enemy_tickets = Some(150);

        let modes = breakdown_by_gamemode(&rows);
        assert_eq!(modes.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["RAAS", "AAS", "Invasion"]);
        let raas = &modes[0];
        assert_eq!((raas.matches, raas.wins, raas.losses, raas.kills, raas.deaths), (3, 1, 1, 13, 12));
        assert!(close(raas.win_rate.unwrap(), 0.5));
        assert!(close(raas.avg_kd, 13.0 / 12.0));
        assert!(close(raas.avg_ticket_diff.unwrap(), -15.0));
        assert!(close(raas.avg_obj_score, 725.0 / 3.0));
        assert!(close(raas.avg_team_score, 725.0 / 3.0));
        assert!(close(raas.avg_attack_score, 1450.0 / 3.0));
        assert!(close(raas.avg_ticket_impact, 4.0));

        let matchups = breakdown_by_matchup(&rows);
        assert_eq!(
            matchups.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["USA vs RGF", "USA vs MEA", "RGF vs USA"]
        );
        assert_eq!(matchups[1].matches, 2);

        let pm = |mode: &str, kills: u32, deaths: u32, win: Option<bool>| StatEntry {
            play_mode: mode.into(),
            kills,
            deaths,
            win,
            ..Default::default()
        };
        let pms = breakdown_by_play_mode(&[
            pm("Attack", 6, 2, Some(true)),
            pm(" attack ", 2, 2, Some(false)),
            pm("Armor", 1, 0, None),
            pm("", 3, 1, Some(true)),
        ]);
        assert_eq!(pms.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["Attack", "Armor", "Unknown"]);
        assert_eq!((pms[0].matches, pms[0].wins, pms[0].losses), (2, 1, 1));
    }

    #[test]
    fn last_n_form_orders_chronologically_and_slices_tail() {
        let rows = sample_fixture();
        let f = last_n_form(&rows, 3);
        assert_eq!(f.iter().map(|p| p.ext_match_id.as_str()).collect::<Vec<_>>(), ["#004", "#005", "#006"]);
        assert_eq!(f.iter().map(|p| p.outcome).collect::<Vec<_>>(), [FormOutcome::Loss, FormOutcome::Win, FormOutcome::Unknown]);
        assert_eq!(f[0].map, "Narva");
        assert_eq!(f[1].kit, "Light Anti-Tank");

        let all = last_n_form(&rows, 10);
        assert_eq!(all.iter().map(|p| p.outcome.letter()).collect::<String>(), "WWLLW-");
        assert!(last_n_form(&[], 10).is_empty());
    }

    #[test]
    fn from_live_match_and_utc_date_work() {
        let e = StatEntry::from_live_match(" NPF1 ", "Gorodok_RAAS_v1", "RAAS", " USA ", "RGF", Some(true));
        assert_eq!(e.server, "NPF1");
        assert_eq!(e.layer, "Gorodok_RAAS_v1");
        assert_eq!(e.gamemode, "RAAS");
        assert_eq!(e.matchup, "USA vs RGF");
        assert_eq!(e.win, Some(true));
        assert_eq!(e.source, StatSource::Manual);
        assert!(e.id.is_empty() && e.played_at.is_empty());

        let missing = StatEntry::from_live_match("", "Narva_AAS_v1", "", "", "MEA", None);
        assert_eq!(missing.matchup, "vs MEA");
        assert_eq!(missing.win, None);

        // 2026-12-25T00:00:00Z = 20812 days * 86_400_000 ms
        assert_eq!(utc_date_from_ms(20_812 * 86_400_000), "2026-12-25");
    }
}
