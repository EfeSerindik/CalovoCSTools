//! 2D Demo Viewer: native Rust rewrite of the CS2d demo viewer (github.com/zenojunior/cs2d).
//!
//! Opens a CS2 `.dem` file, parses it on a background
//! thread, and draws a fast 2D radar replay with round playback, heatmaps and grenade
//! trajectories. Rendering uses native WinUI 3 shapes on a `Canvas`, so there is no
//! browser, no WebAssembly and no image encoding per frame.

use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use windows_reactor::*;

/// Map draw size in DIPs (square).
const MAP: f64 = 560.0;
/// Heatmap grid resolution per axis.
const HEAT_N: usize = 28;

// ============================================================ Replay model

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Replay {
    pub map: String,
    pub demo_tick_rate: u32,
    pub frame_rate: u32,
    pub players: Vec<PlayerMeta>,
    pub rounds: Vec<Round>,
    pub final_score_ct: i32,
    pub final_score_t: i32,
    pub final_ct_name: String,
    pub final_t_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayerMeta {
    pub steam_id: String,
    pub name: String,
    pub start_side: String,
    pub comp_color: i32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Round {
    pub number: u32,
    pub freeze_start_tick: u32,
    pub start_tick: u32,
    pub decided_tick: u32,
    pub end_tick: u32,
    pub post_end_tick: u32,
    pub winner: Option<String>,
    pub reason: Option<String>,
    pub score_ct: i32,
    pub score_t: i32,
    pub ct_name: String,
    pub t_name: String,
    /// Health damage per player (steamId -> total) in this round.
    pub damage: HashMap<String, i32>,
    pub frames: Vec<Frame>,
    pub events: Vec<GameEvent>,
    pub bomb: Vec<BombKeyframe>,
    pub grenade_paths: Vec<GrenadePath>,
    pub blinds: Vec<Blind>,
    pub defuses: Vec<Defuse>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Frame {
    pub tick: u32,
    pub t: f64,
    pub players: Vec<PlayerState>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayerState {
    pub steam_id: String,
    pub x: f64,
    pub y: f64,
    pub yaw: f64,
    pub health: i32,
    pub alive: bool,
    pub side: String,
    pub weapon: String,
    pub primary: String,
    pub armor: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
pub enum GameEvent {
    #[serde(rename = "kill", rename_all = "camelCase")]
    Kill {
        t: f64,
        #[serde(default)]
        attacker_steam_id: Option<String>,
        victim_steam_id: String,
        #[serde(default)]
        assister_steam_id: Option<String>,
        #[serde(default)]
        assisted_flash: bool,
        #[serde(default)]
        weapon: String,
        #[serde(default)]
        headshot: bool,
        x: f64,
        y: f64,
    },
    #[serde(rename = "bomb_planted", rename_all = "camelCase")]
    BombPlanted { t: f64 },
    #[serde(rename = "bomb_defused", rename_all = "camelCase")]
    BombDefused { t: f64 },
    #[serde(rename = "bomb_exploded", rename_all = "camelCase")]
    BombExploded { t: f64 },
    #[serde(rename = "grenade", rename_all = "camelCase")]
    Grenade {
        t: f64,
        kind: String,
        x: f64,
        y: f64,
        end_t: f64,
    },
    #[serde(rename = "shot", rename_all = "camelCase")]
    Shot { t: f64, x: f64, y: f64, yaw: f64 },
}

impl GameEvent {
    fn t(&self) -> f64 {
        match self {
            GameEvent::Kill { t, .. }
            | GameEvent::BombPlanted { t }
            | GameEvent::BombDefused { t }
            | GameEvent::BombExploded { t }
            | GameEvent::Grenade { t, .. }
            | GameEvent::Shot { t, .. } => *t,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BombKeyframe {
    pub t: f64,
    pub state: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub carrier_steam_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GrenadePath {
    pub kind: String,
    pub points: Vec<GrenadePoint>,
    pub thrower_steam_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GrenadePoint {
    pub t: f64,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Blind {
    pub t: f64,
    pub duration: f64,
    pub steam_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Defuse {
    pub start_t: f64,
    pub end_t: f64,
    pub defused: bool,
    pub has_kit: bool,
    #[serde(default)]
    pub steam_id: Option<String>,
}

// ============================================================ Map calibration

struct Cal {
    radar: &'static str,
    scale: f64,
    pos_x: f64,
    pos_y: f64,
}

fn calibration(map: &str) -> Option<Cal> {
    let key = map.to_ascii_lowercase();
    let key = key.strip_prefix("workshop/").unwrap_or(&key);
    let (radar, scale, pos_x, pos_y) = match key {
        "de_dust2" => ("de_dust2", 4.4, -2476.0, 3239.0),
        "de_mirage" => ("de_mirage", 5.0, -3230.0, 1713.0),
        "de_inferno" => ("de_inferno", 4.9, -2087.0, 3870.0),
        "de_nuke" => ("de_nuke", 7.0, -3453.0, 2887.0),
        "de_ancient" => ("de_ancient", 5.0, -2953.0, 2164.0),
        "de_anubis" => ("de_anubis", 5.22, -2796.0, 3328.0),
        "de_overpass" => ("de_overpass", 5.2, -4831.0, 1781.0),
        "de_cache" => ("de_cache", 5.5, -2000.0, 3250.0),
        "de_cbble" => ("de_cbble", 4.724792, -3615.0, 2712.0),
        "de_vertigo" => ("de_vertigo", 4.0, -3168.0, 1762.0),
        _ => return None,
    };
    Some(Cal { radar, scale, pos_x, pos_y })
}

fn radar_image(radar: &str) -> EncodedImage {
    macro_rules! radar {
        ($file:literal) => {
            EncodedImage::from_static(include_bytes!(concat!("../../assets/maps/", $file)))
        };
    }
    match radar {
        "de_dust2" => radar!("de_dust2_radar.png"),
        "de_mirage" => radar!("de_mirage_radar.png"),
        "de_inferno" => radar!("de_inferno_radar.png"),
        "de_nuke" => radar!("de_nuke_radar.png"),
        "de_ancient" => radar!("de_ancient_radar.png"),
        "de_anubis" => radar!("de_anubis_radar.png"),
        "de_overpass" => radar!("de_overpass_radar.png"),
        "de_cache" => radar!("de_cache_radar.png"),
        "de_cbble" => radar!("de_cbble_radar.png"),
        "de_vertigo" => radar!("de_vertigo_radar.png"),
        _ => radar!("de_dust2_radar.png"),
    }
}

/// World game units -> pixel position on the MAP x MAP canvas.
fn to_px(cal: &Cal, x: f64, y: f64) -> (f64, f64) {
    let fx = (x - cal.pos_x) / cal.scale / 1024.0;
    let fy = (cal.pos_y - y) / cal.scale / 1024.0;
    (fx * MAP, fy * MAP)
}

/// Pixel position -> heat grid cell.
fn to_cell(cal: &Cal, x: f64, y: f64) -> Option<(usize, usize)> {
    let (px, py) = to_px(cal, x, y);
    let fx = px / MAP;
    let fy = py / MAP;
    if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
        return None;
    }
    Some(((fx * HEAT_N as f64) as usize, (fy * HEAT_N as f64) as usize))
}

// ============================================================ UI state

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoMode {
    Replay,
    Heatmap,
    Grenades,
}

pub struct DemoState {
    pub loading: bool,
    /// Kept alive so the playback timer is not cancelled when dropped.
    pub tick_timer: Option<ComponentTimer>,
    /// Kept alive while parsing so the progress UI keeps refreshing.
    pub loading_timer: Option<ComponentTimer>,
    pub progress: Arc<AtomicU32>,
    pub loading_done: bool,
    pub error: Option<String>,
    pub replay: Option<Arc<Replay>>,
    pub file_name: String,
    pub file_path: Option<std::path::PathBuf>,
    pub round_idx: usize,
    pub t: f64,
    pub playing: bool,
    pub speed: f64,
    pub mode: DemoMode,
    pub heat_kind: usize,
    pub side_filter: usize,
    pub grenade_kind: usize,
    heat_key: Option<(usize, usize)>,
    heat_grid: Vec<f32>,
    heat_max: f32,
}

impl Default for DemoState {
    fn default() -> Self {
        Self {
            loading: false,
            tick_timer: None,
            loading_timer: None,
            progress: Arc::new(AtomicU32::new(0)),
            loading_done: false,
            error: None,
            replay: None,
            file_name: String::new(),
            file_path: None,
            round_idx: 0,
            t: 0.0,
            playing: false,
            speed: 1.0,
            mode: DemoMode::Replay,
            heat_kind: 0,
            side_filter: 0,
            grenade_kind: 0,
            heat_key: None,
            heat_grid: Vec::new(),
            heat_max: 1.0,
        }
    }
}

impl DemoState {
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn load_replay(&mut self, replay: Arc<Replay>, file_name: String) {
        self.loading = false;
        self.loading_timer = None;
        self.tick_timer = None;
        self.error = None;
        let (t0, _) = replay
            .rounds
            .first()
            .map(round_t_range)
            .unwrap_or((0.0, 0.0));
        self.replay = Some(replay);
        self.file_name = file_name;
        self.round_idx = 0;
        self.t = t0;
        self.playing = false;
        self.heat_key = None;
        self.heat_grid.clear();
        self.loading_done = true;
    }

    pub fn fail(&mut self, error: String) {
        self.loading = false;
        self.loading_timer = None;
        self.tick_timer = None;
        self.playing = false;
        self.error = Some(error);
        self.loading_done = true;
    }

    pub fn current_round(&self) -> Option<&Round> {
        self.replay.as_ref().and_then(|r| r.rounds.get(self.round_idx))
    }
}

pub fn parse_demo_file(path: &std::path::Path, progress: &Arc<AtomicU32>) -> Result<Arc<Replay>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read demo: {e}"))?;
    let prog = progress.clone();
    let json = crate::demo::parse_replay(&bytes, 8, move |stage, cur, total| {
        let value = if stage == 0 && total > 0 {
            (cur as f64 / total as f64 * 900.0) as u32
        } else if stage >= 1 {
            1000
        } else {
            0
        };
        prog.store(value, Ordering::Relaxed);
    })?;
    progress.store(1000, Ordering::Relaxed);
    let replay: Replay = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    Ok(Arc::new(replay))
}

/// Playable time range `(start, end)` of a round in seconds since freeze start.
pub fn round_t_range(r: &Round) -> (f64, f64) {
    let first = r.frames.first().map(|f| f.t).unwrap_or(0.0);
    let last_frame = r.frames.last().map(|f| f.t).unwrap_or(0.0);
    let mut last = last_frame;
    for ev in &r.events {
        last = last.max(ev.t());
    }
    for b in &r.bomb {
        last = last.max(b.t);
    }
    let start = first.clamp(-30.0, 0.0);
    (start, last.max(start + 1.0))
}

/// Advances playback by one tick. Returns true when playback should continue.
pub fn tick(app: &mut CalovoWinUi) -> bool {
    let d = &mut app.demo;
    if !d.playing || d.mode != DemoMode::Replay {
        return false;
    }
    let Some(replay) = d.replay.clone() else { return false };
    let Some(round) = replay.rounds.get(d.round_idx) else {
        d.playing = false;
        return false;
    };
    let (_, t_end) = round_t_range(round);
    d.t += 0.05 * d.speed;
    if d.t >= t_end {
        if d.round_idx + 1 < replay.rounds.len() {
            d.round_idx += 1;
            d.t = round_t_range(&replay.rounds[d.round_idx]).0;
            return true;
        }
        d.t = t_end;
        d.playing = false;
        return false;
    }
    true
}

fn player_color(meta: Option<&PlayerMeta>, side: &str) -> Color {
    if let Some(m) = meta {
        let palette = [
            Color::rgb(76, 210, 76),
            Color::rgb(230, 214, 53),
            Color::rgb(232, 146, 58),
            Color::rgb(192, 87, 207),
            Color::rgb(74, 158, 234),
        ];
        if m.comp_color >= 0 && (m.comp_color as usize) < palette.len() {
            return palette[m.comp_color as usize];
        }
    }
    if side == "CT" {
        Color::rgb(65, 138, 197)
    } else {
        Color::rgb(199, 162, 71)
    }
}

fn grenade_color(kind: &str) -> Color {
    match kind {
        "smoke" => Color::rgb(120, 128, 138),
        "fire" => Color::rgb(230, 96, 48),
        "he" => Color::rgb(214, 58, 48),
        "flash" => Color::rgb(238, 210, 92),
        _ => Color::rgb(150, 150, 150),
    }
}

fn format_time(t: f64) -> String {
    let secs = t.max(0.0).floor() as i64;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

// ============================================================ Interpolation

#[derive(Clone)]
struct PlayerNow<'a> {
    steam_id: &'a str,
    x: f64,
    y: f64,
    yaw: f64,
    health: i32,
    alive: bool,
    side: &'a str,
    weapon: &'a str,
}

fn angle_lerp(a: f64, b: f64, f: f64) -> f64 {
    let mut diff = (b - a) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    a + diff * f
}

fn interpolated<'a>(round: &'a Round, t: f64) -> Vec<PlayerNow<'a>> {
    let frames = &round.frames;
    if frames.is_empty() {
        return Vec::new();
    }
    // Last frame with frame.t <= t.
    let idx = frames.partition_point(|f| f.t <= t).saturating_sub(1);
    let a = &frames[idx];
    let b = frames.get(idx + 1);
    let f = match b {
        Some(b) if b.t > a.t => ((t - a.t) / (b.t - a.t)).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let next = b.map(|b| b.players.as_slice());
    a.players
        .iter()
        .map(|p| {
            let n = if f > 0.0 {
                next.and_then(|players| players.iter().find(|n| n.steam_id == p.steam_id))
            } else {
                None
            };
            let (x, y, yaw) = match n {
                Some(n) => (
                    p.x + (n.x - p.x) * f,
                    p.y + (n.y - p.y) * f,
                    angle_lerp(p.yaw, n.yaw, f),
                ),
                None => (p.x, p.y, p.yaw),
            };
            PlayerNow {
                steam_id: &p.steam_id,
                x,
                y,
                yaw,
                health: p.health,
                alive: p.alive,
                side: &p.side,
                weapon: &p.weapon,
            }
        })
        .collect()
}

// ============================================================ Heatmap

/// Recomputes the heat grid when the heatmap mode, kind or side filter changed.
/// Called from `update`, never from `view`, so drawing stays a pure read.
pub fn refresh_heat(app: &mut CalovoWinUi) {
    let Some(replay) = app.demo.replay.clone() else { return };
    let Some(cal) = calibration(&replay.map) else { return };
    let kind = app.demo.heat_kind;
    let side_filter = app.demo.side_filter;
    let key = (kind, side_filter);
    if app.demo.heat_key == Some(key) {
        return;
    }
    let want_side = match side_filter {
        1 => Some("CT"),
        2 => Some("T"),
        _ => None,
    };
    // Side at match start; later frames carry the live side after halftime.
    let start_side: HashMap<&str, &str> = replay
        .players
        .iter()
        .map(|p| (p.steam_id.as_str(), p.start_side.as_str()))
        .collect();
    let mut grid = vec![0f32; HEAT_N * HEAT_N];
    let mut add = |x: f64, y: f64| {
        if let Some((cx, cy)) = to_cell(&cal, x, y) {
            grid[cy * HEAT_N + cx] += 1.0;
        }
    };
    match kind {
        0 => {
            // Deaths: kill positions, filtered by the victim's live side.
            for r in &replay.rounds {
                for ev in &r.events {
                    if let GameEvent::Kill { t, victim_steam_id, x, y, .. } = ev {
                        // Find the victim's side in the closest sampled frame.
                        let frame = r
                            .frames
                            .get(r.frames.partition_point(|f| f.t < *t))
                            .or(r.frames.last());
                        let side = frame
                            .and_then(|f| f.players.iter().find(|p| &p.steam_id == victim_steam_id))
                            .map(|p| p.side.as_str())
                            .or_else(|| start_side.get(victim_steam_id.as_str()).copied())
                            .unwrap_or("");
                        if want_side.is_none_or(|w| w == side) {
                            add(*x, *y);
                        }
                    }
                }
            }
        }
        1 => {
            // Presence: every 4th sampled frame.
            for r in &replay.rounds {
                for frame in r.frames.iter().step_by(4) {
                    for p in &frame.players {
                        if p.alive && want_side.is_none_or(|w| w == p.side) {
                            add(p.x, p.y);
                        }
                    }
                }
            }
        }
        _ => {
            // Utility detonations (HE, molotov, smoke, flash).
            for r in &replay.rounds {
                for ev in &r.events {
                    if let GameEvent::Grenade { x, y, .. } = ev {
                        if want_side.is_none() {
                            add(*x, *y);
                        }
                    }
                }
            }
        }
    }
    let max = grid.iter().copied().fold(0.0f32, f32::max).max(1.0);
    app.demo.heat_key = Some(key);
    app.demo.heat_grid = grid;
    app.demo.heat_max = max;
}

// ============================================================ Page view

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &tr("Nav_DemoViewer", "Demo Viewer"),
        "Open a CS2 .dem file for a 2D radar replay with round playback, heatmaps and grenade trajectories.",
        Some(
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(!app.demo.loading)
                .on_click(ctx.message(Msg::DemoPickFile))
                .content(icon_button("\u{E8E5}", "Open .dem"))
                .into(),
        ),
    );

    let body: View = if app.demo.is_loading() {
        loading_card(app)
    } else if let Some(err) = &app.demo.error {
        StackPanel::new().spacing(12.0).children((
            InfoBar::new()
                .severity(InfoBarSeverity::Error)
                .is_open(true)
                .is_closable(false)
                .title("Could not load demo")
                .message(err.clone()),
            empty_state("\u{E7F4}", "Demo Viewer", "Open a CS2 .dem file to replay every round in 2D."),
        )).into()
    } else if app.demo.replay.is_none() {
        empty_state(
            "\u{E7F4}",
            "No demo loaded",
            "Drop in a CS2 .dem file with 'Open .dem' to replay every round in 2D with heatmaps and grenade trajectories.",
        )
    } else if app.demo.replay.as_ref().is_some_and(|r| r.rounds.is_empty()) {
        empty_state(
            "\u{E7F4}",
            "No rounds found",
            "This demo was parsed but contains no playable rounds (it may be a warmup or an incomplete recording).",
        )
    } else {
        loaded_view(app, ctx)
    };

    Border::new()
        .padding(Thickness::uniform(PAGE_PADDING))
        .content(StackPanel::new().spacing(16.0).children((header, body)))
        .into()
}

fn loading_card(app: &CalovoWinUi) -> View {
    let permille = app.demo.progress.load(Ordering::Relaxed).min(1000);
    let pct = permille as f64 / 10.0;
    card(
        StackPanel::new().spacing(10.0).children((
            section_title(&format!("Parsing {} ...", app.demo.file_name)),
            ProgressBar::new()
                .minimum(0.0)
                .maximum(100.0)
                .value(pct)
                .height(6.0),
            caption(&format!("{pct:.0}%  •  streaming the demo on a background thread, the UI stays responsive.")),
        )),
    )
    .into()
}

fn loaded_view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let Some(replay) = app.demo.replay.as_ref() else {
        return Border::new().into();
    };
    let round_idx = app.demo.round_idx.min(replay.rounds.len().saturating_sub(1));
    let round = &replay.rounds[round_idx];
    let (t_min, t_max) = round_t_range(round);
    let cur_t = app.demo.t.clamp(t_min, t_max);

    // ---------------- controls card
    let round_nav = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children((
            Button::new()
                .on_click(ctx.message(Msg::DemoPrevRound))
                .is_enabled(round_idx > 0)
                .content(FontIcon::new().glyph("\u{E76B}").font_size(13.0)),
            TextBlock::new()
                .text(format!("Round {} / {}", round_idx + 1, replay.rounds.len()))
                .font_weight(FontWeight::SEMI_BOLD)
                .vertical_alignment(VerticalAlignment::Center)
                .min_width(96.0)
                .text_alignment(TextAlignment::Center),
            Button::new()
                .on_click(ctx.message(Msg::DemoNextRound))
                .is_enabled(round_idx + 1 < replay.rounds.len())
                .content(FontIcon::new().glyph("\u{E76C}").font_size(13.0)),
        ));

    let score_text = format!(
        "{} {}  –  {} {}",
        round.score_ct, round.ct_name, round.score_t, round.t_name
    );
    let score_view: Border = if round.ct_name.trim().is_empty() && round.t_name.trim().is_empty() {
        badge(&format!("{} – {}", round.score_ct, round.score_t), ACCENT_INFO)
    } else {
        badge(&score_text, ACCENT_INFO)
    };

    let top_row = Grid::new()
        .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto, GridLength::Auto])
        .column_spacing(12.0)
        .children((
            round_nav.grid_column(0),
            Border::new().grid_column(1),
            score_view.grid_column(2),
            badge(&format!("{}  •  {}", replay.map, app.demo.file_name), ACCENT_MUTED).grid_column(3),
        ));

    let playing = app.demo.playing && app.demo.mode == DemoMode::Replay;
    let slider_max = (t_max - t_min).max(0.01);
    let play_row = Grid::new()
        .columns([
            GridLength::Auto,
            GridLength::Auto,
            GridLength::Auto,
            GridLength::STAR,
            GridLength::Auto,
        ])
        .column_spacing(8.0)
        .children((
            Button::new()
                .style(ButtonStyle::Accent)
                .on_click(ctx.message(Msg::DemoTogglePlay))
                .is_enabled(app.demo.mode == DemoMode::Replay)
                .content(FontIcon::new().glyph(if playing { "\u{E769}" } else { "\u{E768}" }).font_size(13.5))
                .grid_column(0),
            Button::new()
                .on_click(ctx.message(Msg::DemoStepBack))
                .content(FontIcon::new().glyph("\u{E892}").font_size(13.0))
                .grid_column(1),
            Button::new()
                .on_click(ctx.message(Msg::DemoStepForward))
                .content(FontIcon::new().glyph("\u{E893}").font_size(13.0))
                .grid_column(2),
            Slider::new()
                .minimum(0.0)
                .maximum(slider_max)
                .value((cur_t - t_min).clamp(0.0, slider_max))
                .is_enabled(app.demo.mode == DemoMode::Replay)
                .vertical_alignment(VerticalAlignment::Center)
                .on_value_changed(ctx.callback(move |v: f64| Msg::DemoSeek(t_min + v)))
                .grid_column(3),
            TextBlock::new()
                .text(format!("{} / {}", format_time(cur_t), format_time(t_max)))
                .font_family("Consolas")
                .font_size(12.5)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(4),
        ));

    let speed = app.demo.speed;
    let mode_buttons = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children((
            Button::new()
                .style(if app.demo.mode == DemoMode::Replay { ButtonStyle::Accent } else { ButtonStyle::Default })
                .on_click(ctx.message(Msg::DemoSetMode(DemoMode::Replay)))
                .content(icon_button("\u{E7F4}", "Replay")),
            Button::new()
                .style(if app.demo.mode == DemoMode::Heatmap { ButtonStyle::Accent } else { ButtonStyle::Default })
                .on_click(ctx.message(Msg::DemoSetMode(DemoMode::Heatmap)))
                .content(icon_button("\u{E9D9}", "Heatmap")),
            Button::new()
                .style(if app.demo.mode == DemoMode::Grenades { ButtonStyle::Accent } else { ButtonStyle::Default })
                .on_click(ctx.message(Msg::DemoSetMode(DemoMode::Grenades)))
                .content(icon_button("\u{E945}", "Grenades")),
        ));

    let mut options: Vec<View> = Vec::new();
    match app.demo.mode {
        DemoMode::Replay => {
            options.push(
                Button::new()
                    .on_click(ctx.message(Msg::DemoCycleSpeed))
                    .content(format!("{}x Speed", speed as i32))
                    .into(),
            );
            options.push(
                Button::new()
                    .on_click(ctx.message(Msg::DemoRestartRound))
                    .content(icon_button("\u{E72C}", "Restart Round"))
                    .into(),
            );
        }
        DemoMode::Heatmap => {
            for (i, label) in ["Deaths", "Presence", "Utility"].iter().enumerate() {
                options.push(
                    Button::new()
                        .style(if app.demo.heat_kind == i { ButtonStyle::Accent } else { ButtonStyle::Default })
                        .on_click(ctx.message(Msg::DemoSetHeatKind(i)))
                        .content(*label)
                        .into(),
                );
            }
            for (i, label) in ["Both Sides", "CT", "T"].iter().enumerate() {
                options.push(
                    Button::new()
                        .style(if app.demo.side_filter == i { ButtonStyle::Accent } else { ButtonStyle::Default })
                        .on_click(ctx.message(Msg::DemoSetSideFilter(i)))
                        .content(*label)
                        .into(),
                );
            }
        }
        DemoMode::Grenades => {
            for (i, label) in ["All", "Smoke", "Fire", "Flash", "HE"].iter().enumerate() {
                options.push(
                    Button::new()
                        .style(if app.demo.grenade_kind == i { ButtonStyle::Accent } else { ButtonStyle::Default })
                        .on_click(ctx.message(Msg::DemoSetGrenadeKind(i)))
                        .content(*label)
                        .into(),
                );
            }
        }
    }
    let option_row = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children(options);

    let controls_card = card(
        StackPanel::new()
            .spacing(10.0)
            .children((top_row, play_row, mode_buttons, option_row)),
    );

    // ---------------- map area
    let cal = calibration(&replay.map);
    // Interpolate once per frame and share between the canvas and side panel.
    let now = if app.demo.mode == DemoMode::Replay {
        interpolated(round, cur_t)
    } else {
        Vec::new()
    };
    let map_stack: View = if let Some(cal) = &cal {
        let mut layers = Grid::new().width(MAP).height(MAP).children((
            Image::new()
                .source_data(radar_image(cal.radar))
                .width(MAP)
                .height(MAP)
                .stretch(Stretch::Uniform)
                .opacity(0.9),
        ));
        let canvas: Canvas = match app.demo.mode {
            DemoMode::Replay => replay_canvas(replay, round, cur_t, cal, &now),
            DemoMode::Grenades => grenade_canvas(app, round, cal),
            DemoMode::Heatmap => build_heat_canvas(&app.demo.heat_grid, app.demo.heat_max, app.demo.heat_kind),
        };
        layers = layers.children((canvas.width(MAP).height(MAP),));
        layers.into()
    } else {
        empty_state(
            "\u{E7F4}",
            "No radar for this map",
            &format!("The map '{}' has no radar calibration yet.", replay.map),
        )
    };

    let map_card = Border::new()
        .background(Color::rgb(18, 20, 24))
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(10.0))
        .padding(Thickness::uniform(10.0))
        .horizontal_alignment(HorizontalAlignment::Left)
        .vertical_alignment(VerticalAlignment::Top)
        .content(map_stack);

    // ---------------- side panel
    let side_panel = match app.demo.mode {
        DemoMode::Replay => replay_side_panel(replay, round, cur_t, &now),
        DemoMode::Heatmap => heat_side_panel(app),
        DemoMode::Grenades => grenade_side_panel(app, replay, round),
    };

    let content = Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(12.0)
        .children((
            map_card.grid_column(0),
            Border::new().grid_column(1).content(side_panel),
        ));

    StackPanel::new().spacing(12.0).children((controls_card, content)).into()
}

// ============================================================ Replay canvas

fn replay_canvas(
    replay: &Replay,
    round: &Round,
    cur_t: f64,
    cal: &Cal,
    now: &[PlayerNow<'_>],
) -> Canvas {
    let mut shapes: Vec<View> = Vec::new();
    let meta_by_id: HashMap<&str, &PlayerMeta> = replay
        .players
        .iter()
        .map(|p| (p.steam_id.as_str(), p))
        .collect();

    // ---- utility effects currently active (smoke / fire / flash / HE).
    for ev in &round.events {
        if let GameEvent::Grenade { t, kind, x, y, end_t } = ev {
            if *t <= cur_t && cur_t <= *end_t {
                let (px, py) = to_px(cal, *x, *y);
                let px_per_unit = MAP / (1024.0 * cal.scale);
                let (radius_units, alpha) = match kind.as_str() {
                    "smoke" => (144.0, 150u8),
                    "fire" => (150.0, 140u8),
                    "flash" => (80.0, 110u8),
                    "he" => (90.0, 120u8),
                    _ => (60.0, 90u8),
                };
                let r = (radius_units * px_per_unit).max(6.0);
                let c = grenade_color(kind);
                shapes.push(
                    Ellipse::new()
                        .width(r * 2.0)
                        .height(r * 2.0)
                        .fill(Color::argb(alpha, c.r, c.g, c.b))
                        .canvas_left(px - r)
                        .canvas_top(py - r)
                        .into(),
                );
            }
        }
    }

    // ---- active grenade trajectory (trimmed to the current time).
    for path in &round.grenade_paths {
        let Some(first) = path.points.first() else { continue };
        let Some(last) = path.points.last() else { continue };
        if first.t <= cur_t && cur_t <= last.t {
            let c = grenade_color(&path.kind);
            let mut prev: Option<(f64, f64)> = None;
            for (i, p) in path.points.iter().enumerate() {
                if p.t > cur_t {
                    break;
                }
                let (px, py) = to_px(cal, p.x, p.y);
                if let Some((qx, qy)) = prev {
                    if i % 2 == 0 {
                        shapes.push(
                            Line::new()
                                .x1(qx)
                                .y1(qy)
                                .x2(px)
                                .y2(py)
                                .stroke(c)
                                .stroke_thickness(1.6)
                                .into(),
                        );
                    }
                }
                prev = Some((px, py));
            }
        }
    }

    // ---- bomb (planted / on ground).
    if let Some(kf) = round.bomb.iter().rev().find(|k| k.t <= cur_t + 0.05) {
        match kf.state.as_str() {
            "planted" | "ground" => {
                if let (Some(x), Some(y)) = (kf.x, kf.y) {
                    let (px, py) = to_px(cal, x, y);
                    shapes.push(
                        Ellipse::new()
                            .width(14.0)
                            .height(14.0)
                            .fill(Color::rgb(235, 64, 52))
                            .stroke(Color::rgb(255, 255, 255))
                            .stroke_thickness(1.5)
                            .canvas_left(px - 7.0)
                            .canvas_top(py - 7.0)
                            .into(),
                    );
                    shapes.push(
                        TextBlock::new()
                            .text("C4")
                            .font_size(9.0)
                            .font_weight(FontWeight::BOLD)
                            .foreground(Color::rgb(255, 255, 255))
                            .canvas_left(px - 12.0)
                            .canvas_top(py + 8.0)
                            .width(30.0)
                            .text_alignment(TextAlignment::Center)
                            .into(),
                    );
                }
            }
            _ => {}
        }
    }

    // ---- dead markers (faded X) for players who died in this round.
    for ev in &round.events {
        if let GameEvent::Kill { t, x, y, .. } = ev {
            if *t <= cur_t {
                let (px, py) = to_px(cal, *x, *y);
                let age = (cur_t - *t).min(6.0);
                let alpha = (200.0 * (1.0 - age / 6.0)) as u8;
                let c = Color::argb(alpha, 210, 210, 210);
                shapes.push(Line::new().x1(px - 4.0).y1(py - 4.0).x2(px + 4.0).y2(py + 4.0).stroke(c).stroke_thickness(1.5).into());
                shapes.push(Line::new().x1(px - 4.0).y1(py + 4.0).x2(px + 4.0).y2(py - 4.0).stroke(c).stroke_thickness(1.5).into());
            }
        }
    }

    // ---- recent shot tracers.
    for ev in &round.events {
        if let GameEvent::Shot { t, x, y, yaw } = ev {
            if cur_t >= *t && cur_t - *t < 0.14 {
                let rad = yaw.to_radians();
                let len = 420.0;
                let (px, py) = to_px(cal, *x, *y);
                let (ex, ey) = to_px(cal, x + rad.cos() * len, y + rad.sin() * len);
                shapes.push(
                    Line::new()
                        .x1(px)
                        .y1(py)
                        .x2(ex)
                        .y2(ey)
                        .stroke(Color::argb(150, 255, 236, 160))
                        .stroke_thickness(1.0)
                        .into(),
                );
            }
        }
    }

    // ---- players (interpolated).
    for p in now {
        if !p.alive {
            continue;
        }
        let (px, py) = to_px(cal, p.x, p.y);
        if !(0.0..=MAP).contains(&px) || !(0.0..=MAP).contains(&py) {
            continue;
        }
        let meta = meta_by_id.get(p.steam_id).copied();
        let color = player_color(meta, p.side);
        let rad = p.yaw.to_radians();
        let dx = rad.cos() * 15.0;
        let dy = -rad.sin() * 15.0;
        shapes.push(
            Line::new()
                .x1(px)
                .y1(py)
                .x2(px + dx)
                .y2(py + dy)
                .stroke(Color::argb(230, 255, 255, 255))
                .stroke_thickness(2.0)
                .into(),
        );
        let r = 6.0;
        shapes.push(
            Ellipse::new()
                .width(r * 2.0)
                .height(r * 2.0)
                .fill(color)
                .stroke(Color::rgb(255, 255, 255))
                .stroke_thickness(1.6)
                .canvas_left(px - r)
                .canvas_top(py - r)
                .into(),
        );
        let name = meta.map(|m| m.name.as_str()).unwrap_or("?");
        shapes.push(
            TextBlock::new()
                .text(name)
                .font_size(10.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(Color::rgb(255, 255, 255))
                .text_alignment(TextAlignment::Center)
                .width(90.0)
                .canvas_left(px - 45.0)
                .canvas_top(py + 7.0)
                .into(),
        );
    }

    Canvas::new().children(shapes)
}

// ============================================================ Grenade canvas

fn grenade_canvas(app: &CalovoWinUi, round: &Round, cal: &Cal) -> Canvas {
    let filter = match app.demo.grenade_kind {
        1 => Some("smoke"),
        2 => Some("fire"),
        3 => Some("flash"),
        4 => Some("he"),
        _ => None,
    };
    let mut shapes: Vec<View> = Vec::new();
    for path in &round.grenade_paths {
        if let Some(k) = filter {
            if path.kind != k {
                continue;
            }
        }
        let c = grenade_color(&path.kind);
        let mut prev: Option<(f64, f64)> = None;
        for p in &path.points {
            let (px, py) = to_px(cal, p.x, p.y);
            if let Some((qx, qy)) = prev {
                shapes.push(
                    Line::new()
                        .x1(qx)
                        .y1(qy)
                        .x2(px)
                        .y2(py)
                        .stroke(c)
                        .stroke_thickness(1.8)
                        .into(),
                );
            }
            prev = Some((px, py));
        }
        if let Some((px, py)) = prev {
            let r = 4.5;
            shapes.push(
                Ellipse::new()
                    .width(r * 2.0)
                    .height(r * 2.0)
                    .fill(c)
                    .stroke(Color::rgb(255, 255, 255))
                    .stroke_thickness(1.0)
                    .canvas_left(px - r)
                    .canvas_top(py - r)
                    .into(),
            );
        }
    }
    Canvas::new().children(shapes)
}

// ============================================================ Heatmap canvas helpers

fn build_heat_canvas(grid: &[f32], max: f32, kind: usize) -> Canvas {
    if grid.is_empty() {
        return Canvas::new();
    }
    let cell = MAP / HEAT_N as f64;
    let (r, g, b) = match kind {
        0 => (224u8, 64, 52),
        1 => (52, 146, 224),
        _ => (238, 172, 52),
    };
    let mut shapes: Vec<View> = Vec::new();
    for cy in 0..HEAT_N {
        for cx in 0..HEAT_N {
            let v = grid[cy * HEAT_N + cx];
            if v <= 0.0 {
                continue;
            }
            let norm = (v / max).clamp(0.0, 1.0);
            let alpha = (30.0 + norm * 190.0) as u8;
            shapes.push(
                Rectangle::new()
                    .width(cell + 0.5)
                    .height(cell + 0.5)
                    .fill(Color::argb(alpha, r, g, b))
                    .canvas_left(cx as f64 * cell)
                    .canvas_top(cy as f64 * cell)
                    .into(),
            );
        }
    }
    Canvas::new().children(shapes)
}

// ============================================================ Side panels

fn panel_card(title: &str, content: impl Into<View>) -> Border {
    card(
        StackPanel::new().spacing(8.0).children((
            section_title(title),
            content.into(),
        )),
    )
    .padding(Thickness::uniform(12.0))
}

fn player_name<'a>(meta_by_id: &HashMap<&str, &'a PlayerMeta>, sid: &str) -> &'a str {
    meta_by_id.get(sid).map(|p| p.name.as_str()).unwrap_or("?")
}

fn player_side<'a>(
    now_by_id: &HashMap<&str, &PlayerNow<'a>>,
    meta_by_id: &HashMap<&str, &'a PlayerMeta>,
    sid: &str,
) -> &'a str {
    now_by_id
        .get(sid)
        .map(|p| p.side)
        .or_else(|| meta_by_id.get(sid).map(|m| m.start_side.as_str()))
        .unwrap_or("")
}

fn replay_side_panel(
    replay: &Replay,
    round: &Round,
    cur_t: f64,
    now: &[PlayerNow<'_>],
) -> View {
    let now_by_id: HashMap<&str, &PlayerNow> = now.iter().map(|p| (p.steam_id, p)).collect();

    // Kills / deaths / assists this round up to now.
    let mut kills_by: HashMap<&str, u32> = HashMap::new();
    let mut deaths_by: HashMap<&str, u32> = HashMap::new();
    let mut assists_by: HashMap<&str, u32> = HashMap::new();
    let mut recent_kills: Vec<&GameEvent> = Vec::new();
    let mut bomb_events: Vec<(f64, &'static str, &'static str)> = Vec::new();
    for ev in &round.events {
        match ev {
            GameEvent::Kill {
                t,
                attacker_steam_id,
                victim_steam_id,
                assister_steam_id,
                ..
            } => {
                if *t <= cur_t {
                    if let Some(a) = attacker_steam_id {
                        *kills_by.entry(a.as_str()).or_insert(0) += 1;
                    }
                    *deaths_by.entry(victim_steam_id.as_str()).or_insert(0) += 1;
                    if let Some(a) = assister_steam_id {
                        *assists_by.entry(a.as_str()).or_insert(0) += 1;
                    }
                    recent_kills.push(ev);
                }
            }
            GameEvent::BombPlanted { t } if *t <= cur_t => {
                bomb_events.push((*t, "Bomb planted", "\u{E7BA}"));
            }
            GameEvent::BombDefused { t } if *t <= cur_t => {
                bomb_events.push((*t, "Bomb defused", "\u{E73E}"));
            }
            GameEvent::BombExploded { t } if *t <= cur_t => {
                bomb_events.push((*t, "Bomb detonated", "\u{E945}"));
            }
            _ => {}
        }
    }
    recent_kills.sort_by(|a, b| a.t().partial_cmp(&b.t()).unwrap_or(std::cmp::Ordering::Equal));
    let meta_by_id: HashMap<&str, &PlayerMeta> = replay
        .players
        .iter()
        .map(|p| (p.steam_id.as_str(), p))
        .collect();
    let color_of_id = |sid: &str| -> Color {
        let meta = meta_by_id.get(sid).copied();
        player_color(meta, player_side(&now_by_id, &meta_by_id, sid))
    };

    // Roster split by current side (from the frame, falling back to start side).
    let mut ct_rows: Vec<View> = Vec::new();
    let mut t_rows: Vec<View> = Vec::new();
    for meta in &replay.players {
        let side = now_by_id
            .get(meta.steam_id.as_str())
            .map(|p| p.side)
            .unwrap_or(meta.start_side.as_str());
        let st = now_by_id.get(meta.steam_id.as_str()).copied();
        let alive = st.map(|s| s.alive && s.health > 0).unwrap_or(false);
        let color = player_color(Some(meta), side);
        let kills = kills_by.get(meta.steam_id.as_str()).copied().unwrap_or(0);
        let deaths = deaths_by.get(meta.steam_id.as_str()).copied().unwrap_or(0);
        let assists = assists_by.get(meta.steam_id.as_str()).copied().unwrap_or(0);
        let weapon = st.map(|s| s.weapon).unwrap_or("");
        let health = st.map(|s| s.health).unwrap_or(0);
        let row = Grid::new()
            .columns([
                GridLength::Pixel(14.0),
                GridLength::STAR,
                GridLength::Pixel(54.0),
                GridLength::Pixel(32.0),
            ])
            .column_spacing(6.0)
            .opacity(if alive { 1.0 } else { 0.45 })
            .children((
                Ellipse::new()
                    .width(9.0)
                    .height(9.0)
                    .fill(color)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0),
                StackPanel::new()
                    .spacing(0.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .children((
                        TextBlock::new()
                            .text(meta.name.as_str())
                            .font_size(12.5)
                            .font_weight(FontWeight::MEDIUM)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        caption(&if alive {
                            format!("{} HP  •  {}", health, short_weapon(weapon))
                        } else {
                            format!("dead  •  {}", short_weapon(weapon))
                        }),
                    )),
                TextBlock::new()
                    .text(format!("{kills}/{deaths}/{assists}"))
                    .font_size(11.0)
                    .opacity(0.72)
                    .vertical_alignment(VerticalAlignment::Center)
                    .text_alignment(TextAlignment::Right)
                    .grid_column(2),
                TextBlock::new()
                    .text(format!("{}", health.max(0)))
                    .font_size(12.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(if health <= 25 { ACCENT_DANGER } else { ACCENT_SUCCESS })
                    .vertical_alignment(VerticalAlignment::Center)
                    .text_alignment(TextAlignment::Right)
                    .grid_column(3),
            ));
        if side == "CT" {
            ct_rows.push(row.into());
        } else {
            t_rows.push(row.into());
        }
    }

    let roster = Grid::new()
        .columns([GridLength::STAR, GridLength::STAR])
        .column_spacing(10.0)
        .children((
            StackPanel::new().spacing(6.0).grid_column(0).children((
                StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                    TextBlock::new().text("CT").font_size(12.0).font_weight(FontWeight::BOLD).foreground(Color::rgb(65, 138, 197)),
                    TextBlock::new().text(format!("{}", round.score_ct)).font_size(12.0).font_weight(FontWeight::BOLD),
                )),
                StackPanel::new().spacing(6.0).children(ct_rows),
            )),
            StackPanel::new().spacing(6.0).grid_column(1).children((
                StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                    TextBlock::new().text("T").font_size(12.0).font_weight(FontWeight::BOLD).foreground(Color::rgb(199, 162, 71)),
                    TextBlock::new().text(format!("{}", round.score_t)).font_size(12.0).font_weight(FontWeight::BOLD),
                )),
                StackPanel::new().spacing(6.0).children(t_rows),
            )),
        ));

    let roster_card = panel_card(&format!("Scoreboard  •  Round {}", round.number), roster);

    // Killfeed: last 6 kills up to now with team colors, weapons, HS and assists.
    let mut feed: Vec<View> = Vec::new();
    for ev in recent_kills.iter().rev().take(6) {
        if let GameEvent::Kill {
            t,
            attacker_steam_id,
            victim_steam_id,
            assister_steam_id,
            assisted_flash,
            weapon,
            headshot,
            ..
        } = ev
        {
            let attacker = attacker_steam_id
                .as_deref()
                .map(|sid| player_name(&meta_by_id, sid))
                .unwrap_or("World");
            let attacker_color = attacker_steam_id
                .as_deref()
                .map(&color_of_id)
                .unwrap_or(ACCENT_MUTED);
            let victim = player_name(&meta_by_id, victim_steam_id);
            let victim_color = color_of_id(victim_steam_id);

            let mut parts: Vec<View> = Vec::new();
            parts.push(
                TextBlock::new()
                    .text(attacker)
                    .font_size(12.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(attacker_color)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .max_width(110.0)
                    .into(),
            );
            let mut weapon_text = short_weapon(weapon).to_string();
            if *headshot {
                weapon_text.push_str(" • HS");
            }
            parts.push(
                TextBlock::new()
                    .text(weapon_text)
                    .font_size(11.0)
                    .opacity(0.72)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
            if let Some(assist_sid) = assister_steam_id.as_deref() {
                let assist_name = player_name(&meta_by_id, assist_sid);
                let assist_text = if *assisted_flash {
                    format!("+ {assist_name} (flash)")
                } else {
                    format!("+ {assist_name}")
                };
                parts.push(
                    TextBlock::new()
                        .text(assist_text)
                        .font_size(10.5)
                        .opacity(0.68)
                        .vertical_alignment(VerticalAlignment::Center)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .into(),
                );
            }
            parts.push(
                TextBlock::new()
                    .text("→")
                    .font_size(12.0)
                    .opacity(0.55)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
            parts.push(
                TextBlock::new()
                    .text(victim)
                    .font_size(12.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(victim_color)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .max_width(110.0)
                    .into(),
            );

            feed.push(
                Grid::new()
                    .columns([GridLength::Pixel(40.0), GridLength::STAR])
                    .column_spacing(6.0)
                    .children((
                        TextBlock::new()
                            .text(format_time(*t))
                            .font_family("Consolas")
                            .font_size(11.0)
                            .opacity(0.65)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(0),
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(5.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(1)
                            .children(parts),
                    ))
                    .into(),
            );
        }
    }
    if feed.is_empty() {
        feed.push(caption("No kills yet in this round.").into());
    }
    let killfeed_card = panel_card("Killfeed", StackPanel::new().spacing(5.0).children(feed));

    // Round timeline: bomb plants / defuses / detonations up to now.
    bomb_events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let timeline: Vec<View> = if bomb_events.is_empty() {
        vec![caption("No bomb or defuse events yet.").into()]
    } else {
        bomb_events
            .iter()
            .rev()
            .take(5)
            .map(|(t, label, glyph)| {
                Grid::new()
                    .columns([GridLength::Pixel(40.0), GridLength::Pixel(19.0), GridLength::STAR])
                    .column_spacing(5.0)
                    .children((
                        TextBlock::new()
                            .text(format_time(*t))
                            .font_family("Consolas")
                            .font_size(11.0)
                            .opacity(0.65)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(0),
                        FontIcon::new()
                            .glyph(*glyph)
                            .font_size(12.0)
                            .foreground(ACCENT_WARNING)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(1),
                        TextBlock::new()
                            .text(*label)
                            .font_size(12.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(2),
                    ))
                    .into()
            })
            .collect()
    };
    let timeline_card = panel_card(
        "Round Timeline",
        StackPanel::new().spacing(5.0).children(timeline),
    );

    // Round summary + top damage.
    let win_text = match round.winner.as_deref() {
        Some("CT") => "Counter-Terrorists win the round",
        Some("T") => "Terrorists win the round",
        _ => "Round in progress",
    };
    let reason_text = round
        .reason
        .as_deref()
        .and_then(round_end_reason_label)
        .or_else(|| {
            // Fall back to the bomb events when the demo has no reason code.
            round.events.iter().rev().find_map(|ev| {
                if ev.t() > cur_t {
                    return None;
                }
                match ev {
                    GameEvent::BombDefused { .. } => Some("Bomb defused"),
                    GameEvent::BombExploded { .. } => Some("Bomb detonated"),
                    _ => None,
                }
            })
        });
    let mut summary_children: Vec<View> = vec![
        TextBlock::new()
            .text(win_text)
            .font_size(12.5)
            .font_weight(FontWeight::MEDIUM)
            .into(),
    ];
    if let Some(reason) = reason_text {
        summary_children.push(caption(reason).into());
    }
    summary_children.push(
        caption(&format!(
            "Kills: {}  •  Grenades thrown: {}  •  Final score: {} - {}",
            recent_kills.len(),
            round.grenade_paths.len(),
            replay.final_score_ct,
            replay.final_score_t
        ))
        .into(),
    );

    let mut damage_list: Vec<(&String, i32)> = round
        .damage
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, v)| (k, *v))
        .collect();
    damage_list.sort_by_key(|(_, dmg)| std::cmp::Reverse(*dmg));
    if !damage_list.is_empty() {
        let mut dmg_rows: Vec<View> = Vec::new();
        for (sid, dmg) in damage_list.iter().take(5) {
            let color = color_of_id(sid);
            dmg_rows.push(
                Grid::new()
                    .columns([GridLength::Pixel(10.0), GridLength::STAR, GridLength::Pixel(48.0)])
                    .column_spacing(6.0)
                    .children((
                        Ellipse::new()
                            .width(7.0)
                            .height(7.0)
                            .fill(color)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(0),
                        TextBlock::new()
                            .text(player_name(&meta_by_id, sid.as_str()))
                            .font_size(11.5)
                            .vertical_alignment(VerticalAlignment::Center)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .grid_column(1),
                        TextBlock::new()
                            .text(format!("{dmg} dmg"))
                            .font_size(11.5)
                            .opacity(0.75)
                            .text_alignment(TextAlignment::Right)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(2),
                    ))
                    .into(),
            );
        }
        summary_children.push(
            TextBlock::new()
                .text("Damage this round")
                .font_size(11.5)
                .font_weight(FontWeight::MEDIUM)
                .opacity(0.85)
                .into(),
        );
        summary_children.extend(dmg_rows);
    }
    summary_children.push(
        caption("Use the slider to seek. Playback runs at 20 frames per second and advances to the next round automatically.")
            .into(),
    );
    let summary_card = panel_card(
        "Round Info",
        StackPanel::new().spacing(4.0).children(summary_children),
    );

    StackPanel::new()
        .spacing(10.0)
        .children((roster_card, killfeed_card, timeline_card, summary_card))
        .into()
}

/// Human-readable label for the CS2 `m_eRoundWinReason` code stored in a replay.
fn round_end_reason_label(reason: &str) -> Option<&'static str> {
    match reason.trim() {
        "1" | "19" => Some("Objective: bomb detonated"),
        "7" => Some("Objective: bomb defused"),
        "8" => Some("Counter-Terrorists eliminated the opposing team"),
        "9" => Some("Terrorists eliminated the opposing team"),
        "10" => Some("Round ended in a draw"),
        "15" | "16" => Some("Time expired"),
        "17" => Some("Terrorists surrendered"),
        "18" => Some("Counter-Terrorists surrendered"),
        "" => None,
        _ => None,
    }
}

fn short_weapon(w: &str) -> &str {
    let trimmed = w.trim();
    if trimmed.is_empty() {
        "—"
    } else {
        trimmed
    }
}

fn heat_side_panel(app: &CalovoWinUi) -> View {
    let kind_label = match app.demo.heat_kind {
        0 => "Deaths",
        1 => "Presence",
        _ => "Utility",
    };
    let peak = app.demo.heat_grid.iter().copied().fold(0.0f32, f32::max);
    let active_cells = app.demo.heat_grid.iter().filter(|v| **v > 0.0).count();
    let (r, g, b) = match app.demo.heat_kind {
        0 => (224u8, 64, 52),
        1 => (52, 146, 224),
        _ => (238, 172, 52),
    };
    let stats_card = panel_card(
        &format!("{kind_label} Heatmap"),
        StackPanel::new().spacing(6.0).children((
            caption(&format!(
                "{} × {} grid across all rounds. Brighter cells mean more activity.",
                HEAT_N, HEAT_N
            )),
            caption(&format!("Peak cell value: {peak:.0}  •  Active cells: {active_cells}")),
            Grid::new()
                .columns([GridLength::Pixel(90.0), GridLength::STAR])
                .column_spacing(8.0)
                .children((
                    Rectangle::new()
                        .height(10.0)
                        .fill(Color::argb(210, r, g, b))
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(0),
                    caption("high activity").grid_column(1),
                )),
            caption("Switch between Deaths, Presence and Utility with the buttons above. Filter by side to compare teams."),
        )),
    );
    let tip = panel_card(
        "Tips",
        caption("Deaths show where players die, Presence shows where they spend time, and Utility shows where grenades detonate."),
    );
    StackPanel::new().spacing(10.0).children((stats_card, tip)).into()
}

fn grenade_side_panel(app: &CalovoWinUi, replay: &Replay, round: &Round) -> View {
    let filter = match app.demo.grenade_kind {
        1 => Some("smoke"),
        2 => Some("fire"),
        3 => Some("flash"),
        4 => Some("he"),
        _ => None,
    };
    let meta_by_id: HashMap<&str, &PlayerMeta> = replay
        .players
        .iter()
        .map(|p| (p.steam_id.as_str(), p))
        .collect();
    let mut rows: Vec<View> = Vec::new();
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for path in &round.grenade_paths {
        *counts.entry(path.kind.as_str()).or_insert(0) += 1;
        if let Some(k) = filter {
            if path.kind != k {
                continue;
            }
        }
        let c = grenade_color(&path.kind);
        let dur = match (path.points.first(), path.points.last()) {
            (Some(a), Some(b)) => (b.t - a.t).max(0.0),
            _ => 0.0,
        };
        rows.push(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children((
                    Ellipse::new().width(8.0).height(8.0).fill(c).vertical_alignment(VerticalAlignment::Center),
                    TextBlock::new()
                        .text(format!(
                            "{}  •  {}  •  {:.1}s",
                            path.thrower_steam_id
                                .as_deref()
                                .map(|sid| player_name(&meta_by_id, sid))
                                .unwrap_or("Unknown"),
                            path.kind,
                            dur
                        ))
                        .font_size(12.0),
                ))
                .into(),
        );
    }
    if rows.is_empty() {
        rows.push(caption("No grenades of this type in this round.").into());
    }
    let summary = format!(
        "Smoke {}  •  Fire {}  •  Flash {}  •  HE {}",
        counts.get("smoke").copied().unwrap_or(0),
        counts.get("fire").copied().unwrap_or(0),
        counts.get("flash").copied().unwrap_or(0),
        counts.get("he").copied().unwrap_or(0),
    );
    let list_card = panel_card(
        &format!("Grenade Trajectories  •  Round {}", round.number),
        StackPanel::new().spacing(6.0).children((caption(&summary), StackPanel::new().spacing(4.0).children(rows))),
    );
    let tip = panel_card(
        "Tips",
        caption("Use the round arrows to browse every round. Each line is the flight path of a grenade, the dot is where it lands or detonates."),
    );
    StackPanel::new().spacing(10.0).children((list_card, tip)).into()
}


impl CalovoWinUi {
    pub fn demo_begin_loading(&mut self, file_name: String, path: Option<std::path::PathBuf>) {
        self.demo.loading = true;
        self.demo.loading_done = false;
        self.demo.error = None;
        self.demo.playing = false;
        self.demo.progress = Arc::new(AtomicU32::new(0));
        self.demo.file_name = file_name;
        self.demo.file_path = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bundled replay fixture used only by unit tests to exercise replay rendering helpers.
    fn load_sample_replay() -> Result<Arc<Replay>, String> {
        let json = include_str!("../../assets/sample_replay.json");
        let replay: Replay = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(Arc::new(replay))
    }

    #[test]
    fn sample_replay_loads_with_events_and_frames() {
        let replay = load_sample_replay().expect("sample replay parses");
        assert_eq!(replay.map, "de_inferno");
        assert_eq!(replay.players.len(), 10);
        assert!(!replay.rounds.is_empty());
        let round = &replay.rounds[0];
        assert!(!round.frames.is_empty());
        assert!(!round.events.is_empty());
        assert!(!round.grenade_paths.is_empty());
        let kills = round.events.iter().filter(|e| matches!(e, GameEvent::Kill { .. })).count();
        assert!(kills > 0, "sample replay has kills");
        assert!(calibration(&replay.map).is_some());
        let (a, b) = round_t_range(round);
        assert!(b > a);
        let now = interpolated(round, 10.0);
        assert!(!now.is_empty());
    }

    #[test]
    fn replay_parses_assists_and_reason_codes() {
        let replay = load_sample_replay().expect("sample replay parses");
        let assisted_kill = replay
            .rounds
            .iter()
            .flat_map(|r| r.events.iter())
            .find_map(|e| match e {
                GameEvent::Kill {
                    assister_steam_id: Some(assister),
                    assisted_flash,
                    ..
                } => Some((assister.clone(), *assisted_flash)),
                _ => None,
            });
        let (assister, flashed) = assisted_kill.expect("sample replay contains an assisted kill");
        assert!(!assister.is_empty());
        assert!(flashed, "sample assisted kill is a flash assist");
        assert_eq!(round_end_reason_label("7"), Some("Objective: bomb defused"));
        assert_eq!(
            round_end_reason_label("8"),
            Some("Counter-Terrorists eliminated the opposing team")
        );
        assert_eq!(round_end_reason_label(""), None);
        assert_eq!(round_end_reason_label("999"), None);
    }
}
