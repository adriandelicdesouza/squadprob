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

    pub fn short_label(&self) -> &str {
        match self {
            KitRole::Rifleman => "Rifleman",
            KitRole::SquadLeader => "SL",
            KitRole::Medic => "Medic",
            KitRole::AutomaticRifleman => "AR",
            KitRole::MachineGunner => "MG",
            KitRole::Grenadier => "Grenadier",
            KitRole::LightAntiTank => "LAT",
            KitRole::HeavyAntiTank => "HAT",
            KitRole::Marksman => "Marksman",
            KitRole::Sniper => "Sniper",
            KitRole::CombatEngineer => "Engineer",
            KitRole::Sapper => "Sapper",
            KitRole::Crewman => "Crewman",
            KitRole::Driver => "Driver",
            KitRole::Gunner => "Gunner",
            KitRole::Pilot => "Pilot",
            KitRole::Commander => "CMD",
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

    /// MBT, IFV and other vehicle kills together.
    pub fn vehicle_kills(&self) -> u32 {
        self.mbt + self.ifv + self.other_vehicles
    }

    /// A Manual entry pre-filled from a match that just ended in Live mode, for the Stat Tracker
    /// review modal. Blank sides are left out of the matchup the way the spreadsheet importer does
    /// it. The date, match ID, kit and scoreboard numbers are left for the player to fill in.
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

// Estimated ticket values. These are the commonly quoted Squad ticket costs: an infantry respawn
// costs its team 1 ticket, and a destroyed vehicle costs its team the vehicle's ticket value,
// about 15 for a main battle tank, 10 for an IFV and 5 for lighter vehicles. Real values vary by
// vehicle and layer, and these were not checked against a source here, so treat them as a guess
// and the result as an estimate.
/// Estimated enemy tickets lost per infantry kill.
pub const TICKETS_PER_KILL: f32 = 1.0;
/// Estimated friendly tickets lost per death.
pub const TICKETS_PER_DEATH: f32 = 1.0;
/// Estimated friendly tickets saved per revive (the downed player didn't respawn).
pub const TICKETS_PER_REVIVE: f32 = 1.0;
/// Estimated enemy tickets lost per main battle tank destroyed.
pub const TICKETS_PER_MBT: f32 = 15.0;
/// Estimated enemy tickets lost per IFV destroyed.
pub const TICKETS_PER_IFV: f32 = 10.0;
/// Estimated enemy tickets lost per other vehicle destroyed.
pub const TICKETS_PER_OTHER_VEHICLE: f32 = 5.0;

/// Estimated net tickets one match swung toward our side: enemy tickets from kills and vehicle
/// kills, plus friendly tickets saved by revives, minus friendly tickets lost to our deaths. An
/// estimate only: not every kill costs a ticket, and vehicle values vary (see the constants above).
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
                avg_ticket_impact: impact / m,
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
    let mut streak = 0u32;
    let mut best_streak = 0u32;
    for e in chronological(entries) {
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
    // Our own CSV export names it; the tracker layout puts it two columns after "Tickets".
    let c_enemy_tickets = col(&["enemy tickets"], &[]).or(c_tickets.map(|i| i + 2));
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
        let enemy_tickets = parse_i32_opt(&row, c_enemy_tickets);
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

// Analytics: trends, map and faction breakdowns, records, and export.

/// Kills over deaths, counting zero deaths as one, as `StatEntry::kd` does.
fn ratio(kills: u32, deaths: u32) -> f32 {
    if deaths == 0 {
        kills as f32
    } else {
        kills as f32 / deaths as f32
    }
}

/// Calendar date of a `played_at` string as (year, month, day). Reads ISO dates ("2026-12-24",
/// optionally followed by a time) and US spreadsheet dates ("5/29/2025" or "5/29/25").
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
/// readable date go last.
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

/// The entries oldest first (see `chrono_cmp`).
pub fn chronological(entries: &[StatEntry]) -> Vec<&StatEntry> {
    let mut list: Vec<&StatEntry> = entries.iter().collect();
    list.sort_by(|a, b| chrono_cmp(a, b));
    list
}

/// The map of a layer name: "Gorodok_RAAS_v1", "Gorodok RAAS v1" and "Gorodok (RAAS)" are all
/// "Gorodok". Falls back to the whole layer name, or "Unknown" when it is empty.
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

/// Our faction in a match: `friendly_faction`, else the left side of the matchup, else "Unknown".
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

/// One match on the K/D trend line, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct KdPoint {
    pub id: String,
    pub played_at: String,
    pub ext_match_id: String,
    pub layer: String,
    pub kit: String,
    pub win: Option<bool>,
    pub kills: u32,
    pub deaths: u32,
    /// This match's K/D.
    pub kd: f32,
    /// Kills over deaths across this match and the ones before it, up to the window size.
    pub rolling_kd: f32,
}

/// Each match's K/D in play order, with a rolling K/D over the last `window` matches (at least 1).
/// The rolling value sums kills and deaths across the window, so one deathless match doesn't spike it.
pub fn rolling_kd_series(entries: &[StatEntry], window: usize) -> Vec<KdPoint> {
    let window = window.max(1);
    let list = chronological(entries);
    list.iter()
        .enumerate()
        .map(|(i, e)| {
            let start = (i + 1).saturating_sub(window);
            let (k, d) = list[start..=i].iter().fold((0u32, 0u32), |(k, d), x| (k + x.kills, d + x.deaths));
            KdPoint {
                id: e.id.clone(),
                played_at: e.played_at.clone(),
                ext_match_id: e.ext_match_id.clone(),
                layer: e.layer.clone(),
                kit: e.kit.label().to_string(),
                win: e.win,
                kills: e.kills,
                deaths: e.deaths,
                kd: e.kd(),
                rolling_kd: ratio(k, d),
            }
        })
        .collect()
}

/// One match's kills, deaths, revives, vehicle kills and score, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct ImpactPoint {
    pub id: String,
    pub played_at: String,
    pub ext_match_id: String,
    pub layer: String,
    pub kit: String,
    pub kills: u32,
    pub deaths: u32,
    pub revives: u32,
    pub vehicle_kills: u32,
    pub score: u32,
}

/// Per-match impact in play order, for the kills and revives chart.
pub fn rolling_impact_series(entries: &[StatEntry]) -> Vec<ImpactPoint> {
    chronological(entries)
        .into_iter()
        .map(|e| ImpactPoint {
            id: e.id.clone(),
            played_at: e.played_at.clone(),
            ext_match_id: e.ext_match_id.clone(),
            layer: e.layer.clone(),
            kit: e.kit.label().to_string(),
            kills: e.kills,
            deaths: e.deaths,
            revives: e.revives,
            vehicle_kills: e.vehicle_kills(),
            score: e.total_score,
        })
        .collect()
}

/// Results for one map, faction, game mode, matchup or play mode.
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
    /// Average ticket difference over the matches that have one (see `ticket_diff_of`); `None`
    /// when none does.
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

/// A match's ticket difference: the logged one, else our tickets minus theirs when both are known.
pub fn ticket_diff_of(e: &StatEntry) -> Option<i32> {
    e.ticket_diff.or(match (e.friendly_tickets, e.enemy_tickets) {
        (Some(f), Some(t)) => Some(f - t),
        _ => None,
    })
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

/// Results per faction we played (see `friendly_side`), most played first.
pub fn breakdown_by_faction(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, friendly_side)
}

/// Results per game mode (see `game_mode_name`), most played first.
pub fn breakdown_by_gamemode(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, game_mode_name)
}

/// Results per faction matchup (see `matchup_name`), most played first.
pub fn breakdown_by_matchup(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, matchup_name)
}

/// Results per play mode ("Attack", "Defense", "Armor" and so on), most played first. Matches
/// without one are "Unknown".
pub fn breakdown_by_play_mode(entries: &[StatEntry]) -> Vec<Breakdown> {
    breakdown_by(entries, |e| {
        let m = e.play_mode.trim();
        if m.is_empty() { "Unknown".into() } else { m.to_string() }
    })
}

/// The usual name of a game mode word or abbreviation, e.g. "raas" is "RAAS" and "inv" is
/// "Invasion". `None` when the word isn't a game mode.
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

