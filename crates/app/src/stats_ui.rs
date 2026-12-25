//! Standalone Stat Tracker UI (v6.0):
//! - Career totals, medal showcase, and per-kit comparison dashboard (mastery tiers + K/D).
//! - Drop-in spreadsheet folder loader (`stats-import/`) + clipboard/file screenshot ingestion.
//! - Pre-submit review modal so parsed screenshot fields can be verified or corrected before saving.
//! - Breakdowns: last 10 matches form strip, and results by map, game mode, faction matchup, and
//!   play mode, with estimated ticket impact.
//! - `StatsState::open_prefilled` opens the review modal pre-filled from a finished Live match.

use crate::stat_sync::StatSync;
use crate::stats_parse::{parse_screenshot_clipboard, parse_screenshot_file, ParsedScreenshot};
use crate::store::Paths;
use crate::style;
use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, TextureHandle};
use squadprob_core::stats::{
    breakdown_by_gamemode, breakdown_by_map, breakdown_by_matchup, breakdown_by_play_mode,
    compute_career_summary, compute_kit_summaries, compute_medals, estimate_ticket_impact,
    last_n_form, utc_date_from_ms, Breakdown, FormOutcome, FormPoint, KitRole, MasteryTier,
    StatEntry, StatSource,
};

const FORM_LEN: usize = 10;
const TICKET_IMPACT_HINT: &str = "An estimate: +1 per kill and revive, -1 per death, +15 per MBT, +10 per IFV, and +5 per other vehicle. Real ticket values vary by vehicle and layer.";

struct BreakdownsCache {
    key: u64,
    form: Vec<FormPoint>,
    maps: Vec<Breakdown>,
    modes: Vec<Breakdown>,
    matchups: Vec<Breakdown>,
    play_modes: Vec<Breakdown>,
}

pub struct StatsState {
    pub filter_kit: Option<String>,
    pub tab: StatsTab,
    pub review: Option<ReviewModal>,
    pub screenshot_path_input: String,
    pub status_msg: Option<String>,
    breakdowns: Option<BreakdownsCache>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsTab {
    #[default]
    Kits,
    Breakdowns,
    Medals,
    Log,
}

pub struct ReviewModal {
    pub draft: StatEntry,
    pub custom_kit: String,
    pub preview: Option<TextureHandle>,
    pub glyph_hint: String,
    pub note: String,
}

impl Default for StatsState {
    fn default() -> Self {
        Self {
            filter_kit: None,
            tab: StatsTab::Kits,
            review: None,
            screenshot_path_input: String::new(),
            status_msg: None,
            breakdowns: None,
        }
    }
}

impl StatsState {
    pub fn open_screenshot_prompt(&mut self) {
        self.review = Some(ReviewModal {
            draft: StatEntry {
                source: StatSource::Screenshot,
                ..Default::default()
            },
            custom_kit: String::new(),
            preview: None,
            glyph_hint: "Drop a scoreboard PNG/JPG onto this window or click Paste Screenshot below.".into(),
            note: "Waiting for scoreboard screenshot (or fill in fields manually).".into(),
        });
    }

