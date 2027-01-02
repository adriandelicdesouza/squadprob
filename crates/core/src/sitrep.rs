//! Quick callouts and the tactical sitrep: read a short Squad radio call such as "btr C4-5 heading nw"
//! into a mark, and write the state of the match as four short lines for squad or command chat.
//!
//! Everything here works from what the user typed and what the app already worked out. Nothing reads
//! the game.

use crate::data::Layer;
use crate::field::Field;
use crate::flags;
use crate::fobhunt::Spot;
use crate::session::{point_key, DeployableKind, FlagState, Mark, MarkKind};
use crate::vehicles::Row;
use std::collections::{BTreeMap, HashMap};

/// Side of a map grid square (m). Squad's map grid is 300 m squares split into 3 x 3 keypads of 100 m,
/// numbered like a phone keypad turned over (7 8 9 on top), as the app's `style::grid_ref` draws it.
pub const GRID_M: f32 = 300.0;
const KEYPAD_M: f32 = GRID_M / 3.0;

/// Column letters of the grid: A..Z, then AA, AB and so on.
pub fn grid_letter(i: usize) -> String {
    let mut i = i;
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s
}

/// How deep a grid reference goes: 0 a square ("C4"), 1 a keypad ("C4-5"), 2 a sub-keypad ("C4-5-7").
pub type GridDepth = u8;

/// The middle of a typed grid square, keypad or sub-keypad, in metres from the north-west corner, and
/// how deep the reference went. The same reading as the app's grid search box.
pub fn parse_grid(s: &str) -> Option<(f32, f32, GridDepth)> {
    let s = s.trim().to_uppercase();
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, rest) = s.split_at(split);
    if letters.is_empty() || letters.len() > 2 || !letters.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let col = letters.bytes().fold(0usize, |a, b| a * 26 + (b - b'A') as usize + 1) - 1;
    let mut parts = rest.split('-');
    let row = parts.next()?;
    let digit = |p: Option<&str>| -> Option<Option<usize>> {
        match p {
            None => Some(None),
            Some(k) => Some(Some(k.parse::<usize>().ok().filter(|k| (1..=9).contains(k))?)),
        }
    };
    let key = digit(parts.next())?;
    let sub = if key.is_some() { digit(parts.next())? } else { None };
    if parts.next().is_some() {
        return None;
    }
    let row = row.parse::<usize>().ok().filter(|r| (1..=99).contains(r))? - 1;
    let (mut dx, mut dy) = (GRID_M / 2.0, GRID_M / 2.0);
    let mut depth = 0;
    if let Some(k) = key {
        dx = ((k - 1) % 3) as f32 * KEYPAD_M + KEYPAD_M / 2.0;
        dy = (2 - (k - 1) / 3) as f32 * KEYPAD_M + KEYPAD_M / 2.0;
        depth = 1;
        if let Some(u) = sub {
            let t = KEYPAD_M / 3.0;
            dx += ((u - 1) % 3) as f32 * t - t;
            dy += (1 - ((u - 1) / 3) as i32) as f32 * t;
            depth = 2;
        }
    }
    Some((col as f32 * GRID_M + dx, row as f32 * GRID_M + dy, depth))
}

/// The grid reference of a point, to the given depth: "C4", "C4-5" or "C4-5-7".
pub fn grid_label(x: f32, y: f32, depth: GridDepth) -> String {
    if x < 0.0 || y < 0.0 {
        return String::new();
    }
    let mut s = format!("{}{}", grid_letter((x / GRID_M) as usize), (y / GRID_M) as usize + 1);
    if depth >= 1 {
        let kx = (((x % GRID_M) / KEYPAD_M) as usize).min(2);
        let ky = (((y % GRID_M) / KEYPAD_M) as usize).min(2);
        s += &format!("-{}", 7 - ky * 3 + kx);
    }
    if depth >= 2 {
        let t = KEYPAD_M / 3.0;
        let sx = (((x % KEYPAD_M) / t) as usize).min(2);
        let sy = (((y % KEYPAD_M) / t) as usize).min(2);
        s += &format!("-{}", 7 - sy * 3 + sx);
    }
    s
}

/// Half the side of the area a grid reference of this depth names (m): how far off the mark can be.
pub fn grid_radius(depth: GridDepth) -> f32 {
    match depth {
        0 => GRID_M / 2.0,
        1 => KEYPAD_M / 2.0,
        _ => KEYPAD_M / 6.0,
    }
}

/// A quick callout read into a mark.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCallout {
    pub kind: MarkKind,
    /// The middle of the grid reference (m).
    pub x: f32,
    pub y: f32,
    /// Half the side of the grid area named (m): 150 for a square, 50 for a keypad.
    pub radius_m: f32,
    pub count: u32,
    /// Radians clockwise from east, as marks store it. Only for marks that move.
    pub heading_rad: Option<f32>,
    /// What was named, as it reads: "BTR", "tank", "mortar".
    pub vehicle_or_weapon_hint: Option<String>,
    /// Vehicle class in the unit data's terms (MBT, IFV, APC ...), when the word names one.
    pub vclass: Option<String>,
    /// The deployable, for a weapon.
    pub deployable: Option<DeployableKind>,
    /// The grid as typed, tidied: "C4-5".
    pub grid_label: String,
    /// One line for the log: "Enemy BTR at C4-5, heading north-west".
    pub summary: String,
    /// Compass degrees, for a call made from an ally (#488): the mark is a bearing, not a point.
    pub bearing_deg: Option<f32>,
    /// The distance called along that bearing (m).
    pub range_m: Option<f32>,
    /// The callsign of the friendly mark the bearing is from, as the mark shows it.
    pub anchor_callsign: Option<String>,
}

/// Why a callout could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutError {
    /// No grid reference in it.
    NoGrid,
    /// The grid is past the map's edge.
    OffMap,
}

impl CalloutError {
    pub fn message(self) -> &'static str {
        match self {
            CalloutError::NoGrid => "no grid in the callout, try C4-5",
            CalloutError::OffMap => "that grid is off the map",
        }
    }
}

impl std::fmt::Display for CalloutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// What a word of a callout says.
#[derive(Clone, Copy)]
struct Thing {
    kind: MarkKind,
    /// The word as the summary writes it.
    hint: Option<&'static str>,
    vclass: Option<&'static str>,
    deployable: Option<DeployableKind>,
}