/// A match's game mode: the logged `gamemode` (with common names tidied, so "raas" and "RAAS"
/// group), else the mode word in the layer name ("Gorodok_RAAS_v1", "Fool's Road (Invasion)"),
/// else "Unknown".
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

/// The enemy faction in a match: `enemy_faction`, else the right side of the matchup, else
/// "Unknown".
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

/// "USA vs RGF" from the factions or the matchup, with "Unknown" for a missing side, or just
/// "Unknown" when neither side is known.
pub fn matchup_name(e: &StatEntry) -> String {
    let (ours, theirs) = (friendly_side(e), enemy_side(e));
    if ours == "Unknown" && theirs == "Unknown" {
        "Unknown".into()
    } else {
        format!("{ours} vs {theirs}")
    }
}

/// A match result on the form strip.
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

    /// "W", "L" or "-".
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
    /// The map (see `map_name`).
    pub map: String,
    pub layer: String,
    pub kit: String,
    pub kills: u32,
    pub deaths: u32,
    pub ticket_diff: Option<i32>,
    /// Estimated ticket impact (see `estimate_ticket_impact`).
    pub ticket_impact: f32,
}

/// The latest `n` matches, oldest first, for the form strip (fewer when fewer are logged).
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

/// The match that holds a personal record.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordMatch {
    pub value: u32,
    pub id: String,
    pub played_at: String,
    pub ext_match_id: String,
    pub layer: String,
    pub kit: String,
}

impl RecordMatch {
    fn of(e: &StatEntry, value: u32) -> Self {
        Self {
            value,
            id: e.id.clone(),
            played_at: e.played_at.clone(),
            ext_match_id: e.ext_match_id.clone(),
            layer: e.layer.clone(),
            kit: e.kit.label().to_string(),
        }
    }

