//! Standalone Stat Tracker UI (v6.0):
//! - Career totals, medal showcase, and per-kit comparison dashboard (mastery tiers + K/D).
//! - Drop-in spreadsheet folder loader (`stats-import/`) + clipboard/file screenshot ingestion.
//! - Pre-submit review modal so parsed screenshot fields can be verified or corrected before saving.
//! - Trends: rolling K/D line, kills and revives bars, map and faction results, and personal records.
//! - Searchable, sortable match log, plus Markdown summary and CSV export.
//! - Breakdowns: last 10 matches form strip, and results by map, game mode, faction matchup and
//!   play mode, with an estimated ticket impact.
//! - `StatsState::open_prefilled` opens the review modal pre-filled from a finished Live match.

use crate::stat_sync::StatSync;
use crate::stats_parse::{parse_screenshot_clipboard, parse_screenshot_file, ParsedScreenshot};
use crate::store::Paths;
use crate::style;
use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, TextureHandle};
use squadprob_core::stats::{
    breakdown_by_faction, breakdown_by_gamemode, breakdown_by_map, breakdown_by_matchup, breakdown_by_play_mode,
    chrono_cmp, compute_career_summary, compute_kit_summaries, compute_medals, compute_streaks, estimate_ticket_impact,
    export_file_stamp, export_stats_csv, format_career_markdown, last_n_form, map_name, rolling_impact_series,
    rolling_kd_series, Breakdown, FormOutcome, FormPoint, ImpactPoint, KdPoint, KitRole, MasteryTier, RecordMatch,
    StatEntry, StatSource, Streaks,
};

pub struct StatsState {
    pub filter_kit: Option<String>,
    pub tab: StatsTab,
    pub review: Option<ReviewModal>,
    pub screenshot_path_input: String,
    pub status_msg: Option<String>,
    pub log_search: String,
    pub log_sort: LogSort,
    pub log_sort_desc: bool,
    /// Matches in the rolling K/D window on the Trends tab.
    pub trend_window: usize,
    trends: Option<TrendsCache>,
    breakdowns: Option<BreakdownsCache>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsTab {
    #[default]
    Kits,
    Trends,
    Breakdowns,
    Medals,
    Log,
}

/// Match log column to sort by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogSort {
    #[default]
    Date,
    Kit,
    Kills,
    Deaths,
    Kd,
    Revives,
    Score,
    Map,
    TicketImpact,
}

impl LogSort {
    /// Numbers and dates start highest first, names A to Z.
    fn starts_descending(self) -> bool {
        !matches!(self, LogSort::Kit | LogSort::Map)
    }
}

const TREND_WINDOWS: [usize; 4] = [3, 5, 10, 20];
/// The kills and revives chart shows this many of the latest matches, so bars stay readable.
const MAX_BARS: usize = 40;
/// Matches on the form strip.
const FORM_LEN: usize = 10;
/// How the estimated ticket impact is worked out (see `estimate_ticket_impact`).
const TICKET_IMPACT_HINT: &str = "An estimate: +1 per kill and revive, -1 per death, +15 per MBT, +10 per IFV and +5 per other vehicle. Real ticket values vary by vehicle and layer.";

/// Breakdowns data, rebuilt only when the entries change.
struct BreakdownsCache {
    key: u64,
    form: Vec<FormPoint>,
    maps: Vec<Breakdown>,
    modes: Vec<Breakdown>,
    matchups: Vec<Breakdown>,
    play_modes: Vec<Breakdown>,
}

/// Trends data, rebuilt only when the entries or the window change.
struct TrendsCache {
    key: u64,
    kd: Vec<KdPoint>,
    impact: Vec<ImpactPoint>,
    maps: Vec<Breakdown>,
    factions: Vec<Breakdown>,
    streaks: Streaks,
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
            log_search: String::new(),
            log_sort: LogSort::Date,
            log_sort_desc: true,
            trend_window: 5,
            trends: None,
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

