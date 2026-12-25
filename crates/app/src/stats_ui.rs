//! Standalone Stat Tracker UI (v6.0):
//! - Career totals, medal showcase, and per-kit comparison dashboard (mastery tiers + K/D).
//! - Drop-in spreadsheet folder loader (`stats-import/`) + clipboard/file screenshot ingestion.
//! - Pre-submit review modal so parsed screenshot fields can be verified or corrected before saving.

use crate::stat_sync::StatSync;
use crate::stats_parse::{parse_screenshot_clipboard, parse_screenshot_file, ParsedScreenshot};
use crate::store::Paths;
use crate::style;
use egui::{Color32, RichText, TextureHandle};
use squadprob_core::stats::{
    compute_career_summary, compute_kit_summaries, compute_medals, KitRole, MasteryTier, StatEntry, StatSource,
};

pub struct StatsState {
    pub filter_kit: Option<String>,
    pub tab: StatsTab,
    pub review: Option<ReviewModal>,
    pub screenshot_path_input: String,
    pub status_msg: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsTab {
    #[default]
    Kits,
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
                        ui.end_row();
                    }
                });
            }
        }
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
                for h in ["ID", "Date", "Server", "Layer", "Matchup", "W/L", "Kit", "Mode", "R/I/K/D", "Veh", "Score", "Source", ""] {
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
                            num_row(ui, "MBT / IFV / Other:", &mut modal.draft.mbt);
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
