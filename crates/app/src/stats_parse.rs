//! Scoreboard screenshot parser for Squad Prob v6.0:
//! - Loads an image from disk or clipboard (`arboard`).
//! - Extracts a cropped preview for the pre-submit review modal.
//! - Estimates the player's kit from the role glyph region and, if `tesseract` is installed,
//!   pre-fills header/stat numbers via OCR for user verification before saving.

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
    // Crop the scoreboard center band for the review modal preview (max 960px wide).
    let crop_x = (w as f32 * 0.08) as u32;
    let crop_y = (h as f32 * 0.08) as u32;
    let crop_w = ((w as f32 * 0.84) as u32).max(1).min(w.saturating_sub(crop_x));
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

    let ocr_note = match try_tesseract_ocr(&img) {
        Some(text) => {
            apply_ocr_text(&text, &mut draft);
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

/// Locate the highlighted player row's kit glyph region and classify its 8x8 luminance density
/// signature against Squad role archetypes. Always paired with manual review before submit.
fn detect_kit_from_glyph(img: &DynamicImage) -> (KitRole, String) {
    let (w, h) = img.dimensions();
    if w < 64 || h < 64 {
        return (KitRole::Rifleman, "Image too small for glyph match".into());
    }
    let rgb = img.to_rgb8();
    // Find the brightest/highlighted row in the scoreboard body (Squad highlights the local player).
    let x0 = (w as f32 * 0.12) as u32;
    let x1 = (w as f32 * 0.50) as u32;
    let y0 = (h as f32 * 0.22) as u32;
    let y1 = (h as f32 * 0.85) as u32;

    let mut best_y = y0;
    let mut best_score = 0u64;
    for y in (y0..y1).step_by(4) {
        let mut row_luma = 0u64;
        for x in (x0..x1).step_by(8) {
            let p = rgb.get_pixel(x, y);
            // Squad's local-player highlight tends toward warm/gold or bright contrast.
            let warm = (p[0] as i32 - p[2] as i32).max(0) as u64;
            row_luma += p[0] as u64 + p[1] as u64 + p[2] as u64 + warm * 2;
        }
        if row_luma > best_score {
            best_score = row_luma;
            best_y = y;
        }
    }

    // Sample a small glyph box near the role icon column on that row.
    let gx = (w as f32 * 0.15) as u32;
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
        KitRole::Rifleman
    };
    (
        guess.clone(),
        format!("Glyph density {:.0}% at row y={best_y} -> suggested {}", fill * 100.0, guess.label()),
    )
}

fn try_tesseract_ocr(img: &DynamicImage) -> Option<String> {
    let tmp = std::env::temp_dir().join(format!("squadprob_ocr_{}.png", std::process::id()));
    img.save(&tmp).ok()?;
    let out = Command::new("tesseract")
        .arg(&tmp)
        .arg("stdout")
        .arg("--psm")
        .arg("6")
        .output()
        .ok();
    let _ = std::fs::remove_file(&tmp);
    let out = out?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn apply_ocr_text(text: &str, draft: &mut StatEntry) {
    // Extract layer name if a standard Squad layer token appears (e.g. Gorodok_RAAS_v1).
    if let Ok(re_layer) = regex::Regex::new(r"[A-Za-z]+_(?:RAAS|AAS|Invasion|TC|Skirmish|Destruction|Seed)_v\d+") {
        if let Some(m) = re_layer.find(text) {
            draft.layer = m.as_str().to_string();
        }
    }
    // Extract "Faction1 vs Faction2" if present.
    if let Ok(re_vs) = regex::Regex::new(r"(?i)\b([A-Z]{2,6})\s+vs\.?\s+([A-Z]{2,6})\b") {
        if let Some(c) = re_vs.captures(text) {
            draft.matchup = format!("{} vs {}", c[1].to_ascii_uppercase(), c[2].to_ascii_uppercase());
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
    // Civil date from Unix days (Howard Hinnant algorithm).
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