    /// Opens the review modal pre-filled from a finished Live match (`StatEntry::from_live_match`),
    /// assigning the next match ID and today's UTC date when blank.
    pub fn open_prefilled(&mut self, mut draft: StatEntry, existing: &[StatEntry]) {
        if draft.ext_match_id.trim().is_empty() {
            draft.ext_match_id = next_match_id(existing);
        }
        if draft.played_at.trim().is_empty() {
            draft.played_at = utc_date_from_ms(crate::store::wall_ms());
        }
        self.review = Some(ReviewModal {
            draft,
            custom_kit: String::new(),
            preview: None,
            glyph_hint: "Pre-filled from Live mode".into(),
            note: "Check the match details, add your scoreboard numbers, then submit.".into(),
        });
    }
}

pub enum StatsAction {
    BackToWelcome,
}

pub fn ui(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    state: &mut StatsState,
    sync: &StatSync,
    paths: &Paths,
) -> Option<StatsAction> {
    let mut action = None;

    // Accept dragged-and-dropped PNG/JPG/WebP scoreboard screenshots anywhere on the Stat Tracker screen.
    let dropped_img = ctx.input(|i| {
        i.raw.dropped_files.iter().find_map(|f| {
            let p = f.path();
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp").then(|| p.to_path_buf())
        })
    });
    if let Some(path) = dropped_img {
        match parse_screenshot_file(&path) {
            Ok(parsed) => open_review_modal(ctx, state, parsed),
            Err(e) => state.status_msg = Some(e),
        }
    }

    // Header bar
    ui.horizontal(|ui| {
        if ui.button("‹ Back").clicked() {
            action = Some(StatsAction::BackToWelcome);
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Stat Tracker").font(style::logo_font(22.0)).color(style::ACCENT));

        let st = sync.status.lock().clone();
        let sync_text = if st.busy {
            "Syncing...".to_string()
        } else if let Some(err) = &st.error {
            format!("Offline ({} pending): {err}", st.pending)
        } else if st.pending > 0 {
            format!("{} pending upload", st.pending)
        } else {
            "Synced".to_string()
        };
        let sync_col = if st.error.is_some() { Color32::from_rgb(235, 110, 85) } else { style::TEXT_DIM };
        ui.label(RichText::new(sync_text).size(12.0).color(sync_col));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("+ Manual Entry").clicked() {
                state.review = Some(ReviewModal {
                    draft: StatEntry {
                        ext_match_id: next_match_id(&sync.snapshot()),
                        source: StatSource::Manual,
                        ..Default::default()
                    },
                    custom_kit: String::new(),
                    preview: None,
                    glyph_hint: "Manual entry".into(),
                    note: "Fill in your round stats and submit.".into(),
                });
            }
            if ui.button("Paste Screenshot").clicked() {
                match parse_screenshot_clipboard() {
                    Ok(parsed) => open_review_modal(ctx, state, parsed),
                    Err(e) => state.status_msg = Some(e),
                }
            }
            if ui
                .button("Scan Import Folder")
                .on_hover_text(format!("Reads .csv / .tsv spreadsheets from {}", paths.stats_import().display()))
                .clicked()
            {
                let rep = sync.import_folder();
                state.status_msg = Some(format!(
                    "Scanned {} file(s): added {}, skipped {} duplicate(s){}",
                    rep.files_scanned,
                    rep.added.len(),
                    rep.skipped_duplicates,
                    if rep.errors.is_empty() {
                        String::new()
                    } else {
                        format!(" ({} error(s))", rep.errors.len())
                    }
                ));
            }
        });
    });

    // Screenshot path quick loader + drop hint
    ui.horizontal(|ui| {
        ui.label(RichText::new("Screenshot file:").size(12.0).color(style::TEXT_DIM));
        ui.add(
            egui::TextEdit::singleline(&mut state.screenshot_path_input)
                .desired_width(340.0)
                .hint_text("Drop a scoreboard PNG/JPG here, paste, or enter path..."),
        );
        if ui.button("Parse Screenshot").clicked() && !state.screenshot_path_input.trim().is_empty() {
            let p = std::path::PathBuf::from(state.screenshot_path_input.trim());
            match parse_screenshot_file(&p) {
                Ok(parsed) => open_review_modal(ctx, state, parsed),
                Err(e) => state.status_msg = Some(e),
            }
        }
        ui.label(
            RichText::new(format!("Import dir: {}", paths.stats_import().display()))
                .size(11.0)
                .color(style::TEXT_DIM),
        );
    });

    if let Some(msg) = &state.status_msg {
        ui.label(RichText::new(msg).size(12.0).color(style::ACCENT));
    }

    ui.separator();

    let entries = sync.snapshot();
    let career = compute_career_summary(&entries);
    let kits = compute_kit_summaries(&entries);
    let medals = compute_medals(&entries);
    let earned_count = medals.iter().filter(|m| m.earned).count();