    /// Opens the review modal pre-filled from a match that just ended in Live mode (see
    /// `StatEntry::from_live_match`), so the player only adds the scoreboard numbers and submits.
    /// A blank match ID gets the next free one, and a blank date today's (UTC).
    pub fn open_prefilled(&mut self, draft: StatEntry, existing: &[StatEntry]) {
        let mut draft = draft;
        if draft.ext_match_id.trim().is_empty() {
            draft.ext_match_id = next_match_id(existing);
        }
        if draft.played_at.trim().is_empty() {
            draft.played_at = today_utc();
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

/// Today's UTC date as "YYYY-MM-DD".
fn today_utc() -> String {
    let stamp = export_file_stamp(crate::store::wall_ms());
    stamp.get(..10).unwrap_or(&stamp).to_string()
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

    let entries = sync.snapshot();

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
                        ext_match_id: next_match_id(&entries),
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
            ui.separator();
            let export_dir = paths.root.join("stats-export");
            if ui
                .add_enabled(!entries.is_empty(), egui::Button::new("Export CSV"))
                .on_hover_text(format!(
                    "Saves every match as a spreadsheet in {}. Put it in {} to load it again.",
                    export_dir.display(),
                    paths.stats_import().display()
                ))
                .on_disabled_hover_text("No matches to export yet")
                .clicked()
            {
                let path = export_dir.join(format!("squadprob-stats-{}.csv", export_file_stamp(crate::store::wall_ms())));
                state.status_msg = Some(match crate::store::atomic_write(&path, export_stats_csv(&entries).as_bytes()) {
                    Ok(()) => format!("Exported {} matches to {}", entries.len(), path.display()),
                    Err(e) => format!("Export failed: {e}"),
                });
            }
            if ui
                .add_enabled(!entries.is_empty(), egui::Button::new("Copy Markdown summary"))
                .on_hover_text("Copies totals, records, kits, maps and factions as Markdown, for Discord or notes")
                .on_disabled_hover_text("No matches to summarize yet")
                .clicked()
            {
                ctx.copy_text(format_career_markdown(&entries));
                state.status_msg = Some("Copied the career summary to the clipboard as Markdown.".into());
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
        ui.selectable_value(&mut state.tab, StatsTab::Trends, "Trends");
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
                    ui.label(RichText::new("Est. ticket impact").strong().color(style::ACCENT))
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
                        impact_label(ui, k.avg_ticket_impact, 1);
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
        StatsTab::Trends => trends_ui(ui, state, &entries),
        StatsTab::Breakdowns => breakdowns_ui(ui, state, &entries),
        StatsTab::Log => {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Search:").color(style::TEXT_DIM));
                ui.add(
                    egui::TextEdit::singleline(&mut state.log_search)
                        .desired_width(280.0)
                        .hint_text("Map, kit, server, faction, date, notes..."),
                );
                if !state.log_search.is_empty() && ui.small_button("Clear").clicked() {
                    state.log_search.clear();
                }
            });
            let words: Vec<String> = state.log_search.split_whitespace().map(str::to_lowercase).collect();
            let mut rows: Vec<&StatEntry> = entries.iter().filter(|e| log_matches(e, &words)).collect();
            sort_log(&mut rows, state.log_sort, state.log_sort_desc);
            if !words.is_empty() {
                ui.label(
                    RichText::new(format!("Showing {} of {} matches", rows.len(), entries.len()))
                        .size(12.0)
                        .color(style::TEXT_DIM),
                );
            }
            ui.add_space(4.0);

            let mut to_delete: Option<String> = None;
            egui::Grid::new("stat_log_grid").striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                let (sort, desc) = (&mut state.log_sort, &mut state.log_sort_desc);
                let plain = |ui: &mut egui::Ui, h: &str| {
                    ui.label(RichText::new(h).strong().color(style::ACCENT));
                };
                plain(ui, "ID");
                sort_header(ui, sort, desc, LogSort::Date, "Date");
                plain(ui, "Server");
                sort_header(ui, sort, desc, LogSort::Map, "Map");
                plain(ui, "Matchup");
                plain(ui, "W/L");
                sort_header(ui, sort, desc, LogSort::Kit, "Kit");
                plain(ui, "Mode");
                sort_header(ui, sort, desc, LogSort::Kills, "Kills");
                sort_header(ui, sort, desc, LogSort::Deaths, "Deaths");
                sort_header(ui, sort, desc, LogSort::Kd, "K/D");
                sort_header(ui, sort, desc, LogSort::Revives, "Revives");
                plain(ui, "Incaps");
                plain(ui, "Veh");
                sort_header(ui, sort, desc, LogSort::Score, "Score");
                sort_header(ui, sort, desc, LogSort::TicketImpact, "Est. tickets");
                plain(ui, "Source");
                plain(ui, "");
                ui.end_row();
                for e in &rows {
                    ui.label(&e.ext_match_id);
                    ui.label(&e.played_at);
                    ui.label(&e.server);
                    ui.label(&e.layer);
                    ui.label(&e.matchup);
                    match e.win {
                        Some(true) => ui.label(RichText::new("W").color(style::FRIEND_TEXT)),
                        Some(false) => ui.label(RichText::new("L").color(style::ENEMY_TEXT)),
                        None => ui.label("-"),
                    };
                    ui.label(e.kit.label());
                    ui.label(&e.play_mode);
                    ui.label(e.kills.to_string());
                    ui.label(e.deaths.to_string());
                    ui.label(format!("{:.2}", e.kd()));
                    ui.label(e.revives.to_string());
                    ui.label(e.downs.to_string());
                    ui.label(format!("{}/{}/{}", e.mbt, e.ifv, e.other_vehicles))
                        .on_hover_text("MBT / IFV / other vehicle kills");
                    ui.label(e.total_score.to_string());
                    impact_label(ui, estimate_ticket_impact(e), 0).on_hover_text(TICKET_IMPACT_HINT);
                    ui.label(e.source.label());
                    if ui.push_id(&e.id, |ui| ui.small_button("Delete").clicked()).inner {
                        to_delete = Some(e.id.clone());
                    }
                    ui.end_row();
                }
            });
            if rows.is_empty() {
                let msg = if entries.is_empty() { "No matches logged yet." } else { "No matches fit the search." };
                ui.label(RichText::new(msg).color(style::TEXT_DIM));
            }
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

                            ui.label("Game mode:");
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

/// Every search word appears somewhere in the match's text fields.
fn log_matches(e: &StatEntry, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let result = match e.win {
        Some(true) => "win",
        Some(false) => "loss",
        None => "",
    };
    let map = map_name(&e.layer);
    let hay = [
        e.played_at.as_str(),
        &e.ext_match_id,
        &e.server,
        &e.layer,
        &map,
        &e.gamemode,
        &e.matchup,
        &e.friendly_faction,
        &e.enemy_faction,
        e.kit.label(),
        &e.play_mode,
        &e.notes,
        e.source.label(),
        result,
    ]
    .join(" ")
    .to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

fn sort_log(rows: &mut [&StatEntry], by: LogSort, desc: bool) {
    rows.sort_by(|a, b| {
        let o = match by {
            LogSort::Date => chrono_cmp(a, b),
            LogSort::Kit => a.kit.label().to_lowercase().cmp(&b.kit.label().to_lowercase()),
            LogSort::Kills => a.kills.cmp(&b.kills),
            LogSort::Deaths => a.deaths.cmp(&b.deaths),
            LogSort::Kd => a.kd().total_cmp(&b.kd()),
            LogSort::Revives => a.revives.cmp(&b.revives),
            LogSort::Score => a.total_score.cmp(&b.total_score),
            LogSort::Map => map_name(&a.layer).to_lowercase().cmp(&map_name(&b.layer).to_lowercase()),
            LogSort::TicketImpact => estimate_ticket_impact(a).total_cmp(&estimate_ticket_impact(b)),
        }
        .then_with(|| chrono_cmp(a, b));
        if desc {
            o.reverse()
        } else {
            o
        }
    });
}

/// A clickable column header: picks the column, or flips the order when it is already picked.
fn sort_header(ui: &mut egui::Ui, sort: &mut LogSort, desc: &mut bool, col: LogSort, label: &str) {
    let on = *sort == col;
    let resp = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let col_text = if on { style::TEXT } else { style::ACCENT };
            let r = ui.add(egui::Label::new(RichText::new(label).strong().color(col_text)).sense(Sense::click()));
            let (arrow, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
            if on {
                let c = arrow.center();
                let pts = if *desc {
                    vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.0)]
                } else {
                    vec![c + vec2(-4.0, 2.5), c + vec2(0.0, -3.0), c + vec2(4.0, 2.5)]
                };
                ui.painter().add(Shape::convex_polygon(pts, style::TEXT, Stroke::NONE));
            }
            r
        })
        .inner
        .on_hover_text(if on { "Click to flip the order" } else { "Click to sort by this column" })
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        if on {
            *desc = !*desc;
        } else {
            *sort = col;
            *desc = col.starts_descending();
        }
    }
}