fn thing(word: &str) -> Option<Thing> {
    let t = |kind, hint, vclass, deployable| Some(Thing { kind, hint, vclass, deployable });
    let veh = |hint: &'static str, vclass: Option<&'static str>| t(MarkKind::Vehicle, Some(hint), vclass, None);
    let gun = |hint: &'static str, d: DeployableKind| t(MarkKind::Weapon, Some(hint), None, Some(d));
    match word {
        "inf" | "infantry" | "troops" | "enemy" | "enemies" | "contact" | "contacts" | "guys" | "men" | "soldiers" => t(MarkKind::Seen, None, None, None),
        "heard" | "sound" | "sounds" | "shots" | "gunfire" => t(MarkKind::Sound, None, None, None),
        "hab" | "habs" => t(MarkKind::Hab, None, None, None),
        "fob" | "fobs" | "radio" => t(MarkKind::Fob, None, None, None),
        "rally" | "rallies" | "rp" => t(MarkKind::Rally, None, None, None),
        "cleared" | "clear" => t(MarkKind::Cleared, None, None, None),
        "tank" | "tanks" | "mbt" | "armor" | "armour" => veh("tank", Some("MBT")),
        "t72" | "t-72" => veh("T-72", Some("MBT")),
        "t90" | "t-90" => veh("T-90", Some("MBT")),
        "abrams" => veh("Abrams", Some("MBT")),
        "leopard" | "leo" => veh("Leopard", Some("MBT")),
        "challenger" => veh("Challenger", Some("MBT")),
        "ifv" | "ifvs" => veh("IFV", Some("IFV")),
        "bmp" | "bmps" | "bmp2" | "bmp-2" | "bmp3" | "bmp-3" => veh("BMP", Some("IFV")),
        "bradley" => veh("Bradley", Some("IFV")),
        "warrior" => veh("Warrior", Some("IFV")),
        "apc" | "apcs" => veh("APC", Some("APC")),
        "btr" | "btrs" => veh("BTR", None),
        "mtlb" | "mt-lb" => veh("MT-LB", Some("APC")),
        "m113" => veh("M113", Some("APC")),
        "mrap" | "mraps" => veh("MRAP", Some("MRAP")),
        "technical" | "technicals" | "tech" => veh("technical", None),
        "truck" | "trucks" => veh("truck", Some("TRAN")),
        "logi" | "logis" => veh("logi truck", Some("LOGI")),
        "heli" | "helo" | "chopper" | "helicopter" => veh("helicopter", None),
        "vic" | "vehicle" | "vehicles" | "veh" => veh("vehicle", None),
        "mortar" | "mortars" => gun("mortar", DeployableKind::Mortar),
        "hmg" => gun("HMG", DeployableKind::Hmg),
        "tow" | "atgm" | "kornet" => gun("TOW", DeployableKind::Tow),
        "aa" | "zu" | "zu23" | "zu-23" => gun("AA", DeployableKind::AntiAir),
        "spg" => gun("SPG", DeployableKind::Spg),
        "rockets" | "rocket" | "ub32" | "ub-32" => gun("rockets", DeployableKind::RocketPod),
        _ => None,
    }
}

/// Which word wins when a callout names several things: a spawn or a cleared area over a weapon, a
/// weapon over a vehicle, a vehicle over infantry ("enemy btr" is a vehicle).
fn priority(k: MarkKind) -> u8 {
    match k {
        MarkKind::Cleared => 6,
        MarkKind::Hab | MarkKind::Fob | MarkKind::Rally => 5,
        MarkKind::Weapon => 4,
        MarkKind::Vehicle => 3,
        MarkKind::Sound => 2,
        _ => 1,
    }
}

/// Compass degrees (0 north, clockwise) for a direction word.
fn compass(word: &str) -> Option<f32> {
    Some(match word {
        "n" | "north" => 0.0,
        "ne" | "northeast" | "north-east" => 45.0,
        "e" | "east" => 90.0,
        "se" | "southeast" | "south-east" => 135.0,
        "s" | "south" => 180.0,
        "sw" | "southwest" | "south-west" => 225.0,
        "w" | "west" => 270.0,
        "nw" | "northwest" | "north-west" => 315.0,
        _ => return None,
    })
}

fn number_word(word: &str) -> Option<u32> {
    const WORDS: [&str; 10] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
    WORDS.iter().position(|w| *w == word).map(|i| i as u32 + 1)
}

/// A count written "4", "x4" or "4x".
fn count_of(word: &str) -> Option<u32> {
    let digits = word.strip_prefix('x').or_else(|| word.strip_suffix('x')).unwrap_or(word);
    digits.parse::<u32>().ok().filter(|n| (1..=99).contains(n)).or_else(|| number_word(word))
}

/// Mark heading (radians clockwise from east, y south) for compass degrees.
pub fn heading_from_compass(deg: f32) -> f32 {
    let r = (deg - 90.0).to_radians();
    // keep it in (-π, π], as atan2 gives
    let tau = std::f32::consts::TAU;
    let r = r.rem_euclid(tau);
    if r > std::f32::consts::PI { r - tau } else { r }
}

/// The eight compass points by name, for a heading in radians clockwise from east.
pub fn compass_name(heading: f32) -> &'static str {
    const NAMES: [&str; 8] = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"];
    let deg = (heading.to_degrees() + 90.0).rem_euclid(360.0);
    NAMES[((deg + 22.5) / 45.0) as usize % 8]
}

fn sentence(s: String) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

/// What the words of a callout said, before any of it is checked against the map.
struct Scan {
    found: Option<Thing>,
    /// The word that named `found`, as typed (lower case).
    thing_word: Option<String>,
    grid: Option<(f32, f32, GridDepth)>,
    count: Option<u32>,
    /// Compass degrees.
    deg: Option<f32>,
    /// The last word, and whether it meant nothing.
    last: Option<String>,
    last_unknown: bool,
}

fn scan(input: &str) -> Scan {
    let lower = input.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|w| !w.is_empty()).collect();
    let mut s = Scan { found: None, thing_word: None, grid: None, count: None, deg: None, last: None, last_unknown: false };
    let mut after_heading = false;
    for w in words {
        let w = w.trim_matches(|c: char| c == '.' || c == '!' || c == '?' || c == ':');
        let was_heading = std::mem::replace(&mut after_heading, false);
        let mut unknown = false;
        if let Some(t) = thing(w) {
            if s.found.is_none_or(|f| priority(t.kind) > priority(f.kind)) {
                s.found = Some(t);
                s.thing_word = Some(w.to_string());
            }
        } else if let Some(d) = compass(w) {
            s.deg = Some(d);
        } else if matches!(w, "heading" | "bearing" | "moving" | "going" | "towards" | "toward") {
            after_heading = true;
        } else if was_heading && w.parse::<f32>().is_ok_and(|d| (0.0..=360.0).contains(&d)) {
            s.deg = w.parse::<f32>().ok();
        } else if let Some(n) = count_of(w) {
            s.count.get_or_insert(n);
        } else if s.grid.is_none() {
            s.grid = parse_grid(w);
            unknown = s.grid.is_none();
        } else {
            unknown = true;
        }
        s.last = Some(w.to_string());
        s.last_unknown = unknown;
    }
    s
}

/// What a callout names, as a phrase: "4 enemy infantry", "enemy BTR at C4-5", "cleared F4".
fn describe(t: &Thing, count: u32, at: Option<&str>) -> String {
    let what = match t.kind {
        MarkKind::Seen if count > 1 => format!("{count} enemy infantry"),
        MarkKind::Seen => "enemy infantry".to_string(),
        MarkKind::Sound if count > 1 => format!("{count} enemy heard"),
        MarkKind::Sound => "enemy heard".to_string(),
        MarkKind::Vehicle if count > 1 => format!("{count} enemy {}s", t.hint.unwrap_or("vehicle")),
        MarkKind::Vehicle => format!("enemy {}", t.hint.unwrap_or("vehicle")),
        MarkKind::Hab => "enemy HAB".to_string(),
        MarkKind::Fob => "enemy FOB".to_string(),
        MarkKind::Rally => "enemy rally".to_string(),
        MarkKind::Cleared => return at.map_or_else(|| "cleared area".to_string(), |l| format!("cleared {l}")),
        MarkKind::Weapon => format!("enemy {}", t.hint.unwrap_or("weapon")),
        k => k.label().to_string(),
    };
    match at {
        Some(l) => format!("{what} at {l}"),
        None => what,
    }
}