    // Career summary strip
    ui.horizontal(|ui| {
        stat_pill(ui, "Matches", &career.matches.to_string());
        stat_pill(ui, "Kills", &career.kills.to_string());
        stat_pill(ui, "Downs", &career.downs.to_string());
        stat_pill(ui, "Deaths", &career.deaths.to_string());
        stat_pill(ui, "K/D", &format!("{:.2}", career.kd));
        stat_pill(ui, "Revives", &career.revives.to_string());
        stat_pill(ui, "Medals", &format!("{earned_count}/{}", medals.len()));
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.selectable_value(&mut state.tab, StatsTab::Kits, "Kit Breakdown");
        ui.selectable_value(&mut state.tab, StatsTab::Breakdowns, "Breakdowns");
        ui.selectable_value(&mut state.tab, StatsTab::Medals, "Medals & Ranks");
        ui.selectable_value(&mut state.tab, StatsTab::Log, format!("Match Log ({})", entries.len()));
    });
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| match state.tab {
        StatsTab::Kits => {
            if kits.is_empty() {
                ui.label(
                    RichText::new("No stats logged yet. Drop a CSV/TSV into stats-import/, paste a scoreboard screenshot, or click + Manual Entry.")
                        .color(style::TEXT_DIM),
                );
            } else {
                egui::Grid::new("kit_breakdown_grid").striped(true).spacing([18.0, 6.0]).show(ui, |ui| {
                    for h in ["Kit", "Rank", "Matches", "Kills", "Deaths", "K/D", "Avg Kills", "Avg Revives", "Avg Score"] {
                        ui.label(RichText::new(h).strong().color(style::ACCENT));
                    }
                    ui.label(RichText::new("Avg Est. Impact").strong().color(style::ACCENT))
                        .on_hover_text(TICKET_IMPACT_HINT);
                    ui.end_row();
                    for k in &kits {
                        ui.label(k.kit.label());
                        ui.label(RichText::new(k.tier.label()).color(tier_color(k.tier)));
                        ui.label(k.matches.to_string());
                        ui.label(k.kills.to_string());
                        ui.label(k.deaths.to_string());
                        ui.label(format!("{:.2}", k.kd));
                        ui.label(format!("{:.1}", k.avg_kills));
                        ui.label(format!("{:.1}", k.avg_revives));
                        ui.label(format!("{:.0}", k.avg_score));
                        impact_label(ui, k.avg_ticket_impact, 1).on_hover_text(TICKET_IMPACT_HINT);
                        ui.end_row();
                    }
                });
            }
        }
        StatsTab::Breakdowns => breakdowns_ui(ui, state, &entries),
        StatsTab::Medals => {
            for m in &medals {
                ui.horizontal(|ui| {
                    let badge = if m.earned { "[EARNED]" } else { "[LOCKED]" };
                    let col = if m.earned { style::ACCENT } else { style::TEXT_DIM };
                    ui.label(RichText::new(badge).strong().color(col));
                    ui.label(RichText::new(format!("[{}] {}", m.category, m.name)).strong());
                    ui.label(RichText::new(&m.description).color(style::TEXT_DIM));
                    ui.label(RichText::new(format!("({})", m.progress)).size(12.0).color(col));
                });
                ui.add_space(4.0);
            }
        }
        StatsTab::Log => {
            let mut to_delete: Option<String> = None;
            egui::Grid::new("stat_log_grid").striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                for h in ["ID", "Date", "Server", "Layer", "Matchup", "W/L", "Kit", "Mode", "R/I/K/D", "Veh", "Score"] {
                    ui.label(RichText::new(h).strong().color(style::ACCENT));
                }
                ui.label(RichText::new("Est. Impact").strong().color(style::ACCENT))
                    .on_hover_text(TICKET_IMPACT_HINT);
                for h in ["Source", ""] {
                    ui.label(RichText::new(h).strong().color(style::ACCENT));
                }
                ui.end_row();
                for e in &entries {
                    ui.label(&e.ext_match_id);
                    ui.label(&e.played_at);
                    ui.label(&e.server);
                    ui.label(&e.layer);
                    ui.label(&e.matchup);
                    let wl = match e.win {
                        Some(true) => "W",
                        Some(false) => "L",
                        None => "-",
                    };
                    ui.label(wl);
                    ui.label(e.kit.label());
                    ui.label(&e.play_mode);
                    ui.label(format!("{}/{}/{}/{}", e.revives, e.downs, e.kills, e.deaths));
                    ui.label(format!("{}/{}/{}", e.mbt, e.ifv, e.other_vehicles));
                    ui.label(e.total_score.to_string());
                    impact_label(ui, estimate_ticket_impact(e), 0).on_hover_text(TICKET_IMPACT_HINT);
                    ui.label(e.source.label());
                    if ui.push_id(&e.id, |ui| ui.small_button("Delete").clicked()).inner {
                        to_delete = Some(e.id.clone());
                    }
                    ui.end_row();
                }
            });
            if let Some(id) = to_delete {
                sync.delete_entry(&id);
            }
        }
    });

    // Pre-submit Review Modal (for manual correction before saving)
    if let Some(modal) = state.review.as_mut() {
        let mut close = false;
        let mut submit = false;
        egui::Window::new("Review Stat Entry Before Submitting")
            .collapsible(false)
            .resizable(true)
            .default_width(820.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(&modal.note).size(12.0).color(style::TEXT_DIM));
                ui.label(RichText::new(&modal.glyph_hint).size(12.0).color(style::ACCENT));
                ui.separator();
                ui.horizontal_top(|ui| {
                    if let Some(tex) = &modal.preview {
                        let size = tex.resolution_vec2();
                        let scale = (420.0 / size.x.max(1.0)).min(1.0);
                        ui.image((tex.id(), size * scale));
                        ui.add_space(12.0);
                    }
                    ui.vertical(|ui| {
                        egui::Grid::new("review_fields").spacing([10.0, 6.0]).show(ui, |ui| {
                            if modal.draft.ext_match_id.trim().is_empty() {
                                modal.draft.ext_match_id = next_match_id(&entries);
                            }
                            ui.label("Match ID:");
                            ui.text_edit_singleline(&mut modal.draft.ext_match_id);
                            ui.end_row();

                            ui.label("Date:");
                            ui.text_edit_singleline(&mut modal.draft.played_at);
                            ui.end_row();

                            ui.label("Server:");
                            let servers = collect_options(
                                &entries,
                                |e| &e.server,
                                &["NPF1", "NPF2", "GE", "EP", "BAJA:SD", "[1stMD]"],
                            );
                            combo_or_custom(ui, "review_server_combo", &mut modal.draft.server, &servers);
                            ui.end_row();

                            ui.label("Layer / Map:");
                            let layers = collect_options(
                                &entries,
                                |e| &e.layer,
                                &[
                                    "Yehorivka RAAS v1",
                                    "Gorodok RAAS v1",
                                    "Narva RAAS v1",
                                    "Mutaha RAAS v1",
                                    "Fallujah RAAS v1",
                                    "Manicouagan RAAS v1",
                                    "Goose Bay RAAS v1",
                                    "Black Coast RAAS v1",
                                    "Sanxian Islands RAAS v1",
                                    "Mestia RAAS v1",
                                ],
                            );
                            combo_or_custom(ui, "review_layer_combo", &mut modal.draft.layer, &layers);
                            ui.end_row();

                            ui.label("Game Mode:");
                            let game_modes = collect_options(
                                &entries,
                                |e| &e.gamemode,
                                &["RAAS", "AAS", "Invasion", "Territory Control", "Skirmish", "Destruction", "Insurgency", "Seed"],
                            );
                            combo_or_custom(ui, "review_gamemode_combo", &mut modal.draft.gamemode, &game_modes);
                            ui.end_row();

                            ui.label("Result:");
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut modal.draft.win, Some(true), "Win");
                                ui.selectable_value(&mut modal.draft.win, Some(false), "Loss");
                                ui.selectable_value(&mut modal.draft.win, None, "No result");
                            });
                            ui.end_row();

                            ui.label("Matchup (Friendly vs Enemy):");
                            ui.horizontal(|ui| {
                                let factions = [
                                    "ADF", "BAF", "CAF", "IMF", "INS", "MEA", "PLA", "PLAAGF",
                                    "PLANMC", "RGF", "TLF", "USA", "USMC", "VDV", "WPMC",
                                ];
                                if modal.draft.friendly_faction.is_empty() && modal.draft.matchup.contains(" vs ") {
                                    if let Some((a, b)) = modal.draft.matchup.split_once(" vs ") {
                                        modal.draft.friendly_faction = a.trim().to_string();
                                        modal.draft.enemy_faction = b.trim().to_string();
                                    }
                                }
                                let mut changed = false;
                                egui::ComboBox::from_id_salt("review_friendly_combo")
                                    .selected_text(if modal.draft.friendly_faction.is_empty() {
                                        "Friendly"
                                    } else {
                                        modal.draft.friendly_faction.as_str()
                                    })
                                    .width(110.0)
                                    .show_ui(ui, |ui| {
                                        for f in factions {
                                            if ui.selectable_value(&mut modal.draft.friendly_faction, f.to_string(), f).changed() {
                                                changed = true;
                                            }
                                        }
                                    });
                                ui.label("vs");
                                egui::ComboBox::from_id_salt("review_enemy_combo")
                                    .selected_text(if modal.draft.enemy_faction.is_empty() {
                                        "Enemy"
                                    } else {
                                        modal.draft.enemy_faction.as_str()
                                    })
                                    .width(110.0)
                                    .show_ui(ui, |ui| {
                                        for f in factions {
                                            if ui.selectable_value(&mut modal.draft.enemy_faction, f.to_string(), f).changed() {
                                                changed = true;
                                            }
                                        }
                                    });
                                if changed
                                    && !modal.draft.friendly_faction.is_empty()
                                    && !modal.draft.enemy_faction.is_empty()
                                {
                                    modal.draft.matchup = format!(
                                        "{} vs {}",
                                        modal.draft.friendly_faction, modal.draft.enemy_faction
                                    );
                                }
                            });
                            ui.end_row();

                            ui.label("Play Mode:");
                            let modes = collect_options(
                                &entries,
                                |e| &e.play_mode,
                                &["Attack", "Defense", "FLEX", "Armor", "Recon", "QRF"],
                            );
                            combo_or_custom(ui, "review_mode_combo", &mut modal.draft.play_mode, &modes);
                            ui.end_row();

                            ui.label("Role / Kit:");
                            egui::ComboBox::from_id_salt("review_kit_combo")
                                .selected_text(modal.draft.kit.label())
                                .show_ui(ui, |ui| {
                                    for k in KitRole::STANDARD {
                                        ui.selectable_value(&mut modal.draft.kit, k.clone(), k.label());
                                    }
                                });
                            ui.end_row();

                            num_row(ui, "Revives (R):", &mut modal.draft.revives);
                            num_row(ui, "Incaps (I):", &mut modal.draft.downs);
                            num_row(ui, "Kills (K):", &mut modal.draft.kills);
                            num_row(ui, "Deaths (D):", &mut modal.draft.deaths);
                            num_row(ui, "MBT:", &mut modal.draft.mbt);
                            num_row(ui, "IFV:", &mut modal.draft.ifv);
                            num_row(ui, "Other Vehicles:", &mut modal.draft.other_vehicles);
                            let mut score_changed = false;
                            score_changed |= num_row_changed(ui, "Combat (ATT):", &mut modal.draft.combat_score);
                            score_changed |= num_row_changed(ui, "Teamwork (TEAM):", &mut modal.draft.teamwork_score);
                            score_changed |= num_row_changed(ui, "Objective (OBJ):", &mut modal.draft.objective_score);
                            if score_changed {
                                modal.draft.total_score =
                                    modal.draft.combat_score + modal.draft.teamwork_score + modal.draft.objective_score;
                            }
                            ui.label("Total Score (auto):");
                            ui.label(RichText::new(modal.draft.total_score.to_string()).strong().color(style::ACCENT));
                            ui.end_row();

                            ui.label("Est. ticket impact:");
                            impact_label(ui, estimate_ticket_impact(&modal.draft), 0).on_hover_text(TICKET_IMPACT_HINT);
                            ui.end_row();

                            ui.label("Notes:");
                            ui.text_edit_singleline(&mut modal.draft.notes);
                            ui.end_row();
                        });
                    });
                });
                ui.separator();
                let mut paste_now = false;
                ui.horizontal(|ui| {
                    if ui.button("Submit Stat").clicked() {
                        submit = true;
                    }
                    if ui.button("Paste Screenshot").clicked() {
                        paste_now = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
                if paste_now {
                    match parse_screenshot_clipboard() {
                        Ok(parsed) => {
                            let (w, h, bytes) = parsed.preview_rgba;
                            let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &bytes);
                            let tex = ctx.load_texture("stat_screenshot_preview", img, egui::TextureOptions::LINEAR);
                            modal.draft = parsed.draft;
                            modal.preview = Some(tex);
                            modal.glyph_hint = parsed.glyph_hint;
                            modal.note = parsed.ocr_note;
                        }
                        Err(e) => state.status_msg = Some(e),
                    }
                }
            });

        if submit {
            let mut entry = modal.draft.clone();
            if entry.total_score == 0 {
                entry.total_score = entry.combat_score + entry.teamwork_score + entry.objective_score;
            }
            match sync.save_entry(entry) {
                Ok(()) => {
                    state.status_msg = Some("Stat entry saved & queued for server sync.".into());
                    close = true;
                }
                Err(e) => state.status_msg = Some(format!("Save failed: {e}")),
            }
        }
        if close {
            state.review = None;
        }
    }

    action
}