fn trends_key(entries: &[StatEntry], window: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    window.hash(&mut h);
    for e in entries {
        e.id.hash(&mut h);
        e.revision.hash(&mut h);
        e.updated_ms.hash(&mut h);
    }
    h.finish()
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(15.0).strong().color(style::TEXT));
}

#[derive(Clone, Copy)]
enum Swatch {
    Line,
    Dashed,
    Dot,
    Bar,
}

fn legend(ui: &mut egui::Ui, kind: Swatch, color: Color32, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(16.0, 10.0), Sense::hover());
    let p = ui.painter();
    let c = r.center();
    match kind {
        Swatch::Line => {
            p.line_segment([r.left_center(), r.right_center()], Stroke::new(2.5, color));
        }
        Swatch::Dashed => {
            p.extend(Shape::dashed_line(&[r.left_center(), r.right_center()], Stroke::new(1.0, color), 4.0, 3.0));
        }
        Swatch::Dot => {
            p.circle_filled(c, 3.0, color);
        }
        Swatch::Bar => {
            p.rect_filled(Rect::from_center_size(c, vec2(8.0, 10.0)), 1.0, color);
        }
    }
    ui.label(RichText::new(text).size(12.0).color(style::TEXT_DIM));
    ui.add_space(6.0);
}

/// "#030 · 2026-12-20", or "Match 4" when neither is known.
fn match_label(i: usize, ext_id: &str, date: &str) -> String {
    let parts: Vec<&str> = [ext_id.trim(), date.trim()].into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        format!("Match {}", i + 1)
    } else {
        parts.join(" · ")
    }
}