const SEEN: Thing = Thing { kind: MarkKind::Seen, hint: None, vclass: None, deployable: None };

/// Read a quick callout as players type it in Squad comms: a kind ("inf", "btr", "hab", "fob", "rally",
/// "cleared", "mortar"), a grid ("C4", "C4-5", "C4-5-7"), and for things that move a count ("4",
/// "x4") and a direction ("nw", "heading 300"). Words it doesn't know are skipped, so "enemy btr
/// spotted at C4-5 heading nw" reads too. With no kind, the call is infantry seen. `map_w` and `map_h`
/// are the map's size in metres.
pub fn parse_callout(input: &str, map_w: f32, map_h: f32) -> Result<ParsedCallout, CalloutError> {
    let s = scan(input);
    let (x, y, depth) = s.grid.ok_or(CalloutError::NoGrid)?;
    if x >= map_w || y >= map_h {
        return Err(CalloutError::OffMap);
    }
    let t = s.found.unwrap_or(SEEN);
    // marks that don't move take no heading; only enemy contacts carry a count
    let heading_rad = s.deg.filter(|_| t.kind.takes_heading()).map(heading_from_compass);
    let count = if t.kind.is_contact() { s.count.unwrap_or(1) } else { 1 };
    let label = grid_label(x, y, depth);
    let what = describe(&t, count, Some(&label));
    let summary = sentence(match heading_rad {
        Some(h) => format!("{what}, heading {}", compass_name(h)),
        None => what,
    });
    Ok(ParsedCallout {
        kind: t.kind,
        x,
        y,
        radius_m: grid_radius(depth),
        count,
        heading_rad,
        vehicle_or_weapon_hint: t.hint.map(str::to_string),
        vclass: t.vclass.map(str::to_string),
        deployable: t.deployable,
        grid_label: label,
        summary,
        bearing_deg: None,
        range_m: None,
        anchor_callsign: None,
    })
}

/// A bearing call read from an ally's callsign: "me 245", "s2 110 400m btr", "sq3 bearing 090".
struct Anchored {
    mark: usize,
    deg: f32,
    range_m: Option<f32>,
    thing: Option<Thing>,
}

/// A distance word: "400m", "0.4km", "400" is not one (a bare number is the bearing).
fn range_of(w: &str) -> Option<f32> {
    let (num, mul) = match w.strip_suffix("km") {
        Some(n) => (n, 1000.0),
        None => (w.strip_suffix('m')?, 1.0),
    };
    num.parse::<f32>().ok().filter(|v| *v > 0.0 && v.is_finite()).map(|v| v * mul)
}

/// The friendly mark a callsign word names, and what else the call says. The latest active mark wins
/// when several share a callsign. None unless a callsign and a bearing are both there.
fn scan_anchored(input: &str, marks: &[Mark], t: f32) -> Option<Anchored> {
    let lower = input.to_lowercase();
    let words: Vec<&str> =
        lower.split(|c: char| c.is_whitespace() || c == ',' || c == ';').map(|w| w.trim_matches(|c: char| ".!?:".contains(c))).filter(|w| !w.is_empty()).collect();
    let pick = |w: &str| {
        marks.iter().enumerate().filter(|(_, m)| m.kind == MarkKind::Friendly && !m.removed && m.active_at(t) && m.answers_to(w)).max_by(|a, b| a.1.t.total_cmp(&b.1.t)).map(|(i, _)| i)
    };
    // the first word that names an ally; a bare digit only counts as the first word of the call
    let (at, mark) = words.iter().enumerate().find_map(|(i, w)| {
        let bare = w.chars().all(|c| c.is_ascii_digit());
        (i == 0 || !bare).then(|| pick(w)).flatten().map(|m| (i, m))
    })?;
    // A callout containing a grid token (outside the callsign itself, e.g. "s2") is a standard grid callout.
    if words.iter().enumerate().any(|(i, w)| i != at && parse_grid(w).is_some()) {
        return None;
    }
    let (mut deg, mut range_m, mut found, mut after_bearing) = (None, None, None, false);
    for w in words.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, w)| w) {
        let was = std::mem::replace(&mut after_bearing, false);
        let num = w.trim_end_matches('°').trim_end_matches("deg");
        if let Some(r) = range_of(w) {
            range_m.get_or_insert(r);
        } else if matches!(*w, "bearing" | "brg" | "azimuth" | "heading") {
            after_bearing = true;
        } else if let Some(d) = num.parse::<f32>().ok().filter(|d| (0.0..=360.0).contains(d)).filter(|_| deg.is_none()) {
            deg = Some(d);
        } else if let Some(d) = compass(w).filter(|_| deg.is_none() || was) {
            deg = Some(d);
        } else if let Some(th) = thing(w) {
            if found.is_none_or(|f: Thing| priority(th.kind) > priority(f.kind)) {
                found = Some(th);
            }
        }
    }
    Some(Anchored { mark, deg: deg?.rem_euclid(360.0), range_m, thing: found })
}

/// Like `parse_callout`, but a call from one of our own ("me 245", "s2 110 400m btr", "tank 065",
/// "sq3 bearing 090") is read as a bearing from the active friendly mark with that callsign or label
/// (#488). The mark is the anchor; `x`/`y` are its position. Anything that is not such a call reads
/// as `parse_callout` does. `t` is the match time now.
pub fn parse_callout_with_marks(input: &str, map_w: f32, map_h: f32, marks: &[Mark], t: f32) -> Result<ParsedCallout, CalloutError> {
    let Some(a) = scan_anchored(input, marks, t) else { return parse_callout(input, map_w, map_h) };
    let m = &marks[a.mark];
    let call = m.callsign.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| m.label.clone());
    let th = a.thing.unwrap_or(SEEN);
    // the target's kind rides on the bearing mark as a label, as typed ("BTR"); only vehicles and guns have one
    let hint = th.hint.map(str::to_string);
    let what = match &hint {
        Some(h) => format!("enemy {h}"),
        None => "enemy".to_string(),
    };
    let range = a.range_m.map(|r| if r >= 1000.0 { format!(" at {:.1} km", r / 1000.0) } else { format!(" at {r:.0} m") }).unwrap_or_default();
    let summary = sentence(format!("{what} bearing {:03.0}° from {call}{range}", a.deg));
    Ok(ParsedCallout {
        kind: MarkKind::Bearing,
        x: m.x,
        y: m.y,
        radius_m: 0.0,
        count: 1,
        heading_rad: None,
        vehicle_or_weapon_hint: hint,
        vclass: th.vclass.map(str::to_string),
        deployable: th.deployable,
        grid_label: grid_label(m.x, m.y, 0),
        summary,
        bearing_deg: Some(a.deg),
        range_m: a.range_m,
        anchor_callsign: Some(call),
    })
}