fn open_review_modal(ctx: &egui::Context, state: &mut StatsState, parsed: ParsedScreenshot) {
    let (w, h, bytes) = parsed.preview_rgba;
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &bytes);
    let tex = ctx.load_texture("stat_screenshot_preview", img, egui::TextureOptions::LINEAR);
    state.review = Some(ReviewModal {
        draft: parsed.draft,
        custom_kit: String::new(),
        preview: Some(tex),
        glyph_hint: parsed.glyph_hint,
        note: parsed.ocr_note,
    });
}

fn next_match_id(entries: &[StatEntry]) -> String {
    let max_num = entries
        .iter()
        .filter_map(|e| e.ext_match_id.trim().trim_start_matches('#').parse::<u32>().ok())
        .max()
        .unwrap_or(99);
    format!("#{}", max_num.max(99) + 1)
}

fn collect_options(entries: &[StatEntry], get: impl Fn(&StatEntry) -> &str, defaults: &[&str]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for d in defaults {
        set.insert((*d).to_string());
    }
    for e in entries {
        let v = get(e).trim();
        if !v.is_empty() {
            set.insert(v.to_string());
        }
    }
    set.into_iter().collect()
}

fn combo_or_custom(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[String]) {
    let label = if value.trim().is_empty() { "(select)" } else { value.as_str() };
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(240.0)
        .show_ui(ui, |ui| {
            for opt in options {
                ui.selectable_value(value, opt.clone(), opt);
            }
        });
}