/// An axis top that is a whole number of gridline steps, with the step.
fn kd_axis(v: f32) -> (f32, f32) {
    let step = if v <= 3.0 {
        0.5
    } else if v <= 8.0 {
        1.0
    } else {
        2.0
    };
    ((v / step).ceil().max(1.0) * step, step)
}

fn chart_frame(ui: &mut egui::Ui, height: f32) -> (Rect, Rect, egui::Response, egui::Painter) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(240.0), height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, style::PANEL_2);
    let plot = Rect::from_min_max(rect.min + vec2(40.0, 12.0), rect.max - vec2(14.0, 24.0));
    (rect, plot, resp, p)
}

fn axis_label(p: &egui::Painter, plot: Rect, y: f32, text: String) {
    p.hline(plot.x_range(), y, Stroke::new(1.0, Color32::from_white_alpha(14)));
    p.text(egui::pos2(plot.left() - 6.0, y), Align2::RIGHT_CENTER, text, FontId::proportional(10.5), style::TEXT_DIM);
}

fn x_end_labels(p: &egui::Painter, plot: Rect, first: String, last: Option<String>) {
    let y = plot.bottom() + 5.0;
    p.text(egui::pos2(plot.left(), y), Align2::LEFT_TOP, first, FontId::proportional(10.5), style::TEXT_DIM);
    if let Some(last) = last {
        p.text(egui::pos2(plot.right(), y), Align2::RIGHT_TOP, last, FontId::proportional(10.5), style::TEXT_DIM);
    }
}

fn result_text(win: Option<bool>) -> (&'static str, Color32) {
    match win {
        Some(true) => ("Win", style::FRIEND_TEXT),
        Some(false) => ("Loss", style::ENEMY_TEXT),
        None => ("No result", style::TEXT_DIM),
    }
}

/// Rolling K/D line over each match's K/D dot, with a K/D 1.0 guide and a hover readout.
fn kd_chart(ui: &mut egui::Ui, pts: &[KdPoint]) {
    let (_, plot, resp, p) = chart_frame(ui, 200.0);
    let n = pts.len();
    let roll_max = pts.iter().map(|q| q.rolling_kd).fold(1.0f32, f32::max);
    let kd_max = pts.iter().map(|q| q.kd).fold(0.0f32, f32::max);
    // One deathless match can read 20 K/D; cap the axis so the rolling line keeps its shape.
    let (top, step) = kd_axis(roll_max.max(kd_max.min(roll_max * 2.5)));
    let x_at = |i: usize| {
        if n <= 1 {
            plot.center().x
        } else {
            plot.left() + plot.width() * i as f32 / (n - 1) as f32
        }
    };
    let y_at = |v: f32| plot.bottom() - plot.height() * (v / top).clamp(0.0, 1.0);

    let mut v = 0.0;
    while v <= top + 1e-3 {
        axis_label(&p, plot, y_at(v), format!("{v:.1}"));
        v += step;
    }
    let one = y_at(1.0);
    p.extend(Shape::dashed_line(
        &[egui::pos2(plot.left(), one), egui::pos2(plot.right(), one)],
        Stroke::new(1.0, style::ACCENT),
        5.0,
        4.0,
    ));

    let dot = Color32::from_gray(150);
    for (i, q) in pts.iter().enumerate() {
        let at = egui::pos2(x_at(i), y_at(q.kd));
        if q.kd > top {
            // Off the top of the chart: a small arrowhead at the edge.
            let pts = vec![at + vec2(-3.5, 4.0), at + vec2(0.0, -1.0), at + vec2(3.5, 4.0)];
            p.add(Shape::convex_polygon(pts, dot, Stroke::NONE));
        } else {
            p.circle_filled(at, 2.5, dot);
        }
    }
    let line: Vec<Pos2> = pts.iter().enumerate().map(|(i, q)| egui::pos2(x_at(i), y_at(q.rolling_kd))).collect();
    if line.len() >= 2 {
        p.add(Shape::line(line, Stroke::new(2.5, style::FRIEND_TEXT)));
    } else if let Some(&only) = line.first() {
        p.circle_filled(only, 3.5, style::FRIEND_TEXT);
    }

    if let (Some(a), Some(b)) = (pts.first(), pts.last()) {
        let last = (n > 1).then(|| match_label(n - 1, &b.ext_match_id, &b.played_at));
        x_end_labels(&p, plot, match_label(0, &a.ext_match_id, &a.played_at), last);
    }

    let Some(hover) = resp.hover_pos() else { return };
    if n == 0 {
        return;
    }
    let i = if n == 1 { 0 } else { (((hover.x - plot.left()) / plot.width()) * (n - 1) as f32).round().clamp(0.0, (n - 1) as f32) as usize };
    let q = &pts[i];
    let x = x_at(i);
    p.vline(x, plot.y_range(), Stroke::new(1.0, Color32::from_white_alpha(60)));
    p.circle_filled(egui::pos2(x, y_at(q.kd)), 3.5, style::TEXT);
    p.circle_stroke(egui::pos2(x, y_at(q.rolling_kd)), 5.0, Stroke::new(1.5, style::TEXT));
    resp.on_hover_ui_at_pointer(|ui| {
        ui.label(RichText::new(match_label(i, &q.ext_match_id, &q.played_at)).strong());
        if !q.layer.is_empty() {
            ui.label(&q.layer);
        }
        let (res, res_col) = result_text(q.win);
        ui.horizontal(|ui| {
            ui.label(&q.kit);
            ui.label(RichText::new(res).color(res_col));
        });
        ui.label(format!("K/D {:.2} ({} kills, {} deaths)", q.kd, q.kills, q.deaths));
        ui.label(RichText::new(format!("Rolling K/D {:.2}", q.rolling_kd)).color(style::FRIEND_TEXT));
    });
}