    /// "Gorodok, 2026-12-20, #030, Medic", skipping what is blank.
    pub fn detail(&self) -> String {
        let map = if self.layer.trim().is_empty() { String::new() } else { map_name(&self.layer) };
        [map.as_str(), self.played_at.trim(), self.ext_match_id.trim(), self.kit.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Streaks {
    /// Wins in a row up to the latest decided match.
    pub current_win_streak: u32,
    pub best_win_streak: u32,
    pub best_kills: Option<RecordMatch>,
    pub best_revives: Option<RecordMatch>,
    pub best_vehicle_kills: Option<RecordMatch>,
}

/// Win streaks in play order and single-match records. Matches without a result neither extend nor
/// break a streak. A record is the first match to reach the highest value, and `None` while it is 0.
pub fn compute_streaks(entries: &[StatEntry]) -> Streaks {
    let list = chronological(entries);
    let (mut current, mut best) = (0u32, 0u32);
    for e in &list {
        match e.win {
            Some(true) => {
                current += 1;
                best = best.max(current);
            }
            Some(false) => current = 0,
            None => {}
        }
    }
    let record = |value: fn(&StatEntry) -> u32| -> Option<RecordMatch> {
        let mut top: Option<(&StatEntry, u32)> = None;
        for e in &list {
            let v = value(e);
            if v > 0 && top.is_none_or(|(_, t)| v > t) {
                top = Some((e, v));
            }
        }
        top.map(|(e, v)| RecordMatch::of(e, v))
    };
    Streaks {
        current_win_streak: current,
        best_win_streak: best,
        best_kills: record(|e| e.kills),
        best_revives: record(|e| e.revives),
        best_vehicle_kills: record(StatEntry::vehicle_kills),
    }
}

fn win_rate_text(rate: Option<f32>) -> String {
    rate.map_or_else(|| "-".into(), |r| format!("{:.0}%", r * 100.0))
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|")
}

/// A Markdown career summary for pasting into Discord, a forum or notes: totals, records, kits,
/// maps and factions.
pub fn format_career_markdown(entries: &[StatEntry]) -> String {
    use std::fmt::Write;
    let mut s = String::from("# Squad Prob career summary\n\n");
    if entries.is_empty() {
        s.push_str("No matches logged yet.\n");
        return s;
    }
    let c = compute_career_summary(entries);
    let wins = entries.iter().filter(|e| e.win == Some(true)).count() as u32;
    let losses = entries.iter().filter(|e| e.win == Some(false)).count() as u32;
    let rate = (wins + losses > 0).then(|| wins as f32 / (wins + losses) as f32);
    let _ = writeln!(s, "| Matches | Wins | Losses | Win rate | Kills | Deaths | K/D | Revives | Avg score |");
    let _ = writeln!(s, "|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    let _ = writeln!(
        s,
        "| {} | {wins} | {losses} | {} | {} | {} | {:.2} | {} | {:.0} |",
        c.matches,
        win_rate_text(rate),
        c.kills,
        c.deaths,
        c.kd,
        c.revives,
        c.total_score as f32 / c.matches.max(1) as f32
    );

    let st = compute_streaks(entries);
    s.push_str("\n## Records\n\n");
    let _ = writeln!(s, "- Current win streak: {}", st.current_win_streak);
    let _ = writeln!(s, "- Best win streak: {}", st.best_win_streak);
    for (label, rec) in [
        ("Most kills", &st.best_kills),
        ("Most revives", &st.best_revives),
        ("Most vehicle kills", &st.best_vehicle_kills),
    ] {
        match rec {
            Some(r) => {
                let detail = r.detail();
                if detail.is_empty() {
                    let _ = writeln!(s, "- {label}: {}", r.value);
                } else {
                    let _ = writeln!(s, "- {label}: {} ({detail})", r.value);
                }
            }
            None => {
                let _ = writeln!(s, "- {label}: none yet");
            }
        }
    }

    s.push_str("\n## Kits\n\n| Kit | Rank | Matches | K/D | Avg kills | Avg revives | Avg score |\n|---|---|---:|---:|---:|---:|---:|\n");
    for k in compute_kit_summaries(entries) {
        let _ = writeln!(
            s,
            "| {} | {} | {} | {:.2} | {:.1} | {:.1} | {:.0} |",
            md_cell(k.kit.label()),
            k.tier.label(),
            k.matches,
            k.kd,
            k.avg_kills,
            k.avg_revives,
            k.avg_score
        );
    }
    for (title, first, rows) in [
        ("Maps", "Map", breakdown_by_map(entries)),
        ("Factions", "Faction", breakdown_by_faction(entries)),
    ] {
        let _ = write!(
            s,
            "\n## {title}\n\n| {first} | Matches | W-L | Win rate | K/D | Avg score |\n|---|---:|---:|---:|---:|---:|\n"
        );
        for b in rows {
            let _ = writeln!(
                s,
                "| {} | {} | {}-{} | {} | {:.2} | {:.0} |",
                md_cell(&b.name),
                b.matches,
                b.wins,
                b.losses,
                win_rate_text(b.win_rate),
                b.avg_kd,
                b.avg_score
            );
        }
    }
    s
}

/// Column headers of `export_stats_csv`. `parse_delimited_stats` reads them all back.
pub const EXPORT_CSV_HEADERS: [&str; 30] = [
    "Date", "Match ID", "Rating", "Server", "Layer", "Gamemode", "Friendly Faction", "Enemy Faction", "Matchup",
    "Tickets", "Enemy Tickets", "Ticket Diff", "W/L", "Kit", "Squad", "Mode", "Point", "Kills", "Downs", "Deaths",
    "Revives", "MBT", "IFV", "Other Vehicles", "Combat", "Teamwork", "Objective", "Total Score", "Tix", "Notes",
];

fn csv_field(s: &str) -> String {
    let s = s.replace(['\r', '\n'], " ");
    if s.contains([',', '"']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn opt_text<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

/// Every entry as CSV, oldest first. Importing the file again (`parse_delimited_stats`) gives the
/// same entries and IDs, so matches already logged are skipped. The importer rebuilds the matchup
/// from the two factions when either is set, so an entry whose matchup disagrees with them, or
/// whose layer lacks its game mode, comes back with a new ID.
pub fn export_stats_csv(entries: &[StatEntry]) -> String {
    let mut s = EXPORT_CSV_HEADERS.join(",");
    s.push('\n');
    for e in chronological(entries) {
        let wl = match e.win {
            Some(true) => "W",
            Some(false) => "L",
            None => "",
        };
        let row = [
            csv_field(&e.played_at),
            csv_field(&e.ext_match_id),
            opt_text(e.rating),
            csv_field(&e.server),
            csv_field(&e.layer),
            csv_field(&e.gamemode),
            csv_field(&e.friendly_faction),
            csv_field(&e.enemy_faction),
            csv_field(&e.matchup),
            opt_text(e.friendly_tickets),
            opt_text(e.enemy_tickets),
            opt_text(e.ticket_diff),
            wl.to_string(),
            csv_field(e.kit.label()),
            opt_text(e.squad_num),
            csv_field(&e.play_mode),
            csv_field(&e.point),
            e.kills.to_string(),
            e.downs.to_string(),
            e.deaths.to_string(),
            e.revives.to_string(),
            e.mbt.to_string(),
            e.ifv.to_string(),
            e.other_vehicles.to_string(),
            e.combat_score.to_string(),
            e.teamwork_score.to_string(),
            e.objective_score.to_string(),
            e.total_score.to_string(),
            e.tix.to_string(),
            csv_field(&e.notes),
        ];
        s.push_str(&row.join(","));
        s.push('\n');
    }
    s
}

/// UTC "YYYY-MM-DD-HHMM" for export file names.
pub fn export_file_stamp(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let mins = ms.rem_euclid(86_400_000) / 60_000;
    // Civil date from days since 1970-01-01 (Howard Hinnant's days_from_civil, inverted).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}-{:02}{:02}", mins / 60, mins % 60)
}

/// Minimum logged matches in a narrower scope before falling back to enemy-only or map-only stats.
pub const ADVISOR_MIN_SCOPE_MATCHES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvisorScope {
    /// Logged matches on this map against this enemy faction.
    MapAndEnemy,
    /// Fallback: logged matches against this enemy faction across all maps.
    EnemyOnly,
    /// Fallback: logged matches on this map across all enemy factions.
    MapOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitSuggestion {
    pub kit: KitRole,
    pub matches: u32,
    pub wins: u32,
    pub losses: u32,
    /// Wins over decided matches; `None` when none has a result.
    pub win_rate: Option<f32>,
    /// Average estimated net tickets swung per match (see `estimate_ticket_impact`).
    pub avg_ticket_impact: f32,
    pub avg_kd: f32,
    /// Composite ranking score used to order suggestions (higher is stronger).
    pub score: f32,
    /// True when the enemy unit fields heavy armor earlier and this kit counters armor
    /// (`HeavyAntiTank` or `CombatEngineer`).
    pub anti_armor_fit: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitAdvice {
    /// Scope used for `kits`, or `None` when no matches fit the map or enemy faction.
    pub scope: Option<AdvisorScope>,
    pub scope_matches: usize,
    pub map_label: String,
    pub enemy_label: String,
    /// Ranked kits, highest-impact first.
    pub kits: Vec<KitSuggestion>,
    /// Earliest window `(from_min, to_min)` where the enemy unit fields heavy armor before ours.
    pub early_enemy_armor: Option<(f32, f32)>,
}

impl KitAdvice {
    /// Compact 1-line summary in plain English for the pre-match matchup strip.
    pub fn summary_line(&self) -> String {
        let mut parts = Vec::new();
        if !self.kits.is_empty() {
            let prefix = match self.scope {
                Some(AdvisorScope::MapAndEnemy) => format!("On {} vs {}", self.map_label, self.enemy_label),
                Some(AdvisorScope::EnemyOnly) => format!("Vs {} (all maps)", self.enemy_label),
                Some(AdvisorScope::MapOnly) => format!("On {} (all factions)", self.map_label),
                None => String::new(),
            };
            let top: Vec<String> = self
                .kits
                .iter()
                .take(2)
                .enumerate()
                .map(|(i, k)| {
                    let name = k.kit.short_label();
                    let impact = k.avg_ticket_impact.round() as i32;
                    match k.win_rate {
                        Some(wr) => {
                            let pct = (wr * 100.0).round() as i32;
                            if i == 0 && impact != 0 {
                                format!("{name} {pct}% W ({impact:+} ticket impact)")
                            } else {
                                format!("{name} {pct}% W")
                            }
                        }
                        None if impact != 0 => format!("{name} ({impact:+} ticket impact)"),
                        None => format!("{name} {:.1} K/D", k.avg_kd),
                    }
                })
                .collect();
            let kits_text = top.join(", ");
            if prefix.is_empty() {
                parts.push(kits_text);
            } else {
                parts.push(format!("{prefix}: {kits_text}"));
            }
        }
        if let Some((from, to)) = self.early_enemy_armor {
            parts.push(format!("Early enemy armor ({from:.0}-{to:.0} min): HAT or Combat Engineer"));
        }
        parts.join(" · ")
    }
}

/// Rank logged `KitRole` performance for `map_or_layer` against `enemy_faction`, falling back
/// to enemy-only or map-only stats when the specific sample has fewer than
/// `ADVISOR_MIN_SCOPE_MATCHES` matches, and flag anti-armor kits when `gap` shows the enemy
/// fielding heavy armor (MBT/IFV/MGS) first.
///
/// Returns `None` when no Stat Tracker matches are logged or no meaningful cue exists.
pub fn advise_kits(
    entries: &[StatEntry],
    map_or_layer: &str,
    enemy_faction: &str,
    gap: Option<&crate::vehicles::SpawnGap>,
) -> Option<KitAdvice> {
    if entries.is_empty() {
        return None;
    }
    let early_enemy_armor = gap
        .and_then(|g| g.windows.iter().find(|w| w.leader == 1))
        .map(|w| (w.from, w.to));
    let map_raw = map_or_layer.trim();
    let target_map = if map_raw.is_empty() { String::new() } else { map_name(map_raw) };
    let target_enemy = enemy_faction.trim();

    let mut both_hits = Vec::new();
    let mut enemy_hits = Vec::new();
    let mut map_hits = Vec::new();

    for e in entries {
        let is_map = !target_map.is_empty()
            && !e.layer.trim().is_empty()
            && map_name(&e.layer).eq_ignore_ascii_case(&target_map);
        let side = enemy_side(e);
        let is_enemy = !target_enemy.is_empty()
            && (!side.eq_ignore_ascii_case("Unknown") || target_enemy.eq_ignore_ascii_case("Unknown"))
            && side.eq_ignore_ascii_case(target_enemy);
        if is_map && is_enemy {
            both_hits.push(e);
        }
        if is_enemy {
            enemy_hits.push(e);
        }
        if is_map {
            map_hits.push(e);
        }
    }

    let (scope, chosen) = if both_hits.len() >= ADVISOR_MIN_SCOPE_MATCHES {
        (Some(AdvisorScope::MapAndEnemy), both_hits)
    } else if enemy_hits.len() >= ADVISOR_MIN_SCOPE_MATCHES {
        (Some(AdvisorScope::EnemyOnly), enemy_hits)
    } else if map_hits.len() >= ADVISOR_MIN_SCOPE_MATCHES {
        (Some(AdvisorScope::MapOnly), map_hits)
    } else if !both_hits.is_empty() {
        (Some(AdvisorScope::MapAndEnemy), both_hits)
    } else if !enemy_hits.is_empty() {
        (Some(AdvisorScope::EnemyOnly), enemy_hits)
    } else if !map_hits.is_empty() {
        (Some(AdvisorScope::MapOnly), map_hits)
    } else {
        (None, Vec::new())
    };

    if scope.is_none() && early_enemy_armor.is_none() {
        return None;
    }

    let scope_matches = chosen.len();
    let mut by_kit: BTreeMap<String, (KitRole, Vec<&StatEntry>)> = BTreeMap::new();
    for e in chosen {
        let key = e.kit.label().to_string();
        by_kit.entry(key).or_insert_with(|| (e.kit.clone(), Vec::new())).1.push(e);
    }

    let mut kits: Vec<KitSuggestion> = by_kit
        .into_values()
        .map(|(kit, list)| {
            let matches = list.len() as u32;
            let wins = list.iter().filter(|e| e.win == Some(true)).count() as u32;
            let losses = list.iter().filter(|e| e.win == Some(false)).count() as u32;
            let decided = wins + losses;
            let win_rate = (decided > 0).then(|| wins as f32 / decided as f32);
            let impact_sum: f32 = list.iter().map(|e| estimate_ticket_impact(e)).sum();
            let avg_ticket_impact = impact_sum / matches.max(1) as f32;
            let kills: u32 = list.iter().map(|e| e.kills).sum();
            let deaths: u32 = list.iter().map(|e| e.deaths).sum();
            let avg_kd = ratio(kills, deaths);
            // Smooth both win rate toward 0.5 and ticket impact toward 0 so 1-match flukes
            // don't outrank larger samples, without inverting negative impact scores.
            let smoothed_wr = (wins as f32 + 1.0) / (decided as f32 + 2.0);
            let smoothed_impact = impact_sum / (matches as f32 + 1.0);
            let score = (smoothed_wr - 0.5) * 20.0 + smoothed_impact;
            let anti_armor_fit = early_enemy_armor.is_some()
                && matches!(kit, KitRole::HeavyAntiTank | KitRole::CombatEngineer);
            KitSuggestion {
                kit,
                matches,
                wins,
                losses,
                win_rate,
                avg_ticket_impact,
                avg_kd,
                score,
                anti_armor_fit,
            }
        })
        .collect();

    kits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.matches.cmp(&a.matches))
            .then_with(|| a.kit.label().cmp(b.kit.label()))
    });

    Some(KitAdvice {
        scope,
        scope_matches,
        map_label: target_map,
        enemy_label: target_enemy.to_string(),
        kits,
        early_enemy_armor,
    })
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

    // Analytics fixture. Expected values in the tests below are worked out by hand from this table:
    //
    // id    date        layer                    side       kit       K  D  R   score  W/L  veh (mbt/ifv/o)
    // #001  12/1/2026   Gorodok RAAS v1          USA v RGF  Medic     2  4  10  1200   W    0/0/0
    // #002  2026-12-02  Fool's Road (Invasion)   RGF v USA  HAT       8  2  0   1400   W    1/1/0
    // #003  2026-12-03  Gorodok_RAAS_v1          USA v RGF  Rifleman  6  3  1   900    L    0/0/0
    // #004  2026-12-04  Narva_AAS_v1             USA v MEA  Rifleman  4  0  2   700    L    0/0/0
    // #005  2026-12-05  Narva AAS v1             "USA vs MEA" matchup only  LAT  3  3  0  600  W  0/1/2
    // #006  2026-12-06  Gorodok_RAAS_v1          USA v RGF  Rifleman  5  5  0   800    -    0/0/0
    #[allow(clippy::too_many_arguments)]
    fn fx(
        date: &str,
        id: &str,
        layer: &str,
        side: (&str, &str),
        kit: KitRole,
        krs: (u32, u32, u32),
        score: u32,
        win: Option<bool>,
        veh: (u32, u32, u32),
    ) -> StatEntry {
        let mut e = StatEntry {
            played_at: date.into(),
            ext_match_id: id.into(),
            layer: layer.into(),
            friendly_faction: side.0.into(),
            enemy_faction: side.1.into(),
            matchup: format!("{} vs {}", side.0, side.1),
            kit,
            kills: krs.0,
            deaths: krs.1,
            revives: krs.2,
            downs: krs.0 + 1,
            total_score: score,
            combat_score: score / 2,
            teamwork_score: score / 4,
            objective_score: score - score / 2 - score / 4,
            win,
            mbt: veh.0,
            ifv: veh.1,
            other_vehicles: veh.2,
            ..Default::default()
        };
        e.ensure_id();
        e
    }

    /// The fixture, deliberately out of play order (and with mixed date formats).
    fn fixture() -> Vec<StatEntry> {
        let usa_rgf = ("USA", "RGF");
        let mut e5 = fx("2026-12-05", "#005", "Narva AAS v1", ("", ""), KitRole::LightAntiTank, (3, 3, 0), 600, Some(true), (0, 1, 2));
        e5.matchup = "USA vs MEA".into();
        e5.id.clear();
        e5.ensure_id();
        vec![
            fx("2026-12-03", "#003", "Gorodok_RAAS_v1", usa_rgf, KitRole::Rifleman, (6, 3, 1), 900, Some(false), (0, 0, 0)),
            fx("2026-12-06", "#006", "Gorodok_RAAS_v1", usa_rgf, KitRole::Rifleman, (5, 5, 0), 800, None, (0, 0, 0)),
            fx("12/1/2026", "#001", "Gorodok RAAS v1", usa_rgf, KitRole::Medic, (2, 4, 10), 1200, Some(true), (0, 0, 0)),
            e5,
            fx("2026-12-02", "#002", "Fool's Road (Invasion)", ("RGF", "USA"), KitRole::HeavyAntiTank, (8, 2, 0), 1400, Some(true), (1, 1, 0)),
            fx("2026-12-04", "#004", "Narva_AAS_v1", ("USA", "MEA"), KitRole::Rifleman, (4, 0, 2), 700, Some(false), (0, 0, 0)),
        ]
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn parses_iso_and_spreadsheet_dates() {
        assert_eq!(parse_played_date("2026-12-24"), Some((2026, 12, 24)));
        assert_eq!(parse_played_date(" 2026-12-24 18:30 "), Some((2026, 12, 24)));
        assert_eq!(parse_played_date("2026-12-24T18:30:00Z"), Some((2026, 12, 24)));
        assert_eq!(parse_played_date("5/29/2025"), Some((2025, 5, 29)));
        assert_eq!(parse_played_date("5/3/25"), Some((2025, 5, 3)));
        assert_eq!(parse_played_date("13/1/2025"), None);
        assert_eq!(parse_played_date("yesterday"), None);
        assert_eq!(parse_played_date(""), None);
    }

    #[test]
    fn chronological_reads_dates_not_strings() {
        let rows = fixture();
        let ids: Vec<&str> = chronological(&rows).iter().map(|e| e.ext_match_id.as_str()).collect();
        // "12/1/2026" sorts after "2026-..." as text, but is the oldest match.
        assert_eq!(ids, ["#001", "#002", "#003", "#004", "#005", "#006"]);

        // Same day: spreadsheet match number decides; undated entries go last.
        let a = StatEntry { played_at: "2026-12-01".into(), ext_match_id: "#10".into(), ..Default::default() };
        let b = StatEntry { played_at: "2026-12-01".into(), ext_match_id: "#9".into(), ..Default::default() };
        let c = StatEntry { played_at: String::new(), ext_match_id: "#1".into(), ..Default::default() };
        let rows = vec![c, a, b];
        let ids: Vec<&str> = chronological(&rows).iter().map(|e| e.ext_match_id.as_str()).collect();
        assert_eq!(ids, ["#9", "#10", "#1"]);
    }

    #[test]
    fn rolling_kd_sums_kills_and_deaths_over_the_window() {
        let s = rolling_kd_series(&fixture(), 3);
        assert_eq!(s.len(), 6);
        let ids: Vec<&str> = s.iter().map(|p| p.ext_match_id.as_str()).collect();
        assert_eq!(ids, ["#001", "#002", "#003", "#004", "#005", "#006"]);
        // Per match: 2/4, 8/2, 6/3, 4/0 (zero deaths counts as kills), 3/3, 5/5.
        let kd: Vec<f32> = s.iter().map(|p| p.kd).collect();
        for (got, want) in kd.iter().zip([0.5, 4.0, 2.0, 4.0, 1.0, 1.0]) {
            assert!(close(*got, want), "{kd:?}");
        }
        // Window 3: 2/4, 10/6, 16/9, 18/5, 13/6, 12/8.
        let roll: Vec<f32> = s.iter().map(|p| p.rolling_kd).collect();
        for (got, want) in roll.iter().zip([0.5, 10.0 / 6.0, 16.0 / 9.0, 3.6, 13.0 / 6.0, 1.5]) {
            assert!(close(*got, want), "{roll:?}");
        }
        assert_eq!(s[1].kit, "Heavy Anti-Tank");
        assert_eq!(s[1].layer, "Fool's Road (Invasion)");
        assert_eq!(s[5].win, None);

        // Window 1 is the match K/D itself; window 0 is treated as 1.
        let one = rolling_kd_series(&fixture(), 0);
        assert!(one.iter().all(|p| close(p.kd, p.rolling_kd)));
        // A window wider than the history is the career K/D at each point: last = 28/17.
        let all = rolling_kd_series(&fixture(), 100);
        assert!(close(all[5].rolling_kd, 28.0 / 17.0));
        assert!(rolling_kd_series(&[], 5).is_empty());
    }

    #[test]
    fn impact_series_is_per_match_in_play_order() {
        let s = rolling_impact_series(&fixture());
        assert_eq!(s.iter().map(|p| p.kills).collect::<Vec<_>>(), [2, 8, 6, 4, 3, 5]);
        assert_eq!(s.iter().map(|p| p.deaths).collect::<Vec<_>>(), [4, 2, 3, 0, 3, 5]);
        assert_eq!(s.iter().map(|p| p.revives).collect::<Vec<_>>(), [10, 0, 1, 2, 0, 0]);
        assert_eq!(s.iter().map(|p| p.score).collect::<Vec<_>>(), [1200, 1400, 900, 700, 600, 800]);
        assert_eq!(s.iter().map(|p| p.vehicle_kills).collect::<Vec<_>>(), [0, 2, 0, 0, 3, 0]);
    }

    #[test]
    fn map_names_drop_mode_and_version() {
        assert_eq!(map_name("Gorodok_RAAS_v1"), "Gorodok");
        assert_eq!(map_name("Gorodok RAAS v1"), "Gorodok");
        assert_eq!(map_name("Fool's Road (Invasion)"), "Fool's Road");
        assert_eq!(map_name("Sanxian Islands RAAS v1"), "Sanxian Islands");
        assert_eq!(map_name("Al Basrah_Insurgency_v1"), "Al Basrah");
        assert_eq!(map_name("Manicouagan"), "Manicouagan");
        assert_eq!(map_name("RAAS v2"), "RAAS v2");
        assert_eq!(map_name("  "), "Unknown");
    }

    #[test]
    fn friendly_side_falls_back_to_matchup() {
        let mut e = StatEntry { matchup: "USMC vs. INS".into(), ..Default::default() };
        assert_eq!(friendly_side(&e), "USMC");
        e.matchup = "vs RGF".into();
        assert_eq!(friendly_side(&e), "Unknown");
        e.matchup = "CAF".into();
        assert_eq!(friendly_side(&e), "CAF");
        e.friendly_faction = "BAF".into();
        assert_eq!(friendly_side(&e), "BAF");
    }

    #[test]
    fn breakdown_by_map_groups_layers_of_one_map() {
        let b = breakdown_by_map(&fixture());
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Gorodok", "Narva", "Fool's Road"]);

        // Gorodok: #001 W, #003 L, #006 no result. Kills 2+6+5, deaths 4+3+5, score 2900/3.
        let g = &b[0];
        assert_eq!((g.matches, g.wins, g.losses, g.kills, g.deaths), (3, 1, 1, 13, 12));
        assert!(close(g.win_rate.unwrap(), 0.5));
        assert!(close(g.avg_kd, 13.0 / 12.0));
        assert!(close(g.avg_score, 2900.0 / 3.0));

        // Narva: #004 L, #005 W. Kills 4+3, deaths 0+3, score 1300/2.
        let n = &b[1];
        assert_eq!((n.matches, n.wins, n.losses, n.kills, n.deaths), (2, 1, 1, 7, 3));
        assert!(close(n.avg_kd, 7.0 / 3.0));
        assert!(close(n.avg_score, 650.0));

        let f = &b[2];
        assert_eq!((f.matches, f.wins, f.losses), (1, 1, 0));
        assert!(close(f.win_rate.unwrap(), 1.0));
        assert!(close(f.avg_kd, 4.0));

        // No decided match: no win rate.
        let undecided = breakdown_by_map(&[StatEntry { layer: "Mestia".into(), ..Default::default() }]);
        assert_eq!(undecided[0].win_rate, None);
    }

    #[test]
    fn breakdown_by_faction_uses_our_side() {
        let b = breakdown_by_faction(&fixture());
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["USA", "RGF"]);
        // USA: #001 W, #003 L, #004 L, #005 W (from the matchup), #006 no result.
        let usa = &b[0];
        assert_eq!((usa.matches, usa.wins, usa.losses, usa.kills, usa.deaths), (5, 2, 2, 20, 15));
        assert!(close(usa.win_rate.unwrap(), 0.5));
        assert!(close(usa.avg_kd, 20.0 / 15.0));
        assert!(close(usa.avg_score, 840.0));
        let rgf = &b[1];
        assert_eq!((rgf.matches, rgf.wins, rgf.kills, rgf.deaths), (1, 1, 8, 2));
        assert!(close(rgf.avg_score, 1400.0));
    }

    #[test]
    fn streaks_and_records() {
        let st = compute_streaks(&fixture());
        // Play order W W L L W -, and the undecided #006 doesn't break the last streak.
        assert_eq!(st.best_win_streak, 2);
        assert_eq!(st.current_win_streak, 1);
        let k = st.best_kills.unwrap();
        assert_eq!((k.value, k.ext_match_id.as_str()), (8, "#002"));
        assert_eq!(k.detail(), "Fool's Road, 2026-12-02, #002, Heavy Anti-Tank");
        let r = st.best_revives.unwrap();
        assert_eq!((r.value, r.ext_match_id.as_str()), (10, "#001"));
        let v = st.best_vehicle_kills.unwrap();
        assert_eq!((v.value, v.ext_match_id.as_str()), (3, "#005"));

        // A tie goes to the first match to reach it; nothing logged gives no records.
        let a = StatEntry { played_at: "2026-01-02".into(), ext_match_id: "#2".into(), kills: 7, ..Default::default() };
        let b = StatEntry { played_at: "2026-01-01".into(), ext_match_id: "#1".into(), kills: 7, ..Default::default() };
        let st = compute_streaks(&[a, b]);
        assert_eq!(st.best_kills.unwrap().ext_match_id, "#1");
        assert_eq!(st.best_revives, None);
        assert_eq!(st.best_win_streak, 0);
        assert_eq!(compute_streaks(&[]), Streaks::default());

        // A loss ends the current streak.
        let w = |d: &str, win| StatEntry { played_at: d.into(), win: Some(win), ..Default::default() };
        let st = compute_streaks(&[w("2026-01-01", true), w("2026-01-02", true), w("2026-01-03", true), w("2026-01-04", false)]);
        assert_eq!((st.best_win_streak, st.current_win_streak), (3, 0));
    }

    #[test]
    fn hot_streak_follows_chronological_order_for_us_dates() {
        let e = |d: &str, kills, deaths| StatEntry { played_at: d.into(), kills, deaths, ..Default::default() };
        // Lexicographic order would be 10/1, 11/1, 5/1 (bad), 9/1 and cap the streak at 2.
        let rows = [e("10/1/2025", 5, 1), e("5/1/2025", 0, 5), e("9/1/2025", 5, 1), e("11/1/2025", 5, 1)];
        let medals = compute_medals(&rows);
        assert!(medals.iter().find(|m| m.id == "hot_streak").unwrap().earned);
    }

    #[test]
    fn markdown_summary_has_totals_records_and_tables() {
        let md = format_career_markdown(&fixture());
        assert!(md.starts_with("# Squad Prob career summary\n"));
        // 6 matches, 3 W, 2 L (60%), kills 28, deaths 17 (1.65), revives 13, score 5600/6.
        assert!(md.contains("| 6 | 3 | 2 | 60% | 28 | 17 | 1.65 | 13 | 933 |"), "{md}");
        assert!(md.contains("- Current win streak: 1\n"));
        assert!(md.contains("- Best win streak: 2\n"));
        assert!(md.contains("- Most kills: 8 (Fool's Road, 2026-12-02, #002, Heavy Anti-Tank)\n"), "{md}");
        assert!(md.contains("- Most revives: 10 (Gorodok, 12/1/2026, #001, Medic)\n"), "{md}");
        assert!(md.contains("- Most vehicle kills: 3 (Narva, 2026-12-05, #005, Light Anti-Tank)\n"), "{md}");
        assert!(md.contains("## Kits\n"));
        // Rifleman: 3 matches, kills 15, deaths 8, revives 3, score 2400; 15 + 3/2 effective kills is Bronze.
        assert!(md.contains("| Rifleman | Bronze | 3 | 1.88 | 5.0 | 1.0 | 800 |"), "{md}");
        assert!(md.contains("| Gorodok | 3 | 1-1 | 50% | 1.08 | 967 |"), "{md}");
        assert!(md.contains("| USA | 5 | 2-2 | 50% | 1.33 | 840 |"), "{md}");
        assert!(md.contains("| RGF | 1 | 1-0 | 100% | 4.00 | 1400 |"), "{md}");

        // Pipes in names don't break the tables; an empty log says so.
        let odd = StatEntry { layer: "Odd|Map".into(), kills: 1, ..Default::default() };
        assert!(format_career_markdown(&[odd]).contains("| Odd\\|Map | 1 | 0-0 | - |"));
        assert_eq!(format_career_markdown(&[]), "# Squad Prob career summary\n\nNo matches logged yet.\n");
    }

    #[test]
    fn csv_export_round_trips_through_the_importer() {
        let mut rows = fixture();
        rows[0].rating = Some(4);
        rows[0].server = "NPF1".into();
        rows[0].friendly_tickets = Some(120);
        rows[0].enemy_tickets = Some(0);
        rows[0].ticket_diff = Some(120);
        rows[0].squad_num = Some(3);
        rows[0].play_mode = "Attack".into();
        rows[0].point = "1st".into();
        rows[0].tix = 12;
        rows[0].notes = "Held \"B\", then pushed,\nlost on C".into();
        rows[1].kit = KitRole::Other("Fireteam Lead".into());
        rows[1].id = rows[1].compute_id();

        let csv = export_stats_csv(&rows);
        let mut lines = csv.lines();
        assert_eq!(lines.next().unwrap(), EXPORT_CSV_HEADERS.join(","));
        // Oldest first; the note is quoted and kept on one line.
        assert!(lines.next().unwrap().starts_with("12/1/2026,#001,"));
        assert_eq!(csv.lines().count(), 7);
        assert!(csv.contains(",\"Held \"\"B\"\", then pushed, lost on C\"\n"));

        let back = parse_delimited_stats(&csv, 5).unwrap();
        assert_eq!(back.len(), 6);
        for orig in &rows {
            let got = back.iter().find(|b| b.id == orig.id).unwrap_or_else(|| panic!("lost {}", orig.ext_match_id));
            let mut want = orig.clone();
            want.notes = want.notes.replace('\n', " ");
            want.source = StatSource::Import;
            want.updated_ms = 5;
            assert_eq!(got, &want);
        }
        assert_eq!(export_stats_csv(&[]), format!("{}\n", EXPORT_CSV_HEADERS.join(",")));
    }

    #[test]
    fn tracker_layout_still_reads_enemy_tickets_two_columns_over() {
        let csv = "\
Date,Kit,K,Tickets,,,Enemy Faction
2026-12-01,Rifleman,3,150,vs.,40,RGF
";
        let rows = parse_delimited_stats(csv, 0).unwrap();
        assert_eq!((rows[0].friendly_tickets, rows[0].enemy_tickets), (Some(150), Some(40)));
    }

    #[test]
    fn ticket_impact_adds_kills_revives_and_vehicles_and_takes_deaths() {
        // 7 kills - 3 deaths + 4 revives + 2 MBT (30) + 1 IFV (10) + 3 others (15) = 63.
        let e = StatEntry { kills: 7, deaths: 3, revives: 4, mbt: 2, ifv: 1, other_vehicles: 3, ..Default::default() };
        assert!(close(estimate_ticket_impact(&e), 63.0));
        // Downs and scores don't count; a bad match goes negative.
        let e = StatEntry { kills: 1, deaths: 9, downs: 12, total_score: 900, ..Default::default() };
        assert!(close(estimate_ticket_impact(&e), -8.0));
        assert!(close(estimate_ticket_impact(&StatEntry::default()), 0.0));
        // Each vehicle class on its own.
        assert!(close(estimate_ticket_impact(&StatEntry { mbt: 1, ..Default::default() }), 15.0));
        assert!(close(estimate_ticket_impact(&StatEntry { ifv: 1, ..Default::default() }), 10.0));
        assert!(close(estimate_ticket_impact(&StatEntry { other_vehicles: 1, ..Default::default() }), 5.0));

        // Fixture, worked by hand: #001 2-4+10 = 8, #002 8-2+15+10 = 31, #003 6-3+1 = 4,
        // #004 4-0+2 = 6, #005 3-3+10+10 = 20, #006 5-5 = 0.
        let rows = fixture();
        let by_id = |id: &str| estimate_ticket_impact(rows.iter().find(|e| e.ext_match_id == id).unwrap());
        for (id, want) in [("#001", 8.0), ("#002", 31.0), ("#003", 4.0), ("#004", 6.0), ("#005", 20.0), ("#006", 0.0)] {
            assert!(close(by_id(id), want), "{id}");
        }

        // Kit average: Rifleman is #003, #004 and #006, (4 + 6 + 0) / 3.
        let kits = compute_kit_summaries(&rows);
        let rif = kits.iter().find(|k| k.kit == KitRole::Rifleman).unwrap();
        assert!(close(rif.avg_ticket_impact, 10.0 / 3.0));
        let hat = kits.iter().find(|k| k.kit == KitRole::HeavyAntiTank).unwrap();
        assert!(close(hat.avg_ticket_impact, 31.0));

        // Map average: Gorodok is #001, #003 and #006, (8 + 4 + 0) / 3.
        let maps = breakdown_by_map(&rows);
        assert!(close(maps[0].avg_ticket_impact, 4.0));
    }

    #[test]
    fn game_mode_comes_from_the_log_or_the_layer() {
        let gm = |gamemode: &str, layer: &str| {
            game_mode_name(&StatEntry { gamemode: gamemode.into(), layer: layer.into(), ..Default::default() })
        };
        assert_eq!(gm("raas", "Gorodok_AAS_v1"), "RAAS");
        assert_eq!(gm(" Invasion ", ""), "Invasion");
        assert_eq!(gm("TC", ""), "Territory Control");
        assert_eq!(gm("Gun Game", ""), "Gun Game");
        assert_eq!(gm("", "Gorodok_RAAS_v1"), "RAAS");
        assert_eq!(gm("", "Fool's Road (Invasion)"), "Invasion");
        assert_eq!(gm("", "Al Basrah_Insurgency_v1"), "Insurgency");
        assert_eq!(gm("", "Sumari Seed v1"), "Seed");
        assert_eq!(gm("", "Manicouagan"), "Unknown");
        assert_eq!(gm("", ""), "Unknown");
    }

    #[test]
    fn breakdown_by_gamemode_groups_layers_and_averages_scores() {
        let mut rows = fixture();
        // Ticket diffs on two RAAS matches: one logged, one from the two ticket counts.
        let i1 = rows.iter().position(|e| e.ext_match_id == "#001").unwrap();
        rows[i1].ticket_diff = Some(120);
        let i3 = rows.iter().position(|e| e.ext_match_id == "#003").unwrap();
        rows[i3].friendly_tickets = Some(0);
        rows[i3].enemy_tickets = Some(150);

        let b = breakdown_by_gamemode(&rows);
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["RAAS", "AAS", "Invasion"]);

        // RAAS: #001 W (1200), #003 L (900), #006 no result (800). OBJ and TEAM are a quarter of
        // each score (300 + 225 + 200), ATT half (600 + 450 + 400).
        let r = &b[0];
        assert_eq!((r.matches, r.wins, r.losses, r.kills, r.deaths), (3, 1, 1, 13, 12));
        assert!(close(r.win_rate.unwrap(), 0.5));
        assert!(close(r.avg_kd, 13.0 / 12.0));
        assert!(close(r.avg_obj_score, 725.0 / 3.0));
        assert!(close(r.avg_team_score, 725.0 / 3.0));
        assert!(close(r.avg_attack_score, 1450.0 / 3.0));
        assert!(close(r.avg_ticket_diff.unwrap(), (120.0 - 150.0) / 2.0));
        assert!(close(r.avg_ticket_impact, 4.0));

        // AAS: #004 L, #005 W; impact (6 + 20) / 2; no ticket diffs.
        let a = &b[1];
        assert_eq!((a.matches, a.wins, a.losses), (2, 1, 1));
        assert!(close(a.avg_ticket_impact, 13.0));
        assert_eq!(a.avg_ticket_diff, None);
        assert!(close(a.avg_attack_score, (350.0 + 300.0) / 2.0));

        let inv = &b[2];
        assert_eq!((inv.matches, inv.wins), (1, 1));
        assert!(close(inv.avg_ticket_impact, 31.0));
        assert!(breakdown_by_gamemode(&[]).is_empty());
    }

    #[test]
    fn enemy_side_and_matchup_names() {
        let mut e = StatEntry { matchup: "USMC vs. INS".into(), ..Default::default() };
        assert_eq!(enemy_side(&e), "INS");
        assert_eq!(matchup_name(&e), "USMC vs INS");
        e.matchup = "vs RGF".into();
        assert_eq!(enemy_side(&e), "RGF");
        assert_eq!(matchup_name(&e), "Unknown vs RGF");
        e.matchup = "CAF".into();
        assert_eq!(enemy_side(&e), "Unknown");
        assert_eq!(matchup_name(&e), "CAF vs Unknown");
        e.enemy_faction = "PLA".into();
        assert_eq!(matchup_name(&e), "CAF vs PLA");
        assert_eq!(matchup_name(&StatEntry::default()), "Unknown");
    }

    #[test]
    fn breakdown_by_matchup_keeps_sides_apart() {
        let b = breakdown_by_matchup(&fixture());
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        // #005 has only the matchup text, and joins the #004 group.
        assert_eq!(names, ["USA vs RGF", "USA vs MEA", "RGF vs USA"]);
        let rgf = &b[0];
        assert_eq!((rgf.matches, rgf.wins, rgf.losses, rgf.kills, rgf.deaths), (3, 1, 1, 13, 12));
        let mea = &b[1];
        assert_eq!((mea.matches, mea.wins, mea.losses, mea.kills, mea.deaths), (2, 1, 1, 7, 3));
        assert!(close(mea.avg_kd, 7.0 / 3.0));
        assert!(close(mea.avg_ticket_impact, 13.0));
        let rev = &b[2];
        assert_eq!((rev.matches, rev.wins), (1, 1));
        assert!(close(rev.avg_score, 1400.0));
    }

    #[test]
    fn breakdown_by_play_mode_ignores_case_and_names_blanks() {
        let pm = |mode: &str, kills: u32, deaths: u32, win: Option<bool>, ticket_diff: Option<i32>| StatEntry {
            play_mode: mode.into(),
            kills,
            deaths,
            win,
            ticket_diff,
            objective_score: 100 * kills,
            ..Default::default()
        };
        let rows = vec![
            pm("Attack", 6, 2, Some(true), Some(80)),
            pm(" attack ", 2, 2, Some(false), Some(-40)),
            pm("Armor", 1, 0, None, None),
            pm("", 3, 1, Some(true), Some(10)),
            pm("Attack", 4, 4, Some(true), None),
        ];
        let b = breakdown_by_play_mode(&rows);
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Attack", "Armor", "Unknown"]);
        // Attack: 3 matches, 2 W 1 L, kills 12, deaths 8, diffs 80 and -40, OBJ 600 + 200 + 400.
        let a = &b[0];
        assert_eq!((a.matches, a.wins, a.losses, a.kills, a.deaths), (3, 2, 1, 12, 8));
        assert!(close(a.win_rate.unwrap(), 2.0 / 3.0));
        assert!(close(a.avg_ticket_diff.unwrap(), 20.0));
        assert!(close(a.avg_obj_score, 400.0));
        // Attack impact: (6-2) + (2-2) + (4-4) over 3 matches.
        assert!(close(a.avg_ticket_impact, 4.0 / 3.0));
        let armor = &b[1];
        assert_eq!(armor.win_rate, None);
        assert_eq!(armor.avg_ticket_diff, None);
        assert!(close(armor.avg_kd, 1.0));
        assert_eq!(b[2].matches, 1);
    }

    #[test]
    fn last_n_form_is_the_latest_matches_oldest_first() {
        let rows = fixture();
        let f = last_n_form(&rows, 3);
        let ids: Vec<&str> = f.iter().map(|p| p.ext_match_id.as_str()).collect();
        assert_eq!(ids, ["#004", "#005", "#006"]);
        let outcomes: Vec<FormOutcome> = f.iter().map(|p| p.outcome).collect();
        assert_eq!(outcomes, [FormOutcome::Loss, FormOutcome::Win, FormOutcome::Unknown]);
        assert_eq!(f.iter().map(|p| p.map.as_str()).collect::<Vec<_>>(), ["Narva", "Narva", "Gorodok"]);
        assert_eq!(f[1].kit, "Light Anti-Tank");
        assert_eq!(f[2].layer, "Gorodok_RAAS_v1");
        for (got, want) in f.iter().map(|p| p.ticket_impact).zip([6.0, 20.0, 0.0]) {
            assert!(close(got, want));
        }
        assert_eq!((f[0].kills, f[0].deaths, f[0].ticket_diff), (4, 0, None));

        // Fewer matches than asked for gives them all, in play order; none asked gives none.
        let all = last_n_form(&rows, 10);
        assert_eq!(all.len(), 6);
        assert_eq!(all[0].ext_match_id, "#001");
        assert_eq!(all.iter().map(|p| p.outcome.letter()).collect::<String>(), "WWLLW-");
        assert!(last_n_form(&rows, 0).is_empty());
        assert!(last_n_form(&[], 10).is_empty());
        assert_eq!(FormOutcome::of(Some(false)).label(), "Loss");
        assert_eq!(FormOutcome::Unknown.label(), "No result");
    }

    #[test]
    fn from_live_match_pre_fills_a_manual_entry() {
        let e = StatEntry::from_live_match(" NPF1 ", "Gorodok_RAAS_v1", "RAAS", " USA ", "RGF", Some(true));
        assert_eq!(e.server, "NPF1");
        assert_eq!(e.layer, "Gorodok_RAAS_v1");
        assert_eq!(e.gamemode, "RAAS");
        assert_eq!((e.friendly_faction.as_str(), e.enemy_faction.as_str()), ("USA", "RGF"));
        assert_eq!(e.matchup, "USA vs RGF");
        assert_eq!(e.win, Some(true));
        assert_eq!(e.source, StatSource::Manual);
        // The rest is left for the player: no ID, date, numbers or tickets yet.
        assert!(e.id.is_empty() && e.played_at.is_empty() && e.ext_match_id.is_empty());
        assert_eq!((e.kills, e.deaths, e.revives, e.total_score), (0, 0, 0, 0));
        assert_eq!((e.ticket_diff, e.friendly_tickets), (None, None));
        assert_eq!((e.schema_version, e.revision), (STAT_SCHEMA_VERSION, 1));
        // It reads back the same way the analytics read logged matches.
        assert_eq!(matchup_name(&e), "USA vs RGF");
        assert_eq!(game_mode_name(&e), "RAAS");

        // Missing sides and an unknown result.
        let e = StatEntry::from_live_match("", "Narva_AAS_v1", "", "", "MEA", None);
        assert_eq!(e.matchup, "vs MEA");
        assert_eq!(e.win, None);
        assert_eq!(game_mode_name(&e), "AAS");
        assert_eq!(StatEntry::from_live_match("", "", "", "BAF", "", Some(false)).matchup, "BAF");
        assert_eq!(StatEntry::from_live_match("", "", "", "", "", None).matchup, "");
    }

    #[test]
    fn export_stamp_is_utc_calendar_time() {
        // 2026-12-25 is 20812 days after 1970-01-01 (56 years with 14 leap days, plus day 358).
        assert_eq!(export_file_stamp(20_812 * 86_400_000 + (14 * 60 + 30) * 60_000), "2026-12-25-1430");
        assert_eq!(export_file_stamp(0), "1970-01-01-0000");
        // 2000-02-29: 10957 days to 2000-01-01, plus 59.
        assert_eq!(export_file_stamp(11_016 * 86_400_000), "2000-02-29-0000");
    }

    #[test]
    fn advisor_hides_when_empty_or_no_matching_cue() {
        assert_eq!(advise_kits(&[], "Gorodok", "RGF", None), None);

        let log = [fx("2026-12-01", "#1", "Narva_AAS_v1", ("USA", "MEA"), KitRole::Rifleman, (5, 2, 0), 800, Some(true), (0, 0, 0))];
        assert_eq!(advise_kits(&log, "Gorodok", "RGF", None), None);
    }

    #[test]
    fn advisor_ranks_kits_for_map_and_enemy_and_formats_cue() {
        // 3 HAT games on Gorodok vs RGF: 2W 1L (67% W), avg impact = (16 + 15 + 11) / 3 = +14.0
        // 12 SL games on Gorodok vs RGF: 7W 5L (58.3% W), avg impact = +4.0
        // 3 Rifleman games on Gorodok vs RGF: 1W 2L (33% W), avg impact = 0.0
        let mut log = vec![
            fx("2026-12-01", "#1", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::HeavyAntiTank, (4, 3, 0), 1000, Some(true), (1, 0, 0)),
            fx("2026-12-02", "#2", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::HeavyAntiTank, (7, 2, 0), 1100, Some(true), (0, 1, 0)),
            fx("2026-12-03", "#3", "Gorodok_AAS_v1", ("USA", "RGF"), KitRole::HeavyAntiTank, (4, 3, 0), 900, Some(false), (0, 1, 0)),
        ];
        for i in 0..12 {
            log.push(fx(
                "2026-12-04",
                &format!("#s{i}"),
                "Gorodok_RAAS_v1",
                ("USA", "RGF"),
                KitRole::SquadLeader,
                (5, 3, 2),
                900,
                Some(i < 7),
                (0, 0, 0),
            ));
        }
        for i in 0..3 {
            log.push(fx(
                "2026-12-05",
                &format!("#r{i}"),
                "Gorodok_RAAS_v1",
                ("USA", "RGF"),
                KitRole::Rifleman,
                (4, 4, 0),
                600,
                Some(i == 0),
                (0, 0, 0),
            ));
        }

        let advice = advise_kits(&log, "Gorodok", "rgf", None).unwrap();
        assert_eq!(advice.scope, Some(AdvisorScope::MapAndEnemy));
        assert_eq!(advice.scope_matches, 18);
        assert_eq!(advice.kits.len(), 3);
        assert_eq!(advice.kits[0].kit, KitRole::HeavyAntiTank);
        assert_eq!(advice.kits[1].kit, KitRole::SquadLeader);
        assert_eq!(advice.kits[2].kit, KitRole::Rifleman);
        assert!(close(advice.kits[0].avg_ticket_impact, 14.0));
        assert!(close(advice.kits[0].win_rate.unwrap(), 2.0 / 3.0));
        assert!(close(advice.kits[1].win_rate.unwrap(), 7.0 / 12.0));
        assert_eq!(
            advice.summary_line(),
            "On Gorodok vs rgf: HAT 67% W (+14 ticket impact), SL 58% W"
        );
    }

    #[test]
    fn advisor_falls_back_to_enemy_then_map_when_sample_is_small() {
        // Only 1 match on Gorodok vs RGF, but 3 matches vs RGF overall -> falls back to EnemyOnly.
        let mut log = vec![
            fx("2026-12-01", "#1", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::Rifleman, (3, 3, 0), 600, Some(false), (0, 0, 0)),
            fx("2026-12-02", "#2", "Narva_RAAS_v1", ("USA", "RGF"), KitRole::HeavyAntiTank, (8, 2, 0), 1200, Some(true), (1, 0, 0)),
            fx("2026-12-03", "#3", "Mutaha_AAS_v1", ("CAF", "RGF"), KitRole::HeavyAntiTank, (6, 2, 0), 1100, Some(true), (0, 1, 0)),
        ];
        let enemy_fallback = advise_kits(&log, "Gorodok", "RGF", None).unwrap();
        assert_eq!(enemy_fallback.scope, Some(AdvisorScope::EnemyOnly));
        assert_eq!(enemy_fallback.scope_matches, 3);
        assert_eq!(enemy_fallback.kits[0].kit, KitRole::HeavyAntiTank);
        assert!(enemy_fallback.summary_line().starts_with("Vs RGF (all maps): HAT 100% W"));

        // Now test MapOnly fallback: 1 match on Gorodok vs MEA, 0 other MEA matches, 3 total on Gorodok.
        log.push(fx("2026-12-04", "#4", "Gorodok_RAAS_v1", ("USA", "CAF"), KitRole::Medic, (3, 2, 10), 1000, Some(true), (0, 0, 0)));
        log.push(fx("2026-12-05", "#5", "Gorodok_AAS_v1", ("USA", "INS"), KitRole::Medic, (4, 1, 8), 1100, Some(true), (0, 0, 0)));
        let map_fallback = advise_kits(&log, "Gorodok_RAAS_v2", "MEA", None).unwrap();
        assert_eq!(map_fallback.scope, Some(AdvisorScope::MapOnly));
        assert_eq!(map_fallback.scope_matches, 3);
        assert_eq!(map_fallback.kits[0].kit, KitRole::Medic);
        assert!(map_fallback.summary_line().starts_with("On Gorodok (all factions): Medic 100% W"));
    }

    #[test]
    fn advisor_flags_early_enemy_armor_from_spawn_gap() {
        let log = vec![
            fx("2026-12-01", "#1", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::HeavyAntiTank, (5, 2, 0), 900, Some(true), (1, 0, 0)),
            fx("2026-12-02", "#2", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::CombatEngineer, (4, 2, 0), 850, Some(true), (0, 0, 1)),
            fx("2026-12-03", "#3", "Gorodok_RAAS_v1", ("USA", "RGF"), KitRole::Rifleman, (5, 3, 0), 700, Some(true), (0, 0, 0)),
        ];
        let veh = |class: &str, delay: f32| -> crate::data::Vehicle {
            serde_json::from_value(serde_json::json!({"type": class, "rawType": format!("BP_{class}"), "vehType": class, "count": 1, "delay": delay})).unwrap()
        };
        // Enemy gets MBT at 0 min, we get IFV at 7 min -> enemy leads 0-7 min.
        let gap = crate::vehicles::spawn_gap(&[veh("IFV", 7.0)], &[veh("MBT", 0.0)]);
        let advice = advise_kits(&log, "Gorodok", "RGF", Some(&gap)).unwrap();
        assert_eq!(advice.early_enemy_armor, Some((0.0, 7.0)));
        assert!(advice.kits.iter().find(|k| k.kit == KitRole::HeavyAntiTank).unwrap().anti_armor_fit);
        assert!(advice.kits.iter().find(|k| k.kit == KitRole::CombatEngineer).unwrap().anti_armor_fit);
        assert!(!advice.kits.iter().find(|k| k.kit == KitRole::Rifleman).unwrap().anti_armor_fit);
        assert!(advice.summary_line().contains("Early enemy armor (0-7 min): HAT or Combat Engineer"));

        // Even with no matching map/enemy stats (but non-empty log), early armor still surfaces a cue.
        let unlogged = advise_kits(&log, "Manicouagan", "PLA", Some(&gap)).unwrap();
        assert_eq!(unlogged.scope, None);
        assert!(unlogged.kits.is_empty());
        assert_eq!(unlogged.summary_line(), "Early enemy armor (0-7 min): HAT or Combat Engineer");
    }
}