fn num_row(ui: &mut egui::Ui, label: &str, val: &mut u32) {
    ui.label(label);
    ui.add(egui::DragValue::new(val).range(0..=99999));
    ui.end_row();
}

fn num_row_changed(ui: &mut egui::Ui, label: &str, val: &mut u32) -> bool {
    ui.label(label);
    let changed = ui.add(egui::DragValue::new(val).range(0..=99999)).changed();
    ui.end_row();
    changed
}

fn stat_pill(ui: &mut egui::Ui, label: &str, value: &str) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_min_width(76.0);
            ui.label(RichText::new(label).size(11.0).color(style::TEXT_DIM));
            ui.label(RichText::new(value).size(16.0).strong().color(style::TEXT));
        });
    });
}

fn tier_color(t: MasteryTier) -> Color32 {
    match t {
        MasteryTier::Recruit => style::TEXT_DIM,
        MasteryTier::Bronze => Color32::from_rgb(205, 127, 50),
        MasteryTier::Silver => Color32::from_rgb(192, 192, 210),
        MasteryTier::Gold => Color32::from_rgb(240, 200, 75),
        MasteryTier::Veteran => Color32::from_rgb(120, 200, 255),
        MasteryTier::Ace => style::ACCENT,
    }
}

fn breakdowns_key(entries: &[StatEntry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    entries.len().hash(&mut h);
    for e in entries {
        e.id.hash(&mut h);
        e.revision.hash(&mut h);
        e.updated_ms.hash(&mut h);
    }
    h.finish()
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).size(14.0).strong().color(style::TEXT));
    ui.add_space(4.0);
}