/// Kills and revives side by side for the latest matches, with a hover readout.
fn impact_chart(ui: &mut egui::Ui, pts: &[ImpactPoint]) {
    let offset = pts.len().saturating_sub(MAX_BARS);
    let shown = &pts[offset..];
    let (_, plot, resp, p) = chart_frame(ui, 170.0);
    let n = shown.len();
    if n == 0 {
        return;
    }
    let max_v = shown.iter().map(|q| q.kills.max(q.revives)).max().unwrap_or(0).max(1);
    let step = if max_v <= 10 {
        2
    } else if max_v <= 25 {
        5
    } else {
        10
    };
    let top = max_v.div_ceil(step) * step;
    let y_at = |v: u32| plot.bottom() - plot.height() * v as f32 / top as f32;
    let mut v = 0;
    while v <= top {
        axis_label(&p, plot, y_at(v), v.to_string());
        v += step;
    }

    let slot = plot.width() / n as f32;
    let bar_w = (slot * 0.34).clamp(1.5, 12.0);
    let hovered = resp
        .hover_pos()
        .filter(|h| plot.x_range().contains(h.x))
        .map(|h| (((h.x - plot.left()) / slot).floor() as usize).min(n - 1));
    for (i, q) in shown.iter().enumerate() {
        let cx = plot.left() + slot * (i as f32 + 0.5);
        if hovered == Some(i) {
            let band = Rect::from_x_y_ranges(cx - slot / 2.0..=cx + slot / 2.0, plot.y_range());
            p.rect_filled(band, 0.0, Color32::from_white_alpha(16));
        }
        let kills = Rect::from_min_max(egui::pos2(cx - bar_w - 0.5, y_at(q.kills)), egui::pos2(cx - 0.5, plot.bottom()));
        let revives =
            Rect::from_min_max(egui::pos2(cx + 0.5, y_at(q.revives)), egui::pos2(cx + bar_w + 0.5, plot.bottom()));
        p.rect_filled(kills, 1.0, style::ENEMY_TEXT);
        p.rect_filled(revives, 1.0, style::FRIEND_TEXT);
    }
    let first = &shown[0];
    let last = &shown[n - 1];
    x_end_labels(
        &p,
        plot,
        match_label(offset, &first.ext_match_id, &first.played_at),
        (n > 1).then(|| match_label(offset + n - 1, &last.ext_match_id, &last.played_at)),
    );

    let Some(i) = hovered else { return };
    let q = &shown[i];
    resp.on_hover_ui_at_pointer(|ui| {
        ui.label(RichText::new(match_label(offset + i, &q.ext_match_id, &q.played_at)).strong());
        if !q.layer.is_empty() {
            ui.label(&q.layer);
        }
        ui.label(&q.kit);
        ui.label(RichText::new(format!("{} kills, {} deaths", q.kills, q.deaths)).color(style::ENEMY_TEXT));
        ui.label(RichText::new(format!("{} revives", q.revives)).color(style::FRIEND_TEXT));
        if q.vehicle_kills > 0 {
            ui.label(format!("{} vehicle kills", q.vehicle_kills));
        }
        ui.label(format!("Score {}", q.score));
    });
}