/// A syntax guide for a callout being typed in the Ctrl+K box (#431).
#[derive(Debug, Clone, PartialEq)]
pub struct CalloutHint {
    /// What has been read so far: "Enemy BTR at C4-5, heading north-west". Empty when nothing yet.
    pub recognized: String,
    /// What to type next: "grid (C4-5), then count (x2) and heading (nw)", or "Enter to place".
    pub next_tokens: String,
    /// A whole callout of the same kind, using the grid typed when there is one.
    pub example: String,
    /// Whether Enter would place a mark now.
    pub ready: bool,
    /// Why the callout can't be placed as typed, when that is the case.
    pub error: Option<String>,
}

/// Words offered to finish a kind that is half typed, in the order they are tried.
const KIND_WORDS: [&str; 21] = [
    "infantry", "heard", "hab", "fob", "rally", "cleared", "tank", "ifv", "bmp", "apc", "btr", "mrap", "technical", "truck", "logi", "heli", "mortar", "hmg", "tow", "spg", "rockets",
];

/// Whether a word looks like the start of a grid reference: one or two letters, then digits and dashes.
fn partial_grid(w: &str) -> bool {
    let letters = w.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    (1..=2).contains(&letters) && w.len() > letters && w[letters..].chars().all(|c| c.is_ascii_digit() || c == '-')
}

/// "a", "a and b", "a, b and c".
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Short compass word for compass degrees, as a callout takes it.
fn compass_abbr(deg: f32) -> &'static str {
    const ABBR: [&str; 8] = ["n", "ne", "e", "se", "s", "sw", "w", "nw"];
    ABBR[((deg.rem_euclid(360.0) + 22.5) / 45.0) as usize % 8]
}

/// A guide to the callout typed so far: what it reads as, what is still missing, and a whole example of
/// the same kind. Only marks that move (infantry, sounds, vehicles) are offered a count and a heading;
/// HABs, FOBs, rallies, weapons and cleared areas get neither. None for an empty box. `map_w` and
/// `map_h` are the map's size in metres.
pub fn callout_hint(input: &str, map_w: f32, map_h: f32) -> Option<CalloutHint> {
    callout_hint_with_marks(input, map_w, map_h, &[], 0.0)
}

/// `callout_hint`, aware of the friendly callsigns on the map (#488): a call from an ally gets its own
/// guide (bearing, then range and kind).
pub fn callout_hint_with_marks(input: &str, map_w: f32, map_h: f32, marks: &[Mark], t: f32) -> Option<CalloutHint> {
    if input.trim().is_empty() {
        return None;
    }
    if let Ok(c) = parse_callout_with_marks(input, map_w, map_h, marks, t).and_then(|c| c.bearing_deg.map(|_| c).ok_or(CalloutError::NoGrid)) {
        let call = c.anchor_callsign.clone().unwrap_or_default();
        let mut more: Vec<&str> = Vec::new();
        if c.range_m.is_none() {
            more.push("range (400m)");
        }
        if c.vehicle_or_weapon_hint.is_none() {
            more.push("kind (btr)");
        }
        let next_tokens = if more.is_empty() { "Enter to place".to_string() } else { format!("Enter to place, or add {}", and_list(&more)) };
        let deg = c.bearing_deg.unwrap_or(0.0);
        let kind = c.vehicle_or_weapon_hint.clone().unwrap_or_else(|| "btr".into());
        return Some(CalloutHint { recognized: c.summary, next_tokens, example: format!("{call} {deg:03.0} 400m {kind}"), ready: true, error: None });
    }
    let s = scan(input);
    let last = s.last.clone().unwrap_or_default();
    // a half-typed kind as the last word, before any grid: offer the word it starts
    let suggested = if s.found.is_none() && s.grid.is_none() && s.last_unknown && last.len() >= 2 && !partial_grid(&last) {
        KIND_WORDS.iter().copied().find(|k| k.starts_with(last.as_str()) && *k != last)
    } else {
        None
    };
    let t = s.found.or_else(|| suggested.and_then(thing)).unwrap_or(SEEN);
    let word = s.thing_word.clone().or(suggested.map(str::to_string)).unwrap_or_else(|| "inf".to_string());
    let moving = t.kind.takes_heading();
    let counts = t.kind.is_contact();
    let label = s.grid.map(|(x, y, d)| grid_label(x, y, d));
    let off_map = s.grid.is_some_and(|(x, y, _)| x >= map_w || y >= map_h);
    let ready = parse_callout(input, map_w, map_h).is_ok();
    let last_square = grid_label((map_w - 1.0).max(0.0), (map_h - 1.0).max(0.0), 0);
    let error = if off_map { Some(format!("{} is off the map, the last square is {last_square}", label.as_deref().unwrap_or(""))) } else { None };

    let nothing = s.found.is_none() && s.grid.is_none() && s.count.is_none() && s.deg.is_none();
    let recognized = if nothing {
        String::new()
    } else {
        let count = if counts { s.count.unwrap_or(1) } else { 1 };
        let what = sentence(describe(&t, count, label.as_deref()));
        match s.deg.filter(|_| moving) {
            Some(d) => format!("{what}, heading {}", compass_name(heading_from_compass(d))),
            None => what,
        }
    };

    // what is still optional for this kind
    let mut more: Vec<&str> = Vec::new();
    if s.found.is_none() && suggested.is_none() && s.grid.is_some() {
        more.push("kind (btr)");
    }
    if counts && s.count.is_none() {
        more.push(if t.kind == MarkKind::Vehicle { "count (x2)" } else { "count (4)" });
    }
    if moving && s.deg.is_none() {
        more.push("heading (nw)");
    }
    // things typed that this kind drops
    let mut dropped: Vec<&str> = Vec::new();
    if s.deg.is_some() && !moving {
        dropped.push("direction");
    }
    if s.count.is_some_and(|n| n > 1) && !counts {
        dropped.push("count");
    }
    let then_more = if more.is_empty() { String::new() } else { format!(", then {}", and_list(&more)) };
    let next_tokens = if off_map {
        format!("a grid on the map, up to {last_square}")
    } else if ready {
        let mut n = if more.is_empty() { "Enter to place".to_string() } else { format!("Enter to place, or add {}", and_list(&more)) };
        if !dropped.is_empty() {
            n += &format!(" ({} dropped)", and_list(&dropped));
        }
        n
    } else if nothing && suggested.is_none() {
        if s.last_unknown && partial_grid(&last) {
            "finish the grid (C4-5), and a kind (inf, btr, hab, fob, rally, mortar)".to_string()
        } else {
            "a kind (inf, btr, hab, fob, rally, mortar) and a grid (C4-5)".to_string()
        }
    } else if s.last_unknown && partial_grid(&last) {
        format!("finish the grid (C4-5){then_more}")
    } else if let Some(k) = suggested {
        format!("{k}, grid (C4-5){then_more}")
    } else {
        format!("grid (C4-5){then_more}")
    };

    let mut parts: Vec<String> = vec![word];
    if counts {
        match s.count {
            Some(n) if n > 1 => parts.push(n.to_string()),
            None if t.kind == MarkKind::Seen => parts.push("4".to_string()),
            _ => {}
        }
    }
    parts.push(label.filter(|_| !off_map).unwrap_or_else(|| "C4-5".to_string()));
    if moving {
        parts.push(format!("heading {}", s.deg.map_or("nw", compass_abbr)));
    }
    Some(CalloutHint { recognized, next_tokens, example: parts.join(" "), ready, error })
}