fn tickets_text(v: f32, decimals: usize) -> String {
    format!("{:+.*}", decimals, v)
}

fn impact_color(v: f32) -> Color32 {
    if v > 0.0 {
        style::FRIEND_TEXT
    } else if v < 0.0 {
        style::ENEMY_TEXT
    } else {
        style::TEXT_DIM
    }
}

fn impact_label(ui: &mut egui::Ui, v: f32, decimals: usize) -> egui::Response {
    ui.label(RichText::new(tickets_text(v, decimals)).color(impact_color(v)))
}

fn outcome_color(o: FormOutcome) -> Color32 {
    match o {
        FormOutcome::Win => style::FRIEND_TEXT,
        FormOutcome::Loss => style::ENEMY_TEXT,
        FormOutcome::Unknown => style::TEXT_DIM,
    }
}

fn form_summary(form: &[FormPoint]) -> String {
    let count = |o: FormOutcome| form.iter().filter(|f| f.outcome == o).count();
    let parts: Vec<String> = [
        (count(FormOutcome::Win), "W"),
        (count(FormOutcome::Loss), "L"),
        (count(FormOutcome::Unknown), "no result"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, s)| format!("{n} {s}"))
    .collect();
    parts.join(", ")
}

fn match_label(i: usize, ext_id: &str, date: &str) -> String {
    let parts: Vec<&str> = [ext_id.trim(), date.trim()].into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        format!("Match {}", i + 1)
    } else {
        parts.join(" · ")
    }
}

fn win_rate_cell(ui: &mut egui::Ui, rate: Option<f32>) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(56.0, 12.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(r, 2.0, Color32::from_white_alpha(20));
        if let Some(rate) = rate {
            let col = if rate >= 0.5 { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
            let fill = Rect::from_min_size(r.min, vec2(r.width() * rate.clamp(0.0, 1.0), r.height()));
            p.rect_filled(fill, 2.0, col);
            ui.label(format!("{:.0}%", rate * 100.0));
        } else {
            ui.label(RichText::new("-").color(style::TEXT_DIM));
        }
    });
}