fn record_card(ui: &mut egui::Ui, title: &str, value: String, detail: String, color: Color32) {
    egui::Frame::new()
        .fill(style::PANEL_2)
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(150.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new(value).size(22.0).strong().color(color));
                ui.label(RichText::new(detail).size(11.0).color(style::TEXT_DIM));
            });
        });
}

fn record_match_card(ui: &mut egui::Ui, title: &str, rec: &Option<RecordMatch>, color: Color32) {
    match rec {
        Some(r) => record_card(ui, title, r.value.to_string(), r.detail(), color),
        None => record_card(ui, title, "-".into(), "None yet".into(), style::TEXT_DIM),
    }
}

/// A small filled bar for a win rate, blue from 50% up and red below.
fn win_rate_cell(ui: &mut egui::Ui, rate: Option<f32>) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(46.0, 7.0), Sense::hover());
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

fn breakdown_table(ui: &mut egui::Ui, id: &str, first: &str, rows: &[Breakdown]) {
    egui::Grid::new(id).striped(true).spacing([14.0, 5.0]).show(ui, |ui| {
        for h in [first, "Matches", "W-L", "Win rate", "K/D", "Avg score"] {
            ui.label(RichText::new(h).strong().color(style::ACCENT));
        }
        ui.end_row();
        for b in rows {
            ui.label(&b.name);
            ui.label(b.matches.to_string());
            ui.label(format!("{}-{}", b.wins, b.losses));
            win_rate_cell(ui, b.win_rate);
            let kd_col = if b.avg_kd >= 1.0 { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
            ui.label(RichText::new(format!("{:.2}", b.avg_kd)).color(kd_col));
            ui.label(format!("{:.0}", b.avg_score));
            ui.end_row();
        }
    });
}

fn trends_ui(ui: &mut egui::Ui, state: &mut StatsState, entries: &[StatEntry]) {
    if entries.is_empty() {
        ui.label(RichText::new("Trends appear once you log a match.").color(style::TEXT_DIM));
        return;
    }

    section_title(ui, "K/D trend");
    ui.horizontal(|ui| {
        ui.label(RichText::new("Rolling K/D over").size(12.0).color(style::TEXT_DIM));
        egui::ComboBox::from_id_salt("trend_window")
            .selected_text(format!("{} matches", state.trend_window))
            .width(110.0)
            .show_ui(ui, |ui| {
                for w in TREND_WINDOWS {
                    ui.selectable_value(&mut state.trend_window, w, format!("{w} matches"));
                }
            });
        ui.add_space(12.0);
        legend(ui, Swatch::Line, style::FRIEND_TEXT, "Rolling K/D");
        legend(ui, Swatch::Dot, Color32::from_gray(150), "Match K/D");
        legend(ui, Swatch::Dashed, style::ACCENT, "K/D 1.0");
    });

    let key = trends_key(entries, state.trend_window);
    if state.trends.as_ref().is_none_or(|t| t.key != key) {
        state.trends = Some(TrendsCache {
            key,
            kd: rolling_kd_series(entries, state.trend_window),
            impact: rolling_impact_series(entries),
            maps: breakdown_by_map(entries),
            factions: breakdown_by_faction(entries),
            streaks: compute_streaks(entries),
        });
    }
    let Some(t) = state.trends.as_ref() else { return };

    kd_chart(ui, &t.kd);

    section_title(ui, "Kills and revives");
    ui.horizontal(|ui| {
        legend(ui, Swatch::Bar, style::ENEMY_TEXT, "Kills");
        legend(ui, Swatch::Bar, style::FRIEND_TEXT, "Revives");
        if t.impact.len() > MAX_BARS {
            ui.label(
                RichText::new(format!("Latest {MAX_BARS} of {} matches", t.impact.len()))
                    .size(12.0)
                    .color(style::TEXT_DIM),
            );
        }
    });
    impact_chart(ui, &t.impact);

    section_title(ui, "Streaks and personal records");
    let s = &t.streaks;
    ui.horizontal_wrapped(|ui| {
        let wins = |n: u32| if n == 1 { "1 win in a row".to_string() } else { format!("{n} wins in a row") };
        record_card(ui, "Current win streak", s.current_win_streak.to_string(), wins(s.current_win_streak), style::FRIEND_TEXT);
        record_card(
            ui,
            "Best win streak",
            s.best_win_streak.to_string(),
            "Matches without a result don't break it".into(),
            style::FRIEND_TEXT,
        );
        record_match_card(ui, "Most kills", &s.best_kills, style::ENEMY_TEXT);
        record_match_card(ui, "Most revives", &s.best_revives, style::FRIEND_TEXT);
        record_match_card(ui, "Most vehicle kills", &s.best_vehicle_kills, style::ACCENT);
    });

    ui.add_space(4.0);
    ui.columns(2, |cols| {
        section_title(&mut cols[0], "By map");
        breakdown_table(&mut cols[0], "trend_map_grid", "Map", &t.maps);
        section_title(&mut cols[1], "By faction");
        breakdown_table(&mut cols[1], "trend_faction_grid", "Faction", &t.factions);
    });
    ui.add_space(8.0);
}

/// "+12" or "-3.5": a signed ticket count with `decimals` places.
fn tickets_text(v: f32, decimals: usize) -> String {
    format!("{:+.*}", decimals, v)
}

/// Blue when the estimate helps our side, red when it hurts.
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

/// "6 W, 3 L, 1 no result", skipping counts of zero.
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

/// One pill per match, oldest on the left: blue W, red L, grey for no result, with a hover readout.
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

/// Results by group with ticket diff, score split and estimated ticket impact.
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
    let key = trends_key(entries, FORM_LEN);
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

    fn ids(rows: &[&StatEntry]) -> Vec<String> {
        rows.iter().map(|e| e.ext_match_id.clone()).collect()
    }

    #[test]
    fn match_log_sorts_by_each_column() {
        let entries = log();
        let mut rows: Vec<&StatEntry> = entries.iter().collect();
        sort_log(&mut rows, LogSort::Date, true);
        assert_eq!(ids(&rows), ["#3", "#2", "#1"]);
        sort_log(&mut rows, LogSort::Date, false);
        assert_eq!(ids(&rows), ["#1", "#2", "#3"]);
        sort_log(&mut rows, LogSort::Kills, true);
        assert_eq!(ids(&rows), ["#1", "#3", "#2"]);
        sort_log(&mut rows, LogSort::Deaths, true);
        assert_eq!(ids(&rows), ["#2", "#1", "#3"]);
        // K/D 0.75, 4.5, and 5 (no deaths).
        sort_log(&mut rows, LogSort::Kd, true);
        assert_eq!(ids(&rows), ["#3", "#1", "#2"]);
        sort_log(&mut rows, LogSort::Revives, true);
        assert_eq!(ids(&rows), ["#2", "#1", "#3"]);
        // Scores 950, 900, 500.
        sort_log(&mut rows, LogSort::Score, true);
        assert_eq!(ids(&rows), ["#1", "#2", "#3"]);
        // Heavy Anti-Tank, Medic, Rifleman.
        sort_log(&mut rows, LogSort::Kit, false);
        assert_eq!(ids(&rows), ["#3", "#2", "#1"]);
        // Both Gorodok layers group together, oldest first, before Narva.
        sort_log(&mut rows, LogSort::Map, false);
        assert_eq!(ids(&rows), ["#1", "#3", "#2"]);
        assert!(LogSort::Kills.starts_descending() && !LogSort::Map.starts_descending());
    }

    #[test]
    fn match_log_search_needs_every_word() {
        let entries = log();
        let find = |q: &str| {
            let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
            entries.iter().filter(|e| log_matches(e, &words)).map(|e| e.ext_match_id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(find(""), ["#2", "#1", "#3"]);
        assert_eq!(find("gorodok"), ["#1", "#3"]);
        assert_eq!(find("Gorodok rifle"), ["#1"]);
        assert_eq!(find("loss"), ["#2"]);
        assert_eq!(find("12/1/2026"), ["#1"]);
        assert!(find("mestia").is_empty());
    }

    /// Draws the Trends tab headless, sweeping the pointer over it so the hover readouts run too.
    fn draw_trends(entries: &[StatEntry]) -> StatsState {
        let ctx = egui::Context::default();
        let mut state = StatsState::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 1000.0));
        for step in 0..30 {
            let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let at = egui::pos2(20.0 + step as f32 * 39.0, 10.0 + step as f32 * 33.0);
            input.events.push(egui::Event::PointerMoved(at));
            ctx.run_ui(input, |ui| { trends_ui(ui, &mut state, entries); }).textures_delta.clear();
        }
        state
    }

    #[test]
    fn trends_tab_draws_for_empty_one_and_many_matches() {
        assert!(draw_trends(&[]).trends.is_none());
        let one = draw_trends(&log()[..1]);
        assert_eq!(one.trends.as_ref().unwrap().kd.len(), 1);

        // More matches than the bar chart shows, with an outlier K/D above the axis cap.
        let mut many: Vec<StatEntry> = (0..55)
            .map(|i| entry(&format!("2026-11-{:02}", i % 28 + 1), &format!("#{i}"), "Narva_AAS_v1", KitRole::Rifleman, i % 9, i % 4, i % 3))
            .collect();
        many.push(entry("2026-11-30", "#99", "Mestia", KitRole::Sniper, 30, 0, 0));
        let st = draw_trends(&many);
        let t = st.trends.as_ref().unwrap();
        assert_eq!(t.kd.len(), 56);
        assert_eq!(t.maps.len(), 2);
    }

    #[test]
    fn trends_cache_rebuilds_when_entries_or_window_change() {
        let entries = log();
        let a = trends_key(&entries, 5);
        assert_eq!(a, trends_key(&entries, 5));
        assert_ne!(a, trends_key(&entries, 10));
        let mut edited = entries.clone();
        edited[0].revision += 1;
        assert_ne!(a, trends_key(&edited, 5));
        assert_ne!(a, trends_key(&entries[..2], 5));
    }

    #[test]
    fn match_log_sorts_by_estimated_ticket_impact() {
        let entries = log();
        let mut rows: Vec<&StatEntry> = entries.iter().collect();
        // #2: 3 - 4 + 12 = 11, #1: 9 - 2 + 1 = 8, #3: 5 - 0 + 0 = 5.
        sort_log(&mut rows, LogSort::TicketImpact, true);
        assert_eq!(ids(&rows), ["#2", "#1", "#3"]);
        assert!(LogSort::TicketImpact.starts_descending());
    }

    #[test]
    fn ticket_text_and_form_summary() {
        assert_eq!(tickets_text(12.0, 0), "+12");
        assert_eq!(tickets_text(-3.5, 1), "-3.5");
        assert_eq!(tickets_text(10.0 / 3.0, 1), "+3.3");
        let mut entries = log();
        entries[0].win = None;
        // Play order #1 W, #2 no result, #3 W.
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

        // A given match ID and date are kept.
        let mut draft = StatEntry::from_live_match("", "Narva_AAS_v1", "", "", "", None);
        draft.ext_match_id = "#7".into();
        draft.played_at = "2026-12-24".into();
        state.open_prefilled(draft, &[]);
        let m = state.review.as_ref().unwrap();
        assert_eq!((m.draft.ext_match_id.as_str(), m.draft.played_at.as_str()), ("#7", "2026-12-24"));
    }

    /// Draws the Breakdowns tab headless, sweeping the pointer over it so the hover readouts run too.
    fn draw_breakdowns(entries: &[StatEntry]) -> StatsState {
        let ctx = egui::Context::default();
        let mut state = StatsState::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 1000.0));
        for step in 0..40 {
            let mut input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            // The first steps walk along the form strip, the rest sweep down the tables.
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

        let mut many: Vec<StatEntry> = (0..25)
            .map(|i| {
                let mut e = entry(&format!("2026-11-{:02}", i % 28 + 1), &format!("#{i}"), "Narva_AAS_v1", KitRole::Rifleman, i % 9, i % 4, i % 3);
                e.play_mode = if i % 2 == 0 { "Attack".into() } else { "Defense".into() };
                e.ticket_diff = Some(i as i32 * 10 - 100);
                e.mbt = i % 2;
                e
            })
            .collect();
        many.push(entry("2026-11-30", "#99", "Fool's Road (Invasion)", KitRole::Sniper, 30, 0, 0));
        let st = draw_breakdowns(&many);
        let b = st.breakdowns.as_ref().unwrap();
        assert_eq!(b.form.len(), FORM_LEN);
        assert_eq!(b.form.last().unwrap().ext_match_id, "#99");
        assert_eq!(b.maps.len(), 2);
        assert_eq!(b.modes.len(), 2);
        assert_eq!(b.play_modes.len(), 3);
    }

    #[test]
    fn kd_axis_is_whole_steps() {
        assert_eq!(kd_axis(1.2), (1.5, 0.5));
        assert_eq!(kd_axis(3.0), (3.0, 0.5));
        assert_eq!(kd_axis(4.2), (5.0, 1.0));
        assert_eq!(kd_axis(9.1), (10.0, 2.0));
        assert_eq!(kd_axis(0.0), (0.5, 0.5));
    }
}
