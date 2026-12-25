//! Scoreboard screenshot parser for Squad Prob:
//! - Loads an image from disk or clipboard (`arboard`).
//! - Extracts a cropped preview for the pre-submit review modal.
//! - Uses Windows' built-in WinRT OCR (`Windows.Media.Ocr`) on Windows (or `tesseract` on Linux/macOS)
//!   to extract `Tickets Remaining`, factions (`Matchup`, `W/L`, `Ticket Diff`), `Server`,
//!   `Gamemode`, `Layer`, and the player's 9-column scoreboard row (`R`, `Heal`, `I`, `K`, `D`,
//!   `Veh`, `OBJ`, `TEAM`, `ATT`) with automatic `Total Score` calculation.

use image::{DynamicImage, GenericImageView, RgbaImage};
use squadprob_core::stats::{KitRole, StatEntry, StatSource, STAT_SCHEMA_VERSION};
use std::path::Path;
use std::process::Command;

pub struct ParsedScreenshot {
    pub draft: StatEntry,
    pub preview_rgba: (usize, usize, Vec<u8>),
    pub glyph_hint: String,
    pub ocr_note: String,
}

pub fn parse_screenshot_file(path: &Path) -> Result<ParsedScreenshot, String> {
    let img = image::open(path).map_err(|e| format!("Could not open image: {e}"))?;
    let date_hint = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(format_system_date)
        .unwrap_or_else(today_iso);
    Ok(analyze_image(img, date_hint))
}

pub fn parse_screenshot_clipboard() -> Result<ParsedScreenshot, String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| format!("Clipboard unavailable: {e}"))?;
    let img_data = cb.get_image().map_err(|e| format!("No image in clipboard: {e}"))?;
    let rgba = RgbaImage::from_raw(img_data.width as u32, img_data.height as u32, img_data.bytes.into_owned())
        .ok_or_else(|| "Invalid clipboard image buffer".to_string())?;
    Ok(analyze_image(DynamicImage::ImageRgba8(rgba), today_iso()))
}

fn analyze_image(img: DynamicImage, date_hint: String) -> ParsedScreenshot {
    let (w, h) = img.dimensions();
    let crop_x = (w as f32 * 0.04) as u32;
    let crop_y = (h as f32 * 0.12) as u32;
    let crop_w = ((w as f32 * 0.92) as u32).max(1).min(w.saturating_sub(crop_x));
    let crop_h = ((h as f32 * 0.84) as u32).max(1).min(h.saturating_sub(crop_y));
    let cropped = img.crop_imm(crop_x, crop_y, crop_w, crop_h);
    let preview = if cropped.width() > 960 {
        let nh = (cropped.height() as f32 * (960.0 / cropped.width() as f32)).round() as u32;
        cropped.resize_exact(960, nh.max(1), image::imageops::FilterType::Triangle)
    } else {
        cropped
    };
    let rgba = preview.to_rgba8();
    let preview_rgba = (rgba.width() as usize, rgba.height() as usize, rgba.into_raw());

    let (kit, glyph_hint) = detect_kit_from_glyph(&img);

    let mut draft = StatEntry {
        schema_version: STAT_SCHEMA_VERSION,
        played_at: date_hint,
        kit,
        source: StatSource::Screenshot,
        ..Default::default()
    };

    let ocr_note = match run_ocr_regions(&img) {
        Some(text) => {
            apply_scoreboard_ocr(&text, &mut draft);
            draft.total_score = draft.combat_score + draft.teamwork_score + draft.objective_score;
            "OCR pre-filled fields from screenshot (review & correct before submitting).".to_string()
        }
        None => "Screenshot loaded. Verify role glyph and enter/confirm your scoreboard numbers.".to_string(),
    };

    ParsedScreenshot {
        draft,
        preview_rgba,
        glyph_hint,
        ocr_note,
    }
}