fn form_strip(ui: &mut egui::Ui, form: &[FormPoint]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (i, f) in form.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 22.0), Sense::hover());
            let col = outcome_color(f.outcome);
            let p = ui.painter();
            p.rect_filled(rect, 11.0, col.gamma_multiply(if resp.hovered() { 0.6 } else { 0.35 }));
            p.rect_stroke(rect, 11.0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
            p.text(rect.center(), Align2::CENTER_CENTER, f.outcome.letter(), FontId::proportional(13.0), style::TEXT);
            resp.on_hover_ui(|ui| {
                ui.label(RichText::new(match_label(i, &f.ext_match_id, &f.played_at)).strong());
                ui.label(if f.layer.trim().is_empty() { f.map.as_str() } else { f.layer.as_str() });
                ui.horizontal(|ui| {
                    ui.label(&f.kit);
                    ui.label(RichText::new(f.outcome.label()).color(col));
                });
                let kd = if f.deaths == 0 { f.kills as f32 } else { f.kills as f32 / f.deaths as f32 };
                ui.label(format!("K/D {kd:.2} ({} kills, {} deaths)", f.kills, f.deaths));
                if let Some(d) = f.ticket_diff {
                    ui.label(format!("Ticket diff {d:+}"));
                }
                ui.label(
                    RichText::new(format!("Est. ticket impact {}", tickets_text(f.ticket_impact, 0)))
                        .color(impact_color(f.ticket_impact)),
                );
            });
        }
    });
}