/// What the sitrep is written from: all of it already worked out elsewhere.
pub struct SitrepInput<'a> {
    pub layer: &'a Layer,
    /// Flag states now (`flags::flags_at`).
    pub flags: &'a BTreeMap<String, FlagState>,
    pub my_team: u8,
    /// Match time now (s).
    pub t: f32,
    /// The enemy presence model now, if it has run.
    pub field: Option<&'a Field>,
    /// Likely places of the enemy FOB radio, from `fobhunt::search`, any order.
    pub fob_spots: &'a [Spot],
    /// The enemy vehicle board (`vehicles::board`), None when their unit is unknown.
    pub armor: Option<&'a [Row]>,
}

/// Four short lines for squad or command chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Sitrep {
    pub lines: [String; 4],
}

impl Sitrep {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

fn pct(p: f32) -> String {
    format!("{:.0}%", p * 100.0)
}

fn about(n: f32) -> String {
    if n >= 1.0 { format!("{n:.0}") } else { format!("{n:.1}") }
}

/// The objective line: the active flag, then the odds of each zone the next step from our main can
/// be, most likely first.
fn objective_line(inp: &SitrepInput) -> String {
    let l = inp.layer;
    let mut active: Vec<String> = Vec::new();
    for s in &l.slots {
        for p in &s.points {
            if inp.flags.get(&point_key(&s.id, &p.name)) == Some(&FlagState::Active) && !active.contains(&p.name) {
                active.push(p.name.clone());
            }
        }
    }
    let head = if active.is_empty() { "Objective: none active.".to_string() } else { format!("Objective: {}.", active.join(", ")) };
    let probs = flags::raas_point_probabilities(l, inp.flags);
    let sn = flags::snap(l, inp.flags, inp.my_team);
    // every copy key of a zone -> the slots the zone sits in
    let mut slots_of: HashMap<String, Vec<usize>> = HashMap::new();
    for z in flags::places(l) {
        let slots: Vec<usize> = z.iter().map(|&(s, _)| s).collect();
        for &(s, p) in &z {
            slots_of.insert(point_key(&l.slots[s].id, &l.slots[s].points[p].name), slots.clone());
        }
    }
    let step = sn.next.and_then(|n| sn.numbers.get(n).copied().flatten());
    let on_step = |z: &&flags::ZoneProb| match step {
        Some(n) => slots_of.get(&z.key).is_some_and(|ss| ss.iter().any(|&s| sn.numbers.get(s).copied().flatten() == Some(n))),
        None => true,
    };
    let next: Vec<String> = probs.iter().filter(|z| z.prob > 0.005).filter(on_step).take(3).map(|z| format!("{} {}", z.name, pct(z.prob))).collect();
    if next.is_empty() {
        head
    } else {
        format!("{head} Next: {}.", next.join(", "))
    }
}

/// The 100 m keypad holding the most expected enemies (infantry and vehicles), and how many.
pub fn hottest_keypad(f: &Field) -> Option<(f32, f32, f32)> {
    if f.w == 0 || f.h == 0 || f.cell <= 0.0 {
        return None;
    }
    let mut sums: HashMap<(usize, usize), f32> = HashMap::new();
    for j in 0..f.h {
        for i in 0..f.w {
            let c = j * f.w + i;
            let n = f.expected.get(c).copied().unwrap_or(0.0) + f.vehicles.get(c).copied().unwrap_or(0.0);
            if n > 0.0 {
                let (x, y) = ((i as f32 + 0.5) * f.cell, (j as f32 + 0.5) * f.cell);
                *sums.entry(((x / KEYPAD_M) as usize, (y / KEYPAD_M) as usize)).or_default() += n;
            }
        }
    }
    // ties go to the north-west-most keypad, so the line doesn't flicker between equal ones
    let (&(kx, ky), &n) = sums.iter().max_by(|a, b| a.1.total_cmp(b.1).then_with(|| (b.0 .1, b.0 .0).cmp(&(a.0 .1, a.0 .0))))?;
    Some(((kx as f32 + 0.5) * KEYPAD_M, (ky as f32 + 0.5) * KEYPAD_M, n))
}

fn enemy_line(f: Option<&Field>) -> String {
    match f.and_then(hottest_keypad).filter(|h| h.2 >= 0.05) {
        Some((x, y, n)) => format!("Most enemy: {}, about {} expected (estimate).", grid_label(x, y, 1), about(n)),
        None => "Most enemy: no intel yet.".into(),
    }
}

fn fob_line(spots: &[Spot]) -> String {
    match spots.iter().max_by(|a, b| a.share.total_cmp(&b.share)) {
        Some(s) => format!("Likely enemy FOB: {} ({} chance, estimate).", grid_label(s.x, s.y, 1), pct(s.share)),
        None => "Likely enemy FOB: not found yet.".into(),
    }
}

fn armor_line(rows: Option<&[Row]>, t: f32) -> String {
    let Some(rows) = rows else { return "Enemy armor: unknown.".into() };
    let heavy: Vec<&Row> = rows.iter().filter(|r| r.heavy).collect();
    if heavy.is_empty() {
        return "Enemy armor: none in their unit.".into();
    }
    let (out, total, seen) = heavy.iter().fold((0, 0, 0), |a, r| (a.0 + r.out, a.1 + r.total, a.2 + r.seen));
    let mut s = format!("Enemy armor: {out} of {total} can be out");
    if seen > 0 {
        s += &format!(", {seen} seen");
    }
    let next = heavy.iter().flat_map(|r| r.first.iter().chain(&r.back)).copied().filter(|&at| at > t).fold(f32::INFINITY, f32::min);
    if next.is_finite() {
        s += &format!(", next in {} min", ((next - t) / 60.0).ceil().max(1.0) as u32);
    }
    s + "."
}

/// The tactical sitrep: the objective and the odds of the next flags, where most of the enemy is
/// expected, the likeliest enemy FOB, and how much enemy heavy armor can be out. Four lines, short
/// enough for chat. Odds and counts are the app's estimates and say so.
pub fn generate_sitrep(inp: &SitrepInput) -> Sitrep {
    Sitrep { lines: [objective_line(inp), enemy_line(inp.field), fob_line(inp.fob_spots), armor_line(inp.armor, inp.t)] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Lane, Point, Slot};

    const W: f32 = 3000.0;

    fn parse(s: &str) -> ParsedCallout {
        parse_callout(s, W, W).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn ally(id: u64, call: &str, x: f32, y: f32) -> Mark {
        let mut m = Mark::new(id, MarkKind::Friendly, x, y, 0.0);
        m.callsign = Some(call.to_string());
        m
    }

    #[test]
    fn a_call_from_an_ally_is_a_bearing_from_that_mark() {
        let marks = [ally(1, "Me", 100.0, 200.0), ally(2, "2", 500.0, 600.0), ally(3, "Tank", 900.0, 100.0)];
        let p = |s: &str| parse_callout_with_marks(s, W, W, &marks, 10.0).unwrap_or_else(|e| panic!("{s}: {e}"));
        let c = p("me 245");
        assert_eq!((c.kind, c.x, c.y, c.bearing_deg, c.range_m), (MarkKind::Bearing, 100.0, 200.0, Some(245.0), None));
        assert_eq!(c.anchor_callsign.as_deref(), Some("Me"));
        let c = p("s2 110 400m btr");
        assert_eq!((c.x, c.y, c.bearing_deg, c.range_m), (500.0, 600.0, Some(110.0), Some(400.0)));
        assert_eq!(c.vehicle_or_weapon_hint.as_deref(), Some("BTR"));
        assert_eq!(p("tank 065").bearing_deg, Some(65.0));
        assert_eq!(p("sq2 bearing 090").bearing_deg, Some(90.0));
        assert_eq!(p("2 ne 0.4km").range_m, Some(400.0));
        assert_eq!(p("2 ne 0.4km").bearing_deg, Some(45.0));
        assert_eq!(p("me 360").bearing_deg, Some(0.0));
    }

    #[test]
    fn grid_callouts_are_not_hijacked_by_matching_callsigns() {
        let marks = [ally(1, "Me", 100.0, 200.0), ally(2, "2", 500.0, 600.0), ally(3, "Tank", 900.0, 100.0)];
        for s in ["tank C4-5 nw", "tank C4-5 2", "2 btr C4-5 nw", "C4-5 tank nw"] {
            assert_eq!(parse_callout_with_marks(s, W, W, &marks, 10.0), parse_callout(s, W, W), "{s}");
        }
        // Real callsign bearings (including "s2 ..." where "s2" looks like grid S2) still work.
        assert_eq!(parse_callout_with_marks("tank 065", W, W, &marks, 10.0).unwrap().kind, MarkKind::Bearing);
        assert_eq!(parse_callout_with_marks("s2 110 400m btr", W, W, &marks, 10.0).unwrap().kind, MarkKind::Bearing);
    }

    #[test]
    fn an_ally_call_needs_an_active_mark_and_a_bearing() {
        let mut gone = ally(2, "2", 1.0, 1.0);
        gone.removed = true;
        let mut left = ally(3, "3", 1.0, 1.0);
        left.end = Some(5.0);
        let marks = [ally(1, "Me", 100.0, 200.0), gone, left];
        // no such ally, removed, left before now, or no bearing: read as a plain callout
        for s in ["s4 110", "s2 110", "s3 110", "me btr"] {
            assert_eq!(parse_callout_with_marks(s, W, W, &marks, 10.0), parse_callout(s, W, W), "{s}");
        }
        // a grid callout is unchanged
        assert_eq!(parse_callout_with_marks("btr C4-5 nw", W, W, &marks, 10.0), parse_callout("btr C4-5 nw", W, W));
        let h = callout_hint_with_marks("me 245", W, W, &marks, 10.0).unwrap();
        assert!(h.ready && h.recognized.contains("245"), "{h:?}");
        assert_eq!(callout_hint_with_marks("me 245", W, W, &[], 10.0), callout_hint("me 245", W, W));
    }

    #[test]
    fn grids_read_like_the_search_box() {
        // the app's own worked examples (layout.rs): C2 is the middle of the square at column 3, row 2
        assert_eq!(parse_grid(" c2 "), Some((750.0, 450.0, 0)));
        let (x, y, d) = parse_grid("g9-7-1").unwrap();
        assert!((x - (6.0 * 300.0 + 16.667)).abs() < 0.1 && (y - (8.0 * 300.0 + 83.333)).abs() < 0.1 && d == 2);
        for g in ["A1-7", "C2-4", "C2-6", "J13-5", "AA3-1"] {
            let (x, y, d) = parse_grid(g).unwrap();
            assert_eq!(grid_label(x, y, d), g);
        }
        for g in ["A1-7-7", "G9-7-1", "C2-4-5", "AA3-1-9", "J13-3-3", "C4"] {
            let (x, y, d) = parse_grid(g).unwrap();
            assert_eq!(grid_label(x, y, d), g);
        }
        for bad in ["", "C", "7", "C0", "C2-0", "C2-4-0", "C2-4-1-1", "C2--1", "C2-", "3D", "ABC1"] {
            assert_eq!(parse_grid(bad), None, "{bad}");
        }
        // keypad 7 is the top left, 3 the bottom right (style.rs sub_keypads)
        assert_eq!(grid_label(1.0, 1.0, 2), "A1-7-7");
        assert_eq!(grid_label(99.0, 99.0, 2), "A1-7-3");
        assert_eq!(grid_letter(26), "AA");
        assert_eq!((grid_radius(0), grid_radius(1)), (150.0, 50.0));
    }

    #[test]
    fn headings_turn_compass_into_mark_angles() {
        // marks: 0 = east, +π/2 = south
        assert!(near(heading_from_compass(90.0), 0.0));
        assert!(near(heading_from_compass(180.0), std::f32::consts::FRAC_PI_2));
        assert!(near(heading_from_compass(0.0), -std::f32::consts::FRAC_PI_2));
        assert!(near(heading_from_compass(315.0), -3.0 * std::f32::consts::FRAC_PI_4));
        assert!(near(heading_from_compass(270.0).abs(), std::f32::consts::PI));
        for (deg, name) in [(0.0, "north"), (45.0, "north-east"), (100.0, "east"), (225.0, "south-west"), (350.0, "north")] {
            assert_eq!(compass_name(heading_from_compass(deg)), name, "{deg}");
        }
    }

    #[test]
    fn callouts_from_the_spec() {
        let c = parse("btr C4-5 heading nw");
        assert_eq!(c.kind, MarkKind::Vehicle);
        // C4-5: column C (600..900), row 4 (900..1200), keypad 5 is the middle
        assert_eq!((c.x, c.y), (750.0, 1050.0));
        assert!(near(c.heading_rad.unwrap(), -3.0 * std::f32::consts::FRAC_PI_4));
        assert_eq!(c.vehicle_or_weapon_hint.as_deref(), Some("BTR"));
        assert_eq!(c.summary, "Enemy BTR at C4-5, heading north-west");

        let c = parse("hab D6-2");
        assert_eq!((c.kind, c.grid_label.as_str(), c.heading_rad), (MarkKind::Hab, "D6-2", None));
        // keypad 2: bottom middle of D6 (900..1200, 1500..1800)
        assert_eq!((c.x, c.y), (1050.0, 1750.0));
        assert_eq!(c.summary, "Enemy HAB at D6-2");

        let c = parse("inf 4 E5-8");
        assert_eq!((c.kind, c.count, c.grid_label.as_str()), (MarkKind::Seen, 4, "E5-8"));
        assert_eq!((c.x, c.y), (1350.0, 1250.0));
        assert_eq!(c.summary, "4 enemy infantry at E5-8");

        let c = parse("fob G3");
        assert_eq!((c.kind, c.x, c.y, c.radius_m), (MarkKind::Fob, 1950.0, 750.0, 150.0));
        assert_eq!(c.summary, "Enemy FOB at G3");

        let c = parse("tank F4-2-5 e");
        assert_eq!((c.kind, c.vclass.as_deref()), (MarkKind::Vehicle, Some("MBT")));
        assert!(near(c.heading_rad.unwrap(), 0.0));
        assert_eq!(c.grid_label, "F4-2-5");
        assert_eq!(c.summary, "Enemy tank at F4-2-5, heading east");
        assert!((c.radius_m - 16.667).abs() < 0.01);

        let c = parse("rally B2-9");
        assert_eq!((c.kind, c.x, c.y), (MarkKind::Rally, 550.0, 350.0));
        assert_eq!(c.summary, "Enemy rally at B2-9");

        let c = parse("cleared F4");
        assert_eq!((c.kind, c.summary.as_str()), (MarkKind::Cleared, "Cleared F4"));

        let c = parse("mortar H7-1");
        assert_eq!((c.kind, c.deployable), (MarkKind::Weapon, Some(DeployableKind::Mortar)));
        assert_eq!(c.summary, "Enemy mortar at H7-1");
    }

    #[test]
    fn callouts_take_the_ways_players_type() {
        // counts before, after, with an x, or in words; plurals; filler words
        assert_eq!(parse("4 inf C4").count, 4);
        assert_eq!(parse("inf x3 C4").count, 3);
        assert_eq!(parse("two tanks C4-1").count, 2);
        assert_eq!(parse("two tanks C4-1").summary, "2 enemy tanks at C4-1");
        let c = parse("Enemy BMP spotted at c4-5, moving south.");
        assert_eq!((c.kind, c.vclass.as_deref(), c.grid_label.as_str()), (MarkKind::Vehicle, Some("IFV"), "C4-5"));
        assert!(near(c.heading_rad.unwrap(), std::f32::consts::FRAC_PI_2));
        // a bearing in degrees after "heading"; the number isn't a count
        let c = parse("inf C4 heading 180");
        assert!(near(c.heading_rad.unwrap(), std::f32::consts::FRAC_PI_2));
        assert_eq!(c.count, 1);
        // model names that look like grids are vehicles, not places
        let c = parse("t72 B3-3");
        assert_eq!((c.vehicle_or_weapon_hint.as_deref(), c.grid_label.as_str()), (Some("T-72"), "B3-3"));
        assert_eq!(parse("ub32 B3").deployable, Some(DeployableKind::RocketPod));
        // a weapon beats infantry, a spawn takes no heading and no count
        assert_eq!(parse("enemy mortar H7").kind, MarkKind::Weapon);
        let c = parse("hab 3 D6 nw");
        assert_eq!((c.count, c.heading_rad), (1, None));
        // no kind: infantry seen
        assert_eq!(parse("C4-5").kind, MarkKind::Seen);
        assert_eq!(parse("heard C4").kind, MarkKind::Sound);
    }

    #[test]
    fn callouts_without_a_place_fail_clearly() {
        assert_eq!(parse_callout("btr heading nw", W, W), Err(CalloutError::NoGrid));
        assert_eq!(parse_callout("", W, W), Err(CalloutError::NoGrid));
        // K1 starts at 3000 m: past a 3 km map
        assert_eq!(parse_callout("inf K1", W, W), Err(CalloutError::OffMap));
        assert_eq!(CalloutError::NoGrid.to_string(), "no grid in the callout, try C4-5");
    }

    fn hint(s: &str) -> CalloutHint {
        callout_hint(s, W, W).unwrap_or_else(|| panic!("{s}: no hint"))
    }

    #[test]
    fn hints_guide_a_half_typed_moving_contact() {
        assert_eq!(callout_hint("", W, W), None);
        assert_eq!(callout_hint("   ", W, W), None);
        let h = hint("btr");
        assert_eq!(h.recognized, "Enemy BTR");
        assert_eq!(h.next_tokens, "grid (C4-5), then count (x2) and heading (nw)");
        assert_eq!(h.example, "btr C4-5 heading nw");
        assert_eq!((h.ready, h.error), (false, None));
        let h = hint("inf");
        assert_eq!(h.recognized, "Enemy infantry");
        assert_eq!(h.next_tokens, "grid (C4-5), then count (4) and heading (nw)");
        assert_eq!(h.example, "inf 4 C4-5 heading nw");
        // the count is read, so only the heading is still offered
        let h = hint("inf 4");
        assert_eq!(h.recognized, "4 enemy infantry");
        assert_eq!(h.next_tokens, "grid (C4-5), then heading (nw)");
        assert!(!h.ready);
        let h = hint("tank");
        assert_eq!((h.recognized.as_str(), h.example.as_str()), ("Enemy tank", "tank C4-5 heading nw"));
        assert!(h.next_tokens.contains("heading"));
    }

    #[test]
    fn hints_never_offer_a_heading_to_marks_that_dont_move() {
        for (typed, recognized, example) in [
            ("hab", "Enemy HAB", "hab C4-5"),
            ("fob", "Enemy FOB", "fob C4-5"),
            ("rally", "Enemy rally", "rally C4-5"),
            ("mortar", "Enemy mortar", "mortar C4-5"),
            ("cleared", "Cleared area", "cleared C4-5"),
        ] {
            let h = hint(typed);
            assert_eq!((h.recognized.as_str(), h.example.as_str()), (recognized, example), "{typed}");
            assert_eq!(h.next_tokens, "grid (C4-5)", "{typed}");
            assert!(!h.ready && h.error.is_none(), "{typed}");
        }
        // with a grid the mark is ready, and a typed direction is said to be dropped, not asked for
        let h = hint("hab D6-2");
        assert_eq!((h.recognized.as_str(), h.next_tokens.as_str(), h.example.as_str()), ("Enemy HAB at D6-2", "Enter to place", "hab D6-2"));
        assert!(h.ready);
        let h = hint("rally B2-9 nw");
        assert_eq!(h.recognized, "Enemy rally at B2-9");
        assert_eq!(h.next_tokens, "Enter to place (direction dropped)");
        assert!(!h.next_tokens.contains("heading") && !h.example.contains("heading"));
        let h = hint("fob 3 G3");
        assert_eq!(h.next_tokens, "Enter to place (count dropped)");
    }

    #[test]
    fn hints_for_a_complete_callout_match_what_it_places() {
        let h = hint("btr C4-5");
        assert!(h.ready);
        assert_eq!(h.recognized, "Enemy BTR at C4-5");
        assert_eq!(h.next_tokens, "Enter to place, or add count (x2) and heading (nw)");
        assert_eq!(h.example, "btr C4-5 heading nw");
        // fully typed: the guide reads the same as the summary the mark gets
        let h = hint("btr C4-5 heading nw");
        assert_eq!(h.recognized, parse("btr C4-5 heading nw").summary);
        assert_eq!(h.next_tokens, "Enter to place, or add count (x2)");
        let h = hint("two tanks F4-2-5 heading 180");
        assert_eq!(h.recognized, "2 enemy tanks at F4-2-5, heading south");
        assert_eq!((h.next_tokens.as_str(), h.example.as_str()), ("Enter to place", "tanks 2 F4-2-5 heading s"));
        // a grid alone is infantry seen; the kind is offered as optional
        let h = hint("C4");
        assert!(h.ready);
        assert_eq!(h.recognized, "Enemy infantry at C4");
        assert_eq!(h.next_tokens, "Enter to place, or add kind (btr), count (4) and heading (nw)");
    }

    #[test]
    fn hints_catch_grids_off_the_map_and_half_typed_words() {
        // K1 starts at 3000 m: past a 3 km map, whose last square is J10
        let h = hint("inf K1");
        assert!(!h.ready);
        assert_eq!(h.error.as_deref(), Some("K1 is off the map, the last square is J10"));
        assert_eq!(h.next_tokens, "a grid on the map, up to J10");
        assert_eq!(h.example, "inf 4 C4-5 heading nw");
        assert_eq!(hint("hab A11").error.as_deref(), Some("A11 is off the map, the last square is J10"));
        // a grid still being typed
        let h = hint("btr C4-");
        assert_eq!(h.recognized, "Enemy BTR");
        assert_eq!(h.next_tokens, "finish the grid (C4-5), then count (x2) and heading (nw)");
        assert!(!h.ready && h.error.is_none());
        // a kind still being typed
        let h = hint("mor");
        assert_eq!((h.recognized.as_str(), h.next_tokens.as_str(), h.example.as_str()), ("", "mortar, grid (C4-5)", "mortar C4-5"));
        let h = hint("ta");
        assert_eq!(h.next_tokens, "tank, grid (C4-5), then count (x2) and heading (nw)");
        // nothing read yet
        let h = hint("hello");
        assert_eq!((h.recognized.as_str(), h.next_tokens.as_str()), ("", "a kind (inf, btr, hab, fob, rally, mortar) and a grid (C4-5)"));
        assert!(!h.ready);
    }

    fn slot(id: &str, team: Option<u8>, x: f32, pts: &[(&str, f32)]) -> Slot {
        Slot {
            id: id.into(),
            order: 0,
            team,
            name: id.into(),
            x,
            y: 100.0,
            points: pts.iter().map(|(n, px)| Point { name: (*n).into(), x: *px, y: 100.0, r: 50.0, shapes: vec![] }).collect(),
        }
    }

    /// Two lanes: M1 - A - (B | C{C1|C2}) - M2.
    fn layer() -> Layer {
        Layer {
            raw_name: "L".into(),
            name: "L".into(),
            gamemode: "RAAS".into(),
            version: None,
            variant: "v".into(),
            team1: Default::default(),
            team2: Default::default(),
            slots: vec![
                slot("M1", Some(1), 50.0, &[("Main", 50.0)]),
                slot("A", None, 1000.0, &[("Alpha", 1000.0)]),
                slot("B", None, 2000.0, &[("Bravo", 2000.0)]),
                slot("C", None, 2000.0, &[("Charlie", 1900.0), ("Delta", 2200.0)]),
                slot("M2", Some(2), 2900.0, &[("Main", 2900.0)]),
            ],
            edges: vec![],
            lanes: vec![
                Lane { name: "north".into(), slots: vec!["M1".into(), "A".into(), "B".into(), "M2".into()] },
                Lane { name: "south".into(), slots: vec!["M1".into(), "A".into(), "C".into(), "M2".into()] },
            ],
            protection_zones: vec![],
            no_deploy_zones: vec![],
            border: vec![],
            camera: None,
            units: Default::default(),
            default_units: Default::default(),
        }
    }

    fn field() -> Field {
        // 30 x 30 cells of 100 m; a group of 5 in the cell at (1350, 1250) and 2 elsewhere
        let (w, h) = (30, 30);
        let mut expected = vec![0.0; w * h];
        expected[12 * w + 13] = 5.0;
        expected[3 * w + 3] = 2.0;
        let mut vehicles = vec![0.0; w * h];
        vehicles[3 * w + 3] = 1.0;
        Field { w, h, cell: 100.0, t: 0.0, expected, vehicles, intel: vec![0.0; w * h], total: 8.0 }
    }

    fn row(class: &str, total: u32, out: u32, seen: u32, back: Vec<f32>) -> Row {
        Row { name: class.into(), class: class.into(), heavy: crate::vehicles::is_heavy(class), total, out, seen, back, ..Default::default() }
    }

    #[test]
    fn hottest_keypad_sums_infantry_and_vehicles() {
        let (x, y, n) = hottest_keypad(&field()).unwrap();
        assert_eq!((grid_label(x, y, 1).as_str(), n), ("E5-8", 5.0));
        // 2 infantry and 4 vehicles in the cell at (350, 350), keypad B2-7, beat the 5
        let mut f = field();
        f.vehicles[3 * f.w + 3] = 4.0;
        let (x, y, n) = hottest_keypad(&f).unwrap();
        assert_eq!((grid_label(x, y, 1).as_str(), n), ("B2-7", 6.0));
    }

    #[test]
    fn sitrep_reads_four_lines() {
        let l = layer();
        // Alpha ours, Charlie active: the south lane, and the objective is Charlie
        let flags = BTreeMap::from([(point_key("A", "Alpha"), FlagState::Ours), (point_key("C", "Charlie"), FlagState::Active)]);
        let f = field();
        let spots = [Spot { x: 2050.0, y: 650.0, share: 0.25 }, Spot { x: 1950.0, y: 750.0, share: 0.4 }];
        let armor = [row("MBT", 2, 1, 1, vec![400.0]), row("IFV", 1, 1, 0, vec![]), row("LTV", 4, 4, 2, vec![])];
        let inp = SitrepInput { layer: &l, flags: &flags, my_team: 1, t: 100.0, field: Some(&f), fob_spots: &spots, armor: Some(&armor) };
        let s = generate_sitrep(&inp);
        assert_eq!(s.lines[0], "Objective: Charlie.");
        assert_eq!(s.lines[1], "Most enemy: E5-8, about 5 expected (estimate).");
        // the 40% spot at (1950, 750) is G3-5
        assert_eq!(s.lines[2], "Likely enemy FOB: G3-5 (40% chance, estimate).");
        // heavy: 2 MBT + 1 IFV, 2 out, 1 seen; the lost MBT is back at 400 s, 300 s from now
        assert_eq!(s.lines[3], "Enemy armor: 2 of 3 can be out, 1 seen, next in 5 min.");
        assert_eq!(s.text().lines().count(), 4);
    }

    #[test]
    fn sitrep_gives_the_next_flag_odds_and_says_when_it_knows_nothing() {
        let l = layer();
        // nothing set: our first flag is Alpha, certain on both lanes
        let none = BTreeMap::new();
        let inp = SitrepInput { layer: &l, flags: &none, my_team: 1, t: 0.0, field: None, fob_spots: &[], armor: None };
        let s = generate_sitrep(&inp);
        assert_eq!(s.lines[0], "Objective: none active. Next: Alpha 100%.");
        assert_eq!(s.lines[1], "Most enemy: no intel yet.");
        assert_eq!(s.lines[2], "Likely enemy FOB: not found yet.");
        assert_eq!(s.lines[3], "Enemy armor: unknown.");
        // Alpha ours: the next step is Bravo (north, 1/2) or one of C's two zones (south, 1/4 each)
        let flags = BTreeMap::from([(point_key("A", "Alpha"), FlagState::Ours)]);
        let inp = SitrepInput { flags: &flags, ..inp };
        assert_eq!(generate_sitrep(&inp).lines[0], "Objective: none active. Next: Bravo 50%, Charlie 25%, Delta 25%.");
        // a unit with no heavy armor
        let light = [row("LTV", 4, 4, 0, vec![])];
        let inp = SitrepInput { armor: Some(&light), ..inp };
        assert_eq!(generate_sitrep(&inp).lines[3], "Enemy armor: none in their unit.");
    }
}