/// Locate the player row's kit glyph region and estimate its role archetype.
fn detect_kit_from_glyph(img: &DynamicImage) -> (KitRole, String) {
    let (w, h) = img.dimensions();
    if w < 64 || h < 64 {
        return (KitRole::Rifleman, "Image too small for glyph match".into());
    }
    let rgb = img.to_rgb8();
    let x0 = (w as f32 * 0.12) as u32;
    let x1 = (w as f32 * 0.50) as u32;
    let y0 = (h as f32 * 0.25) as u32;
    let y1 = (h as f32 * 0.85) as u32;

    let mut best_y = y0;
    let mut best_score = 0u64;
    for y in (y0..y1).step_by(4) {
        let mut row_luma = 0u64;
        for x in (x0..x1).step_by(8) {
            let p = rgb.get_pixel(x, y);
            let warm = (p[0] as i32 - p[2] as i32).max(0) as u64;
            row_luma += p[0] as u64 + p[1] as u64 + p[2] as u64 + warm * 2;
        }
        if row_luma > best_score {
            best_score = row_luma;
            best_y = y;
        }
    }

    let gx = (w as f32 * 0.17) as u32;
    let gy = best_y.saturating_sub(12);
    let gw = 24.min(w.saturating_sub(gx)).max(1);
    let gh = 24.min(h.saturating_sub(gy)).max(1);
    let mut bright = 0u32;
    let mut total = 0u32;
    for y in gy..gy + gh {
        for x in gx..gx + gw {
            let p = rgb.get_pixel(x, y);
            let luma = (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10;
            if luma > 165 {
                bright += 1;
            }
            total += 1;
        }
    }
    let fill = bright as f32 / total.max(1) as f32;
    let guess = if fill > 0.42 {
        KitRole::HeavyAntiTank
    } else if fill > 0.30 {
        KitRole::SquadLeader
    } else if fill > 0.20 {
        KitRole::Medic
    } else {
        KitRole::LightAntiTank
    };
    (
        guess.clone(),
        format!("Glyph density {:.0}% at row y={best_y} -> suggested {}", fill * 100.0, guess.label()),
    )
}

fn run_ocr_regions(img: &DynamicImage) -> Option<String> {
    let tmp = std::env::temp_dir().join(format!("squadprob_ocr_{}.png", std::process::id()));
    img.save(&tmp).ok()?;
    let res = run_platform_ocr(&tmp);
    let _ = std::fs::remove_file(&tmp);
    res
}

#[cfg(windows)]
fn run_platform_ocr(img_path: &Path) -> Option<String> {
    let p = img_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]
function Await($WinRtTask, $ResultType) {{
  $netTask = $asTaskGeneric.MakeGenericMethod($ResultType).Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{p}')) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$result.Lines | ForEach-Object {{ $_.Text }}
"#
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(not(windows))]
fn run_platform_ocr(img_path: &Path) -> Option<String> {
    let out = Command::new("tesseract")
        .arg(img_path)
        .arg("stdout")
        .arg("--psm")
        .arg("6")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    (!text.trim().is_empty()).then_some(text)
}

/// Parse Squad scoreboard OCR output into `StatEntry` fields.
pub fn apply_scoreboard_ocr(text: &str, draft: &mut StatEntry) {
    // 1. Layer (e.g. "Yehorivka RAAS v1" or "Gorodok_RAAS_v1")
    let cleaned = text.replace("CURRENT LAYER", " ").replace("CURRENT GAME MODE", " ");
    if let Ok(re_layer) = regex::Regex::new(r"(?i)([A-Za-z][A-Za-z']*(?:[_\s][A-Za-z][A-Za-z']*){0,2})[_\s]+(RAAS|AAS|Invasion|TC|Skirmish|Destruction|Seed)[_\s]+(v\d+)") {
        if let Some(c) = re_layer.captures(&cleaned) {
            let map = c[1].trim();
            let mode = c[2].trim().to_ascii_uppercase();
            let ver = c[3].trim();
            draft.gamemode = mode.clone();
            draft.layer = format!("{map} {mode} {ver}");
        }
    }

    // 2. Tickets Remaining: Team 1 vs Team 2
    if let Ok(re_tix) = regex::Regex::new(r"(?i)Tickets\s+Remaining:\s*(\d+)") {
        let vals: Vec<i32> = re_tix
            .captures_iter(text)
            .filter_map(|c| c[1].parse::<i32>().ok())
            .collect();
        if vals.len() >= 2 {
            draft.friendly_tickets = Some(vals[0]);
            draft.enemy_tickets = Some(vals[1]);
            draft.ticket_diff = Some(vals[0] - vals[1]);
            draft.win = Some(vals[0] > vals[1]);
        }
    }

    // 3. Factions (common Squad faction codes)
    if let Ok(re_fac) = regex::Regex::new(r"\b(ADF|USA|USMC|RGF|VDV|CAF|BAF|PLA|PLAAGF|PLANMC|INS|IMF|MEA|WPMC|TLF)\b") {
        let facs: Vec<String> = re_fac.find_iter(text).map(|m| m.as_str().to_string()).collect();
        if facs.len() >= 2 {
            draft.friendly_faction = facs[0].clone();
            draft.enemy_faction = facs[1].clone();
            draft.matchup = format!("{} vs {}", facs[0], facs[1]);
        }
    }

    // 4. First 9-number player stat row found (R, Heal, I, K, D, Veh, OBJ, TEAM, ATT)
    if let Ok(re_row) = regex::Regex::new(r"\b(\d{1,3})\s+(\d{1,4})\s+(\d{1,3})\s+(\d{1,3})\s+(\d{1,3})\s+(\d{1,3})\s+(\d{1,5})\s+(\d{1,5})\s+(-?\d{1,5})\b") {
        for line in text.lines() {
            if let Some(c) = re_row.captures(line) {
                draft.revives = c[1].parse().unwrap_or(0);
                // c[2] is healing points
                draft.downs = c[3].parse().unwrap_or(0);
                draft.kills = c[4].parse().unwrap_or(0);
                draft.deaths = c[5].parse().unwrap_or(0);
                draft.other_vehicles = c[6].parse().unwrap_or(0);
                draft.objective_score = c[7].parse().unwrap_or(0);
                draft.teamwork_score = c[8].parse().unwrap_or(0);
                draft.combat_score = c[9].parse::<i32>().unwrap_or(0).max(0) as u32;
                draft.total_score = draft.combat_score + draft.teamwork_score + draft.objective_score;
                break;
            }
        }
    }
}

fn format_system_date(t: std::time::SystemTime) -> Option<String> {
    let secs = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(epoch_secs_to_iso_date(secs))
}

fn today_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    epoch_secs_to_iso_date(secs)
}

fn epoch_secs_to_iso_date(secs: i64) -> String {
    let z = secs.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_squad_scoreboard_ocr_text() {
        let ocr = "\
Tickets Remaining: 98
Tickets Remaining: 0
ADF  USA
bonk 0 0 3 3 4 0 960 0 89
CURRENT GAME MODE RAAS CURRENT LAYER Yehorivka RAAS v1
";
        let mut draft = StatEntry::default();
        apply_scoreboard_ocr(ocr, &mut draft);
        assert_eq!(draft.layer, "Yehorivka RAAS v1");
        assert_eq!(draft.gamemode, "RAAS");
        assert_eq!(draft.matchup, "ADF vs USA");
        assert_eq!(draft.win, Some(true));
        assert_eq!(draft.ticket_diff, Some(98));
        assert_eq!((draft.revives, draft.downs, draft.kills, draft.deaths), (0, 3, 3, 4));
        assert_eq!((draft.objective_score, draft.teamwork_score, draft.combat_score), (960, 0, 89));
        assert_eq!(draft.total_score, 1049);
    }
}