fn full_breakdown_table(ui: &mut egui::Ui, id: &str, first: &str, rows: &[Breakdown]) {
    egui::Grid::new(id).striped(true).spacing([14.0, 5.0]).show(ui, |ui| {
        for h in [first, "Matches", "W-L", "Win rate", "Avg ticket diff", "K/D", "Avg OBJ", "Avg TEAM", "Avg ATT"] {
            ui.label(RichText::new(h).strong().color(style::ACCENT));
        }
        ui.label(RichText::new("Est. ticket impact").strong().color(style::ACCENT)).on_hover_text(TICKET_IMPACT_HINT);
        ui.end_row();
        for b in rows {
            ui.label(&b.name);
            ui.label(b.matches.to_string());
            ui.label(format!("{}-{}", b.wins, b.losses));
            win_rate_cell(ui, b.win_rate);
            match b.avg_ticket_diff {
                Some(d) => ui.label(RichText::new(format!("{d:+.0}")).color(impact_color(d))),
                None => ui.label(RichText::new("-").color(style::TEXT_DIM)),
            };
            let kd_col = if b.avg_kd >= 1.0 { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
            ui.label(RichText::new(format!("{:.2}", b.avg_kd)).color(kd_col));
            ui.label(format!("{:.0}", b.avg_obj_score));
            ui.label(format!("{:.0}", b.avg_team_score));
            ui.label(format!("{:.0}", b.avg_attack_score));
            impact_label(ui, b.avg_ticket_impact, 1);
            ui.end_row();
        }
    });
}

fn breakdowns_ui(ui: &mut egui::Ui, state: &mut StatsState, entries: &[StatEntry]) {
    if entries.is_empty() {
        ui.label(RichText::new("Breakdowns appear once you log a match.").color(style::TEXT_DIM));
        return;
    }
    let key = breakdowns_key(entries);
    if state.breakdowns.as_ref().is_none_or(|b| b.key != key) {
        state.breakdowns = Some(BreakdownsCache {
            key,
            form: last_n_form(entries, FORM_LEN),
            maps: breakdown_by_map(entries),
            modes: breakdown_by_gamemode(entries),
            matchups: breakdown_by_matchup(entries),
            play_modes: breakdown_by_play_mode(entries),
        });
    }
    let Some(b) = state.breakdowns.as_ref() else { return };

    section_title(ui, &format!("Last {} matches", b.form.len()));
    let total: f32 = b.form.iter().map(|f| f.ticket_impact).sum();
    ui.horizontal(|ui| {
        ui.label(RichText::new(form_summary(&b.form)).size(12.0).color(style::TEXT_DIM));
        ui.label(RichText::new("·").size(12.0).color(style::TEXT_DIM));
        ui.label(
            RichText::new(format!("Est. ticket impact {} in total", tickets_text(total, 0)))
                .size(12.0)
                .color(impact_color(total)),
        )
        .on_hover_text(TICKET_IMPACT_HINT);
    });
    form_strip(ui, &b.form);
    ui.label(RichText::new("Oldest on the left. Hover a match for details.").size(11.0).color(style::TEXT_DIM));

    section_title(ui, "By map");
    full_breakdown_table(ui, "breakdown_map_grid", "Map", &b.maps);
    section_title(ui, "By game mode");
    full_breakdown_table(ui, "breakdown_mode_grid", "Game mode", &b.modes);
    section_title(ui, "By faction matchup");
    full_breakdown_table(ui, "breakdown_matchup_grid", "Matchup", &b.matchups);
    section_title(ui, "By play mode");
    full_breakdown_table(ui, "breakdown_play_mode_grid", "Play mode", &b.play_modes);
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(date: &str, id: &str, layer: &str, kit: KitRole, kills: u32, deaths: u32, revives: u32) -> StatEntry {
        let mut e = StatEntry {
            played_at: date.into(),
            ext_match_id: id.into(),
            layer: layer.into(),
            matchup: "USA vs RGF".into(),
            kit,
            kills,
            deaths,
            revives,
            total_score: kills * 100 + revives * 50,
            win: Some(kills > deaths),
            ..Default::default()
        };
        e.ensure_id();
        e
    }

    fn log() -> Vec<StatEntry> {
        vec![
            entry("2026-12-02", "#2", "Narva_AAS_v1", KitRole::Medic, 3, 4, 12),
            entry("12/1/2026", "#1", "Gorodok_RAAS_v1", KitRole::Rifleman, 9, 2, 1),
            entry("2026-12-03", "#3", "Gorodok RAAS v1", KitRole::HeavyAntiTank, 5, 0, 0),
        ]
    }

    #[test]
    fn ticket_text_and_form_summary() {
        assert_eq!(tickets_text(12.0, 0), "+12");
        assert_eq!(tickets_text(-3.5, 1), "-3.5");
        let mut entries = log();
        entries[0].win = None;
        assert_eq!(form_summary(&last_n_form(&entries, 10)), "2 W, 1 no result");
        assert_eq!(form_summary(&[]), "");
    }

    #[test]
    fn open_prefilled_fills_match_id_and_date_and_keeps_live_fields() {
        let mut state = StatsState::default();
        let mut existing = log();
        existing[0].ext_match_id = "#120".into();
        let draft = StatEntry::from_live_match("NPF1", "Gorodok_RAAS_v1", "RAAS", "USA", "RGF", Some(false));
        state.open_prefilled(draft, &existing);
        let m = state.review.as_ref().unwrap();
        assert_eq!(m.draft.ext_match_id, "#121");
        assert!(squadprob_core::stats::parse_played_date(&m.draft.played_at).is_some(), "{}", m.draft.played_at);
        assert_eq!(m.draft.played_at.len(), 10);
        assert_eq!(m.draft.matchup, "USA vs RGF");
        assert_eq!(m.draft.win, Some(false));
        assert_eq!(m.draft.source, StatSource::Manual);
        assert!(m.preview.is_none());

        let mut draft = StatEntry::from_live_match("", "Narva_AAS_v1", "", "", "", None);
        draft.ext_match_id = "#7".into();
        draft.played_at = "2026-12-24".into();
        state.open_prefilled(draft, &[]);
        let m = state.review.as_ref().unwrap();
        assert_eq!((m.draft.ext_match_id.as_str(), m.draft.played_at.as_str()), ("#7", "2026-12-24"));
    }

    fn draw_breakdowns(entries: &[StatEntry]) -> StatsState {
        let ctx = egui::Context::default();
        let mut state = StatsState::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 1000.0));
        for step in 0..40 {
            let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let at = if step < 12 {
                egui::pos2(15.0 + step as f32 * 34.0, 50.0)
            } else {
                egui::pos2(20.0 + step as f32 * 30.0, step as f32 * 24.0)
            };
            input.events.push(egui::Event::PointerMoved(at));
            ctx.run_ui(input, |ui| { breakdowns_ui(ui, &mut state, entries); }).textures_delta.clear();
        }
        state
    }

    #[test]
    fn breakdowns_tab_draws_for_empty_one_and_many_matches() {
        assert!(draw_breakdowns(&[]).breakdowns.is_none());
        let one = draw_breakdowns(&log()[..1]);
        assert_eq!(one.breakdowns.as_ref().unwrap().form.len(), 1);

        let many: Vec<StatEntry> = (0..25)
            .map(|i| {
                let mut e = entry(&format!("2026-11-{:02}", i % 28 + 1), &format!("#{i}"), "Narva_AAS_v1", KitRole::Rifleman, i % 9, i % 4, i % 3);
                e.play_mode = if i % 2 == 0 { "Attack".into() } else { "Defense".into() };
                e.ticket_diff = Some(i as i32 * 10 - 100);
                e.mbt = i % 2;
                e
            })
            .collect();
        let many_state = draw_breakdowns(&many);
        let cache = many_state.breakdowns.as_ref().unwrap();
        assert_eq!(cache.form.len(), FORM_LEN);
        assert_eq!(cache.play_modes.len(), 2);
    }
}
