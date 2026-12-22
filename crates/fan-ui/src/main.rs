//! fan-curves on-demand UI: a separate process that talks to `fan-daemon` over
//! IPC and fully exits on close — the daemon is the only resident part.
//!
//! Design language ("precision instrument"): layered
//! near-black surfaces, monochrome white at graded opacities, ONE warm-amber
//! accent reserved strictly for live thermal state (operating dot, raw-temp
//! dashed line, status-chip dot). Repaints happen only when the poll thread
//! delivers fresh data (`request_repaint` once per engine tick) or on input —
//! no perpetual animation anywhere.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod charts;
mod client;
mod devpanel;
mod icon;

use fan_core::history;

use eframe::egui::{
    Align2, Button, CentralPanel, Checkbox, Color32, Context, CornerRadius, FontId, Frame, Margin,
    RichText, Sense, Slider, Stroke, Vec2, ViewportBuilder,
};
use fan_core::{ChannelStatus, OutputReason};

use client::{Cmd, Link, UiState};

// ---- palette: monochrome white at graded opacities.
// NOTE Color32 stores PREMULTIPLIED alpha — white-at-alpha must come from
// from_white_alpha (components > alpha render as additive/solid white).
// (from_white_alpha is not const — equal-component premultiplied IS white-at-alpha.)
pub const CANVAS: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0d);
pub const CARD: Color32 = Color32::from_rgb(0x11, 0x11, 0x16);
pub const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20);
pub const TEXT: Color32 = Color32::from_rgba_premultiplied(230, 230, 230, 230);
pub const DIM: Color32 = Color32::from_rgba_premultiplied(140, 140, 140, 140);
pub const FAINT: Color32 = Color32::from_rgba_premultiplied(90, 90, 90, 90);
pub const AMBER: Color32 = Color32::from_rgb(0xff, 0x9e, 0x5e);

/// The two fixed window sizes: simple and developer.
const SIMPLE_SIZE: [f32; 2] = [1010.0, 660.0];
const DEV_SIZE: [f32; 2] = [1336.0, 830.0];
/// Sidebar column width; the grid is `252 | * | dev panel`.
const SIDEBAR_WIDTH: f32 = 252.0;

fn main() -> eframe::Result {
    let sim = std::env::args().any(|arg| arg == "--sim");
    if sim && (std::env::var_os("FAN_CURVES_SOCKET").is_none()
        || std::env::var_os("FAN_CURVES_SOCKET").as_deref() == Some(std::ffi::OsStr::new("fan-curves-daemon.sock"))) {
        // Keep a demo daemon away from the live daemon's single-instance lock.
        std::env::set_var("FAN_CURVES_SOCKET", format!("fan-curves-sim-{}.sock", std::process::id()));
    }
    // ONE window only: the first instance holds a lock socket; a later launch
    // asks it to come to the front and exits instead of opening a second
    // window (two live mirrors polling the daemon bought nothing).
    let Some(instance_lock) = single_instance() else {
        return Ok(());
    };
    // Developer mode is the launch default; the sidebar chip under Pause
    // drops back to the simple window.
    let dev = true;
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size(if dev { DEV_SIZE } else { SIMPLE_SIZE })
            .with_position([100.0, 100.0])
            .with_resizable(false)
            // No size changes at all (2026-08-07): the in-app size chip is
            // gone, so the caption's maximize button must go too — resizable
            // false alone leaves it live, and a maximized fixed-layout window
            // would have no way back.
            .with_maximize_button(false)
            .with_title("Fan Curves")
            // The same mark the tray shows.
            .with_icon(icon::icon_data()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Fan Curves",
        options,
        Box::new(|cc| {
            // Monochrome + amber only: egui's default blue selection/accents are
            // off-palette. Selection becomes a faint white wash.
            let mut visuals = eframe::egui::Visuals::dark();
            visuals.selection.bg_fill = Color32::from_white_alpha(22);
            visuals.selection.stroke = Stroke::new(1.0_f32, HAIRLINE);
            visuals.hyperlink_color = TEXT;
            visuals.panel_fill = CANVAS;
            cc.egui_ctx.set_visuals(visuals);
            let link = client::start(cc.egui_ctx.clone(), sim);
            let focus_requested = watch_instance_lock(instance_lock, cc.egui_ctx.clone());
            Ok(Box::new(App {
                link,
                focus_requested,
                selected: 0,
                dev,
                draft: None,
                draft_epoch: 0,
                push_pending: false,
                drag: None,
                baseline: None,
                undo: Vec::new(),
                redo: Vec::new(),
                // Timezone lookup is only safe before other threads exist.
                utc_offset_secs: time::UtcOffset::current_local_offset()
                    .map(|o| o.whole_seconds() as i64)
                    .unwrap_or(0),
                viewport: history::Viewport::default(),
                drag_remainder: 0.0,
                hint: None,
                fixed_drag: None,
            }))
        }),
    );
    // The simulated daemon was spawned for this window alone, on a socket no
    // other process uses; without this it would keep running after the
    // window closes.
    if sim {
        client::shutdown_daemon();
    }
    result
}

struct App {
    link: Link,
    /// Set by the instance-lock thread when a second launch knocked — the next
    /// frame raises this window instead.
    focus_requested: std::sync::Arc<std::sync::atomic::AtomicBool>,
    selected: usize,
    dev: bool,
    /// The profile the UI edits. Seeded from the daemon and re-seeded whenever
    /// the daemon's copy is replaced (preset switch, reconnect) — otherwise a
    /// half-finished local edit would be clobbered every poll.
    draft: Option<fan_core::Profile>,
    draft_epoch: u64,
    push_pending: bool,
    /// Index of the curve point being dragged, across frames.
    drag: Option<usize>,
    /// Point list as it was when the current gesture started — one drag has to
    /// produce ONE undo entry, not one per mouse-move.
    baseline: Option<(usize, Vec<fan_core::CurvePoint>, String)>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    utc_offset_secs: i64,
    viewport: history::Viewport,
    /// Sub-sample drag leftover, so a slow drag still pans.
    drag_remainder: f32,
    /// Why the last edit was refused, and since when (shown for `HINT_SECONDS`).
    hint: Option<(String, std::time::Instant)>,
    /// The fixed-speed slider's notch while the pointer holds it. The value
    /// goes to the daemon on release: every command holds the engine lock
    /// through the EC writes, so one per drag frame would queue up.
    fixed_drag: Option<usize>,
}

/// Fixed-speed slider notches: 0 is off, 1 to 19 are 10 % to 100 % in 5 %
/// steps. It starts at 10 %, because 0 % belongs to "Stop the fans" (and a
/// GPU fan at 0 % is driver automatic).
const FIXED_MAX_NOTCH: usize = 19;

fn fixed_notch_to_percent(notch: usize) -> Option<u8> {
    (notch > 0).then(|| (5 + 5 * notch.min(FIXED_MAX_NOTCH)) as u8)
}

/// The nearest notch; a percent set from the command line can fall between.
fn fixed_percent_to_notch(percent: Option<u8>) -> usize {
    percent.map_or(0, |p| (usize::from(p).clamp(10, 100) + 2) / 5 - 1)
}

/// Undo covers curve edits AND preset switches — a preset click overwrites
/// every curve and every response knob, far too much to lose to one click.
enum Edit {
    Curve {
        channel: usize,
        before: Vec<fan_core::CurvePoint>,
        after: Vec<fan_core::CurvePoint>,
        before_name: String,
    },
    Tuning {
        before: fan_core::TuningSnapshot,
        after: fan_core::TuningSnapshot,
    },
}

const UNDO_CAP: usize = 100;

/// How long a refused-edit hint stays at the bottom of the window.
const HINT_SECONDS: f32 = 7.0;

impl App {
    /// "Run all fans at N% speed": a slider whose left end is off. It shows
    /// the dragged notch while the pointer holds it, then the value sent,
    /// then what the daemon reports.
    fn fixed_speed_slider(&mut self, ui: &mut eframe::egui::Ui, snap: &Snapshot) {
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin { left: 4, right: 4, top: 8, bottom: 6 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let shown = match self.fixed_drag {
                    Some(notch) => fixed_notch_to_percent(notch),
                    None => snap.fixed_speed,
                };
                let text = match shown {
                    Some(p) => format!("Run all fans at {p}% speed"),
                    None => "Run all fans at a fixed speed: off".to_string(),
                };
                ui.label(RichText::new(text).font(FontId::proportional(12.0)).color(TEXT));
                ui.add_space(2.0);
                // The label lines up with the button captions above; the
                // track gets a little more room so the knob clears the edge.
                let mut notch = self.fixed_drag.unwrap_or(fixed_percent_to_notch(snap.fixed_speed));
                let r = ui
                    .horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.spacing_mut().slider_width = ui.available_width() - 4.0;
                        ui.add_enabled(snap.connected, Slider::new(&mut notch, 0..=FIXED_MAX_NOTCH).show_value(false))
                    })
                    .inner;
                if r.changed() {
                    self.fixed_drag = Some(notch);
                }
                // Send on release; a keyboard step has no pointer down and
                // goes at once.
                if let Some(notch) = self.fixed_drag.filter(|_| !r.is_pointer_button_down_on()) {
                    self.fixed_drag = None;
                    let percent = fixed_notch_to_percent(notch);
                    if percent != snap.fixed_speed {
                        self.link.set_fixed_speed(ui.ctx(), percent);
                    }
                }
                r.on_hover_text(format!(
                    "Temporarily hold the fans at one speed. Slide fully left to turn it off and \
                     restore curves or firmware control. At 100%, every detected fan header runs \
                     at full speed. Below 100%, only fans that a channel drives and that have a \
                     temperature reading follow the slider; headers in no channel stay on the BIOS \
                     curve. When a channel reaches the trial-stop temperature limit (at most {:.0} °C) \
                     and its curve asks for more than the slider, the curves take over.",
                    fan_core::STOP_ALL_MAX_TEMP_C
                ));
            });
    }

    /// The refused-edit hint: an overlay pill at the bottom edge of the
    /// window. An overlay, not a layout row, because the window sizes are
    /// fixed; it takes no input. No fade: one scheduled repaint clears it.
    fn draw_hint(&mut self, ctx: &Context) {
        let Some((text, since)) = &self.hint else { return };
        let left = HINT_SECONDS - since.elapsed().as_secs_f32();
        if left <= 0.0 {
            self.hint = None;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(left));
        eframe::egui::Area::new(eframe::egui::Id::new("refused-edit-hint"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -26.0))
            .order(eframe::egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_rgb(0x1a, 0x1a, 0x21))
                    .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(66)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(16, 10))
                    .shadow(GLOW)
                    .show(ui, |ui| {
                        ui.set_max_width(620.0);
                        ui.label(RichText::new(text).font(FontId::proportional(12.0)).color(TEXT));
                    });
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        // Snapshot the shared state; the lock is held only for the copy.
        let (snap, remote_profile, remote_epoch, inventory, version) = {
            let st = self.link.state.lock().unwrap();
            (
                Snapshot::from(&st, self.selected),
                st.profile.clone(),
                st.profile_epoch,
                st.inventory.clone(),
                st.daemon_version.clone(),
            )
        };
        self.selected = snap.selected;

        // A second launch knocked on the instance lock: this window IS the
        // app now — unminimize and take focus.
        if self.focus_requested.swap(false, std::sync::atomic::Ordering::Relaxed) {
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
        }

        // Re-seed the draft when the daemon's profile was replaced under us
        // (first connect, preset switch) — never on an ordinary status poll,
        // which would fight the user's in-flight edit.
        if self.draft.is_none() || self.draft_epoch != remote_epoch {
            if let Some(p) = remote_profile {
                self.draft = Some(p);
                self.draft_epoch = remote_epoch;
            }
        }

        self.handle_shortcuts(ctx);

        CentralPanel::default()
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin::same(14)))
            .show(ctx, |ui| {
                // Grid: sidebar 252 | charts * | dev 300. No in-app title
                // row — the OS caption already carries the icon and name.
                ui.horizontal_top(|ui| {
                    let full_h = ui.available_height();

                    // --- sidebar
                    ui.allocate_ui_with_layout(
                        Vec2::new(SIDEBAR_WIDTH, full_h),
                        eframe::egui::Layout::top_down(eframe::egui::Align::Min),
                        |ui| self.sidebar(ui, &snap),
                    );
                    ui.add_space(26.0);

                    // --- dev panel LAST in the row, so reserve its width now
                    // (incl. the item_spacing egui inserts after the charts
                    // allocation — without it the row overflows by that much
                    // and the panel's right border is clipped off).
                    let dev_w = if self.dev {
                        devpanel::PANEL_WIDTH + 26.0 + ui.spacing().item_spacing.x
                    } else {
                        0.0
                    };
                    let charts_w = (ui.available_width() - dev_w).max(200.0);

                    // --- charts column: ONE card holding the channel header,
                    // the curve, the hint and the history strip.
                    let inner_w = charts_w - 36.0;
                    // Allocate the exact region FIRST: a right-to-left layout
                    // inside the card would otherwise claim the whole row,
                    // including the space reserved for the dev panel.
                    ui.allocate_ui_with_layout(
                        Vec2::new(charts_w, full_h),
                        eframe::egui::Layout::top_down(eframe::egui::Align::Min),
                        |ui| {
                    card_frame().show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_height(full_h - 34.0);
                        let strip_h = if self.dev { 156.0 } else { 0.0 };
                        let hint_h = if self.dev { 22.0 } else { 0.0 };
                        let curve_h = (full_h - strip_h - hint_h - 74.0).max(120.0);

                        let snap = self.chart_card(ui, snap, inner_w, curve_h);

                        if self.dev {
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(
                                        "Drag points · double-click adds · right-click removes · \
                                         Ctrl+Z undo, Ctrl+Y redo.",
                                    )
                                    .font(FontId::proportional(10.0))
                                    .color(FAINT),
                                );
                                ui.with_layout(
                                    eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                                    |ui| {
                                        // LIVE only appears while scrolled back.
                                        if !self.viewport.is_live()
                                            && ui
                                                .add(text_button("LIVE"))
                                                .on_hover_text("Back to now")
                                                .clicked()
                                        {
                                            self.viewport.to_live();
                                        }
                                        if ui
                                            .add(text_button("CLEAR"))
                                            .on_hover_text(
                                                "Clear the recorded history on every channel — the \
                                                 strip starts fresh from the right edge.",
                                            )
                                            .clicked()
                                        {
                                            // Daemon-side too: the daemon is
                                            // where history lives, and a
                                            // mirror-only clear would refill
                                            // on the next launch.
                                            let _ = self.link.tx.send(Cmd::ClearHistory);
                                            self.viewport.to_live();
                                        }
                                    },
                                );
                            });
                            let (rect, response) = ui.allocate_exact_size(
                                Vec2::new(inner_w, strip_h),
                                Sense::click_and_drag(),
                            );
                            let mut snap = snap;
                            snap.hover_x = response
                                .hovered()
                                .then(|| ui.input(|i| i.pointer.hover_pos()))
                                .flatten()
                                .map(|p| p.x);
                            snap.utc_offset_secs = self.utc_offset_secs;
                            self.scroll_strip(ui, &response, rect, &mut snap);
                            charts::draw_history_strip(ui.painter(), rect, &snap);
                        }
                    });
                        },
                    );

                    // --- developer panel, on the RIGHT, and ONE card rather
                    // than a stack of boxes.
                    if self.dev {
                        ui.add_space(26.0);
                        let mut edited = devpanel::Edited::default();
                        if let Some(draft) = self.draft.as_mut() {
                            ui.allocate_ui_with_layout(
                                Vec2::new(devpanel::PANEL_WIDTH, full_h),
                                eframe::egui::Layout::top_down(eframe::egui::Align::Min),
                                |ui| {
                                    card_frame().show(ui, |ui| {
                                        ui.set_width(devpanel::PANEL_WIDTH - 36.0);
                                        ui.set_height(full_h - 34.0);
                                        edited = devpanel::draw(
                                            ui,
                                            draft,
                                            self.selected,
                                            &inventory,
                                            &version,
                                        );
                                    });
                                },
                            );
                        }
                        if let Some(text) = edited.hint.take() {
                            self.hint = Some((text, std::time::Instant::now()));
                        }
                        if edited.any {
                            // A TUNING edit renames the profile "Custom" and
                            // clears the preset highlight; app-level switches
                            // deliberately do not.
                            if edited.tuning {
                                if let Some(d) = self.draft.as_mut() {
                                    d.name = "Custom".into();
                                }
                            }
                            self.push_pending = true;
                        }
                    }
                });
            });

        self.draw_hint(ctx);

        // One push per frame at most, and only when something actually moved.
        if self.push_pending {
            if let Some(draft) = &self.draft {
                let _ = self.link.tx.send(Cmd::Update(Box::new(draft.clone())));
            }
            self.push_pending = false;
        }
    }
}

/// Everything one frame needs, copied out of the shared state.
pub struct Snapshot {
    pub connected: bool,
    pub daemon_version: String,
    pub applying: bool,
    pub fixed_speed: Option<u8>,
    pub fixed_speed_pending: bool,
    pub fans_stopped: bool,
    pub fans_stopped_pending: bool,
    pub read_only: bool,
    pub simulated: bool,
    pub profile_name: String,
    pub channels: Vec<ChannelStatus>,
    pub curve: Vec<fan_core::CurvePoint>,
    pub history: Vec<client::HistorySample>,
    pub last_error: Option<String>,
    pub selected: usize,
    // Tuning the why-chip quotes back at the user, for the selected channel.
    pub slew_up: f64,
    pub slew_down: f64,
    pub hysteresis_c: f64,
    pub zero_snap_percent: f64,
    pub averaging_seconds: f64,
    /// Pointer x over the history strip, when hovering it.
    pub hover_x: Option<f32>,
    /// Local UTC offset, captured once at startup (std has no timezone data).
    pub utc_offset_secs: i64,
    pub autostart: bool,
    /// False while the strip is scrolled back — the live amber dots and the
    /// counting-up stopped span are hidden then.
    pub is_live: bool,
    /// The clock lines the strip draws for the selected channel.
    pub heat: fan_core::HeatSources,
}

impl Snapshot {
    fn from(st: &UiState, selected: usize) -> Self {
        // An empty channel list (no status yet, or a reply that did not parse)
        // must not move the selection. The developer panel and the curve
        // editor both edit the selected channel, and a silent jump to channel
        // 0 once sent a click meant for the GPU channel to the CPU cooler.
        // Every use goes through `.get`, so a kept index is safe.
        let selected = if st.channels.is_empty() { selected } else { selected.min(st.channels.len() - 1) };
        let ch = st.profile.as_ref().and_then(|p| p.channels.get(selected));
        Self {
            slew_up: ch.map_or(8.0, |c| c.slew_up_percent_per_sec),
            slew_down: ch.map_or(8.0, |c| c.slew_down_percent_per_sec),
            hysteresis_c: ch.map_or(3.0, |c| c.hysteresis_c),
            averaging_seconds: ch.map_or(20.0, |c| c.averaging_seconds),
            hover_x: None,
            heat: ch.map_or(fan_core::HeatSources { cpu: true, gpu: true }, |c| c.heat_sources()),
            utc_offset_secs: 0,
            autostart: st.inventory.autostart,
            zero_snap_percent: st.profile.as_ref().map_or(20.0, |p| {
                if p.zero_snap_enabled { p.zero_snap_percent } else { 0.0 }
            }),
            connected: st.connected,
            daemon_version: st.daemon_version.clone(),
            applying: st.applying,
            fixed_speed: st.displayed_overrides().0,
            fixed_speed_pending: st.pending_fixed_speed != 0,
            fans_stopped: st.displayed_overrides().1,
            fans_stopped_pending: st.pending_stop_toggles != 0,
            read_only: st.read_only,
            simulated: st.inventory.simulated,
            profile_name: st.profile_name.clone(),
            channels: st.channels.clone(),
            curve: st
                .profile
                .as_ref()
                .and_then(|p| p.channels.get(selected))
                .map(|c| c.points.clone())
                .unwrap_or_default(),
            // Filled by the caller from the viewport (needs &mut for spill reads).
            history: Vec::new(),
            is_live: true,
            last_error: st.last_error.clone(),
            selected,
        }
    }
}

impl App {
    /// Mouse editing of the selected channel's curve, plus the undo bookkeeping
    /// that turns one gesture into one entry.
    fn edit_curve(
        &mut self,
        ui: &eframe::egui::Ui,
        response: &eframe::egui::Response,
        rect: eframe::egui::Rect,
        channel: usize,
    ) {
        let Some(draft) = self.draft.as_mut() else { return };
        let Some(ch) = draft.channels.get_mut(channel) else { return };

        // Remember the pre-gesture state before the first mutation of it.
        if self.baseline.is_none() {
            self.baseline = Some((channel, ch.points.clone(), draft.name.clone()));
        }

        let edit = charts::edit_curve(ui, response, rect, &mut ch.points, &mut self.drag);
        if edit.changed {
            self.push_pending = true;
        }
        if edit.committed {
            let after = ch.points.clone();
            if let Some((base_ch, before, before_name)) = self.baseline.take() {
                if base_ch == channel && before != after {
                    // A curve edit renames the profile "Custom" and clears the
                    // redo branch.
                    draft.name = "Custom".into();
                    self.undo.push(Edit::Curve { channel, before, after, before_name });
                    if self.undo.len() > UNDO_CAP {
                        self.undo.remove(0);
                    }
                    self.redo.clear();
                    self.push_pending = true;
                }
            }
        }
        // Between gestures the baseline follows the live state.
        if self.drag.is_none() && !edit.changed {
            self.baseline = None;
        }
    }

    /// Scrollback: wheel pans ~1 min a notch (10× with Shift), drag follows the
    /// cursor, double-click returns to live. Fills the snapshot's window from
    /// the viewport, which is the only place the spill file is read.
    fn scroll_strip(
        &mut self,
        ui: &eframe::egui::Ui,
        response: &eframe::egui::Response,
        rect: eframe::egui::Rect,
        snap: &mut Snapshot,
    ) {
        const NOTCH: i64 = 60; // ≈ 1 min at the ~1 s tick
        let mut st = self.link.state.lock().unwrap();
        let Some(h) = st.history.get_mut(snap.selected) else { return };

        if response.double_clicked() {
            self.viewport.to_live();
        }
        if response.hovered() {
            let (scroll, shift) = ui.input(|i| (i.raw_scroll_delta.y, i.modifiers.shift));
            if scroll != 0.0 {
                let notches = (scroll / 50.0).round().clamp(-4.0, 4.0) as i64;
                // Wheel UP goes into the past.
                self.viewport.scroll_by(-notches * NOTCH * if shift { 10 } else { 1 }, h);
            }
        }
        if response.dragged() {
            // Dragging right pulls older samples in. Keep the fractional
            // remainder so slow drags still move.
            let px_per_sample = (rect.width() - 60.0).max(1.0) / (history::RING - 1) as f32;
            self.drag_remainder += response.drag_delta().x / px_per_sample;
            let whole = self.drag_remainder.trunc();
            if whole != 0.0 {
                self.drag_remainder -= whole;
                self.viewport.scroll_by(-(whole as i64), h);
            }
        } else {
            self.drag_remainder = 0.0;
        }

        let (samples, live) = self.viewport.samples(h);
        snap.history = samples;
        snap.is_live = live;
    }

    /// The fixed size for the current mode (simple or dev).
    fn apply_fixed_size(&self, ctx: &Context) {
        let s = if self.dev { DEV_SIZE } else { SIMPLE_SIZE };
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::InnerSize(Vec2::new(s[0], s[1])));
    }

    /// Adopt a preset locally (so it is undoable) and tell the daemon.
    fn adopt_preset(&mut self, name: &'static str) {
        if let Some(draft) = self.draft.as_mut() {
            let before = draft.capture_tuning();
            let preset = if name == "quiet" {
                fan_core::Profile::mac_book_like()
            } else {
                fan_core::Profile::performance()
            };
            draft.adopt_tuning(&preset);
            let after = draft.capture_tuning();
            // Re-clicking the preset you are already on must push nothing.
            if before != after {
                self.undo.push(Edit::Tuning { before, after });
                if self.undo.len() > UNDO_CAP {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
            self.baseline = None;
        }
        let _ = self.link.tx.send(Cmd::Preset(name));
    }

    /// Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z.
    fn handle_shortcuts(&mut self, ctx: &Context) {
        use eframe::egui::{Key, Modifiers};
        let (undo, redo) = ctx.input(|i| {
            (
                i.key_pressed(Key::Z) && i.modifiers.matches_logically(Modifiers::CTRL),
                (i.key_pressed(Key::Y) && i.modifiers.matches_logically(Modifiers::CTRL))
                    || (i.key_pressed(Key::Z)
                        && i.modifiers.matches_logically(Modifiers::CTRL | Modifiers::SHIFT)),
            )
        });
        if undo {
            self.step_history(true);
        } else if redo {
            self.step_history(false);
        }
    }

    fn step_history(&mut self, undo: bool) {
        let Some(draft) = self.draft.as_mut() else { return };
        let entry = if undo { self.undo.pop() } else { self.redo.pop() };
        let Some(entry) = entry else { return };
        let opposite = match entry {
            Edit::Curve { channel, before, after, before_name } => {
                let (target, name) = if undo {
                    (before.clone(), before_name.clone())
                } else {
                    (after.clone(), "Custom".to_string())
                };
                if let Some(ch) = draft.channels.get_mut(channel) {
                    ch.points = target;
                }
                draft.name = name;
                self.selected = channel; // make the restore visible
                Edit::Curve { channel, before, after, before_name }
            }
            Edit::Tuning { before, after } => {
                // Re-capture first, so behaviour-slider edits made AFTER the
                // preset switch survive the round trip instead of vanishing.
                let live = draft.capture_tuning();
                draft.apply_tuning(if undo { &before } else { &after });
                if undo {
                    Edit::Tuning { before, after: live }
                } else {
                    Edit::Tuning { before: live, after }
                }
            }
        };
        if undo {
            self.redo.push(opposite);
        } else {
            self.undo.push(opposite);
        }
        self.baseline = None;
        self.push_pending = true;
    }

    /// Sidebar: hero, status chip, preset cards, pause, developer chip.
    fn sidebar(&mut self, ui: &mut eframe::egui::Ui, snap: &Snapshot) {
        let ch = snap.channels.get(snap.selected);

        // Hero label: which channel, and the window that actually drives it.
        let label = match ch {
            Some(c) => format!("{} · {} AVG", c.name, format_avg(snap.averaging_seconds)),
            None => "NO CHANNEL".to_string(),
        };
        ui.label(
            RichText::new(label.to_uppercase())
                .font(FontId::proportional(10.0))
                .color(FAINT),
        );

        // Hero numeral: integer big, fraction small — the rolling average.
        let avg = ch.map(|c| c.effective_temp).unwrap_or(f64::NAN);
        let avg = if avg.is_nan() { ch.and_then(|c| c.raw_temp).unwrap_or(f64::NAN) } else { avg };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if avg.is_nan() {
                ui.label(RichText::new("—").font(FontId::proportional(58.0)).color(TEXT));
            } else {
                let whole = avg.trunc();
                let frac = ((avg - whole) * 10.0).round().abs() as i64;
                ui.label(RichText::new(format!("{whole:.0}")).font(FontId::proportional(58.0)).color(TEXT));
                ui.label(
                    RichText::new(format!(".{frac}°"))
                        .font(FontId::proportional(26.0))
                        .color(Color32::from_white_alpha(102)),
                );
            }
        });

        // Status chip: pill + dot, the dot amber only while genuinely live.
        let (dot, text) = if !snap.connected {
            (FAINT, "Daemon not running".to_string())
        } else if snap.fixed_speed_pending || snap.fans_stopped_pending {
            let text = if let Some(p) = snap.fixed_speed {
                format!("Setting all fans to {p}%…")
            } else if snap.fans_stopped {
                "Stopping the fans…".to_string()
            } else {
                "Restoring fan control…".to_string()
            };
            (AMBER, text)
        } else if let Some(p) = snap.fixed_speed.filter(|_| ch.is_some_and(|c| c.reason == OutputReason::FixedSpeed)) {
            (AMBER, format!("Fixed speed — all fans at {p}%"))
        } else if snap.fans_stopped && ch.is_some_and(|c| c.reason == OutputReason::FansStopped) {
            (AMBER, "Fans stopped — override".to_string())
        } else if !snap.applying {
            (Color32::from_white_alpha(102), "Paused — fans on the BIOS curve".to_string())
        } else if ch.is_none_or(|c| c.raw_temp.is_none()) {
            (AMBER, "No temp sensor — assign in Developer mode".to_string())
        } else if snap.simulated {
            (AMBER, "Simulation — demo data".to_string())
        } else if ch.is_some_and(|c| !c.applied) {
            (Color32::from_white_alpha(102), "Automatic control".to_string())
        } else {
            (AMBER, "Curves active".to_string())
        };
        ui.add_space(6.0);
        Frame::new()
            .fill(Color32::from_white_alpha(10))
            .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(20)))
            .corner_radius(CornerRadius::same(255)) // pill (u8 radius, so max out)
            .inner_margin(Margin::symmetric(10, 6))
            .shadow(GLOW)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.5, dot);
                    ui.label(
                        RichText::new(text).font(FontId::proportional(11.0)).color(Color32::from_white_alpha(179)),
                    );
                });
            });

        ui.add_space(32.0);
        ui.label(RichText::new("P R O F I L E").font(FontId::proportional(10.0)).color(FAINT));
        ui.add_space(10.0);

        let quiet_on = snap.profile_name == "Quiet (MacBook-like)";
        let perf_on = snap.profile_name == "Performance";
        if preset_card(ui, "Quiet", "MacBook-like — silent floor, unhurried ramps", quiet_on) {
            self.adopt_preset("quiet");
        }
        ui.add_space(8.0);
        if preset_card(ui, "Performance", "Cooling first — earlier, steeper steps", perf_on) {
            self.adopt_preset("performance");
        }
        if !quiet_on && !perf_on {
            ui.add_space(8.0);
            ui.label(
                RichText::new("Custom curve — tuned by hand")
                    .font(FontId::proportional(11.0))
                    .color(Color32::from_white_alpha(102)),
            );
        }

        ui.add_space(18.0);
        let pause_label = if snap.applying { "Pause — fans to BIOS" } else { "Resume curves" };
        let button = Button::new(
            RichText::new(pause_label)
                .font(FontId::proportional(12.0))
                .color(if snap.applying { TEXT } else { Color32::from_rgb(0x0b, 0x0b, 0x0e) }),
        )
        .fill(if snap.applying { CARD } else { Color32::from_white_alpha(235) })
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(ui.available_width(), 34.0));
        if ui.add_enabled(snap.connected, button).clicked() {
            let _ = self
                .link
                .tx
                .send(if snap.applying { Cmd::Pause } else { Cmd::Apply });
        }

        // The mode toggle, seated under Pause since 2026-08-07 (it lived in
        // the removed in-app title row before). Same geometry and type size
        // as the Pause button above so the sidebar column reads as one stack.
        ui.add_space(8.0);
        let dev_button = Button::new(
            RichText::new("Developer Mode")
                .font(FontId::proportional(12.0))
                .color(TEXT),
        )
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(ui.available_width(), 34.0));
        if ui
            .add(dev_button)
            .on_hover_text("Show or hide the developer panel, the history strip and curve editing")
            .clicked()
        {
            self.dev = !self.dev;
            self.apply_fixed_size(ui.ctx());
        }

        if self.dev {
            ui.add_space(8.0);
            self.fixed_speed_slider(ui, snap);

            ui.add_space(8.0);
            let stop_button = Button::new(
                RichText::new(if snap.fans_stopped { "Fans stopped: ON" } else { "Stop the fans" })
                    .font(FontId::proportional(12.0))
                    .color(if snap.fans_stopped { Color32::from_rgb(0x0b, 0x0b, 0x0e) } else { TEXT }),
            )
            .fill(if snap.fans_stopped { Color32::from_white_alpha(235) } else { CARD })
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(ui.available_width(), 34.0));
            if ui.add_enabled(snap.connected, stop_button)
                .on_hover_text(format!(
                    "Temporarily stop every fan that a channel drives and that has a temperature \
                     reading. Headers in no channel stay on the BIOS curve. GPU fans go to the \
                     driver's automatic control, so the driver decides their speed. \
                     The stop ends by itself when any channel reaches the trial-stop temperature \
                     limit (at most {:.0} °C). Turn off to restore curves or firmware control.",
                    fan_core::STOP_ALL_MAX_TEMP_C
                ))
                .clicked()
            {
                self.link.toggle_fans_stopped(ui.ctx());
            }
        }

        // Footer pinned to the bottom of the sidebar, with the residency
        // switch above it.
        ui.with_layout(eframe::egui::Layout::bottom_up(eframe::egui::Align::LEFT), |ui| {
            let line = if snap.connected {
                format!(
                    "daemon v{}{}{}",
                    snap.daemon_version,
                    if snap.simulated { " · simulation" } else { "" },
                    if snap.read_only { " · profile read-only" } else { "" }
                )
            } else {
                snap.last_error.clone().unwrap_or_else(|| "daemon unreachable".into())
            };
            ui.label(RichText::new(line).font(FontId::proportional(10.0)).color(FAINT));
            ui.add_space(8.0);

            let mut on = snap.autostart;
            if ui
                .add_enabled(
                    snap.connected,
                    Checkbox::new(
                        &mut on,
                        RichText::new("Start with Windows")
                            .font(FontId::proportional(11.5))
                            .color(Color32::from_white_alpha(140)),
                    ),
                )
                .on_hover_text(
                    "Register the logon tasks that start the fan daemon (elevated, hidden) and \
                     the tray icon. The daemon is the resident part — this window is on-demand \
                     and can be closed freely.",
                )
                .changed()
            {
                let _ = self.link.tx.send(Cmd::SetAutostart(on));
            }
        });
    }

    /// The chart card: channel segments + live detail in the header, then the
    /// curve editor. Returns the snapshot with any same-frame edit applied.
    fn chart_card(
        &mut self,
        ui: &mut eframe::egui::Ui,
        snap: Snapshot,
        width: f32,
        curve_h: f32,
    ) -> Snapshot {
        // Header row: segmented channel control, SIM tag, detail readout.
        ui.horizontal(|ui| {
            Frame::new()
                .fill(Color32::from_white_alpha(10))
                .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(18)))
                .corner_radius(CornerRadius::same(11))
                .inner_margin(Margin::same(3))
                .shadow(GLOW)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, c) in snap.channels.iter().enumerate() {
                            let on = i == snap.selected;
                            let segment = match (c.effective_temp.is_nan(), c.raw_temp) {
                                (false, _) => format!("{:.0}° · {:.0}%", c.effective_temp, c.output_percent),
                                (true, Some(r)) => format!("{r:.0}° · {:.0}%", c.output_percent),
                                _ => "—".to_string(),
                            };
                            let button = Button::new(
                                RichText::new(format!("{}   {}", c.name, segment))
                                    .font(FontId::proportional(12.0))
                                    .color(if on { TEXT } else { DIM }),
                            )
                            .fill(if on { Color32::from_white_alpha(26) } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(8));
                            if ui.add(button).clicked() {
                                self.selected = i;
                            }
                        }
                    });
                });

            if snap.simulated {
                ui.add_space(8.0);
                ui.label(RichText::new("S I M").font(FontId::proportional(9.0)).color(DIM));
            }

            // Detail line, right-aligned: raw temp (dev), rpm, preview note.
            ui.with_layout(eframe::egui::Layout::right_to_left(eframe::egui::Align::Center), |ui| {
                if let Some(c) = snap.channels.get(snap.selected) {
                    let mut parts: Vec<String> = Vec::new();
                    if c.raw_temp.is_none() {
                        parts.push("no temp sensor".into());
                    } else if self.dev {
                        parts.push(format!("now {:.1}°", c.raw_temp.unwrap_or(f64::NAN)));
                    }
                    if let Some(r) = rpm_line(&c.rpms, c.applied && c.output_percent > 0.0) {
                        parts.push(r);
                    }
                    if !c.applied {
                        parts.push("automatic / not applied".into());
                    }
                    // Truncate to the space beside the channel tabs: a
                    // four-header rpm list plus the "not applied" note is
                    // wider than that. Hover shows the whole line.
                    ui.add(
                        eframe::egui::Label::new(
                            RichText::new(parts.join(" · "))
                                .font(FontId::monospace(11.5))
                                .color(DIM),
                        )
                        .truncate(),
                    );
                }
            });
        });
        ui.add_space(4.0);

        // Curve chart — editable in developer mode only.
        let sense = if self.dev { Sense::click_and_drag() } else { Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, curve_h), sense);
        if self.dev {
            self.edit_curve(ui, &response, rect, snap.selected);
        }
        // An edit made this frame must be drawn this frame.
        let mut snap = snap;
        if let Some(d) = self.draft.as_ref() {
            if let Some(c) = d.channels.get(snap.selected) {
                snap.curve = c.points.clone();
            }
        }
        let hover = if self.dev { response.hover_pos() } else { None };
        charts::draw_curve_chart(ui.painter(), rect, &snap, hover);
        snap
    }
}

/// A selectable preset card: title + subtitle, ring when active.
fn preset_card(ui: &mut eframe::egui::Ui, title: &str, subtitle: &str, on: bool) -> bool {
    let width = ui.available_width();
    let response = Frame::new()
        .fill(if on { Color32::from_white_alpha(16) } else { CARD })
        .stroke(Stroke::new(1.0_f32, if on { Color32::from_white_alpha(66) } else { Color32::from_white_alpha(28) }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .shadow(GLOW)
        .show(ui, |ui| {
            ui.set_width(width - 26.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .font(FontId::proportional(13.0))
                        .color(if on { TEXT } else { DIM }),
                );
                if on {
                    ui.with_layout(
                        eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                        |ui| {
                            // Drawn, not typed: the default font has no U+2713
                            // and renders it as a tofu box.
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                            let c = r.center();
                            let stroke = Stroke::new(1.6_f32, TEXT);
                            ui.painter().line_segment(
                                [c + Vec2::new(-4.5, 0.0), c + Vec2::new(-1.0, 3.5)],
                                stroke,
                            );
                            ui.painter().line_segment(
                                [c + Vec2::new(-1.0, 3.5), c + Vec2::new(5.0, -3.5)],
                                stroke,
                            );
                        },
                    );
                }
            });
            ui.label(
                RichText::new(subtitle)
                    .font(FontId::proportional(11.0))
                    .color(Color32::from_white_alpha(128)),
            );
        })
        .response;
    response.interact(Sense::click()).clicked()
}

/// "45 s" / "2 min" / "1 min 30 s".
fn format_avg(secs: f64) -> String {
    let s = secs.round() as i64;
    if s < 60 {
        format!("{s} s")
    } else if s % 60 == 0 {
        format!("{} min", s / 60)
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

/// Soft white outer glow on card/area edges (Kuba's ask 2026-08-07). Kept
/// faint: it reads as the edge catching light, not as a halo. PREMULTIPLIED —
/// equal components are white-at-alpha.
pub const GLOW: eframe::egui::epaint::Shadow = eframe::egui::epaint::Shadow {
    offset: [0, 0],
    blur: 18,
    spread: 1,
    color: Color32::from_rgba_premultiplied(13, 13, 13, 13),
};

/// The app's card surface: near-black fill, hairline edge, generous radius,
/// glowing rim.
fn card_frame() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(28)))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(16))
        .shadow(GLOW)
}

/// First instance: bind the lock and keep it. Second instance: knock on it so
/// the existing window raises itself, and return None. The name derives from
/// the daemon socket name, so a `FAN_CURVES_SOCKET` dev stack locks separately.
fn single_instance() -> Option<interprocess::local_socket::Listener> {
    use interprocess::local_socket::traits::Stream as _;
    use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Stream, ToNsName};
    let name_str = format!("{}.ui", fan_core::ipc_socket_name());
    let name = name_str.as_str().to_ns_name::<GenericNamespaced>().ok()?;
    match ListenerOptions::new().name(name.clone()).create_sync() {
        Ok(listener) => Some(listener),
        Err(_) => {
            if let Ok(stream) = Stream::connect(name) {
                use std::io::Write;
                let _ = (&stream).write_all(b"focus\n");
            }
            None
        }
    }
}

/// Own the instance lock for the process lifetime; any connection to it means
/// "a second launch happened — raise the window".
fn watch_instance_lock(
    listener: interprocess::local_socket::Listener,
    ctx: Context,
) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use interprocess::local_socket::traits::ListenerExt as _;
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = std::sync::Arc::clone(&flag);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            // The connection itself is the message; drop it right away.
            drop(conn);
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            ctx.request_repaint();
        }
    });
    out
}

/// Bare text button (CLEAR / LIVE): no fill, no border.
fn text_button(text: &str) -> Button<'static> {
    Button::new(RichText::new(devpanel::tracked(text)).font(FontId::proportional(9.0)).color(DIM))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
}

/// The NCT6686D tach reads 0 below roughly this speed, so a slow fan and a
/// stopped one give the same reading.
const TACH_FLOOR_RPM: f64 = 300.0;

/// Every header's rpm in `ControlIds` order ("<300 · 342 · 323 rpm"), a dash
/// for an unreadable one. Never only the first header, and never a max or
/// mean: one header reading 0 beside spinning siblings must stay visible.
/// While the channel drives its fans (`driven`), a 0 reading shows as
/// "<300": the fan can be turning below the tach floor.
fn rpm_line(rpms: &[Option<f64>], driven: bool) -> Option<String> {
    if rpms.iter().all(Option::is_none) {
        return None;
    }
    let values: Vec<String> = rpms
        .iter()
        .map(|r| match r {
            None => "–".to_string(),
            Some(v) if driven && *v <= 0.0 => format!("<{TACH_FLOOR_RPM:.0}"),
            Some(v) => format!("{v:.0}"),
        })
        .collect();
    Some(format!("{} rpm", values.join(" · ")))
}

/// Why-chip vocabulary (same phrases as the behavior log).
pub fn describe(s: &ChannelStatus) -> String {
    match s.reason {
        OutputReason::RampUp => format!("ramping up to {:.0}%", s.target_percent),
        OutputReason::RampDown => format!("ramping down to {:.0}%", s.target_percent),
        OutputReason::StepDownHold => {
            format!("step down to {:.0}% in {:.0} s", s.reason_level, s.reason_seconds)
        }
        OutputReason::Hysteresis => "hysteresis hold".into(),
        OutputReason::StepDownDepth => {
            format!("step down waits until the curve asks {:.0}%", s.reason_level)
        }
        OutputReason::ZeroSnap => format!("stopped — zero snap (curve asks {:.0}%)", s.reason_level),
        OutputReason::MinFloor => format!("safety floor (curve asks {:.0}%)", s.reason_level),
        OutputReason::IdleKick => "idle kick".into(),
        OutputReason::StopProbe => "trial stop — is this fan needed?".into(),
        OutputReason::FixedSpeed => format!("fixed speed override ({:.0}%)", s.output_percent),
        OutputReason::FansStopped => "fans stopped override".into(),
        _ => fan_core::journal::why(s).unwrap_or_default(),
    }
}

// Re-exported for charts.rs text drawing.
pub use eframe::egui::Painter;
pub fn micro(painter: &Painter, pos: eframe::egui::Pos2, anchor: Align2, text: &str, color: Color32) {
    painter.text(pos, anchor, text, FontId::proportional(10.0), color);
}

#[cfg(test)]
mod tests {
    use super::{fixed_notch_to_percent, fixed_percent_to_notch, rpm_line, FIXED_MAX_NOTCH};
    use crate::client::UiState;

    #[test]
    fn fixed_speed_notches_round_trip() {
        assert_eq!(fixed_notch_to_percent(0), None);
        assert_eq!(fixed_notch_to_percent(1), Some(10));
        assert_eq!(fixed_notch_to_percent(FIXED_MAX_NOTCH), Some(100));
        for n in 0..=FIXED_MAX_NOTCH {
            assert_eq!(fixed_percent_to_notch(fixed_notch_to_percent(n)), n);
        }
        assert_eq!(fixed_percent_to_notch(Some(3)), 1, "below the slider: nearest notch");
        assert_eq!(fixed_percent_to_notch(Some(63)), 12, "between notches: 65 %");
    }

    #[test]
    fn displayed_overrides_follow_the_last_change() {
        let mut st = UiState { fixed_speed: Some(40), ..Default::default() };
        assert_eq!(st.displayed_overrides(), (Some(40), false));
        // A sent value shows until the daemon answers, whatever a poll says.
        st.pending_fixed_speed = 1;
        st.requested_fixed_speed = None;
        assert_eq!(st.displayed_overrides(), (None, false));
        st.requested_fixed_speed = Some(70);
        st.pending_stop_toggles = 1;
        st.last_click_was_stop = true;
        assert_eq!(st.displayed_overrides(), (None, true));
        st.last_click_was_stop = false;
        assert_eq!(st.displayed_overrides(), (Some(70), false));
    }

    #[test]
    fn rpm_line_lists_every_header() {
        assert_eq!(rpm_line(&[], true), None);
        assert_eq!(rpm_line(&[None, None], true), None);
        assert_eq!(rpm_line(&[Some(340.0)], true).as_deref(), Some("340 rpm"));
        assert_eq!(
            rpm_line(&[Some(0.0), Some(342.4), Some(323.0), Some(326.0)], true).as_deref(),
            Some("<300 · 342 · 323 · 326 rpm")
        );
        assert_eq!(rpm_line(&[Some(1399.0), None], true).as_deref(), Some("1399 · – rpm"));
    }

    #[test]
    fn zero_reads_as_stopped_only_when_not_driven() {
        assert_eq!(rpm_line(&[Some(0.0), Some(0.0)], false).as_deref(), Some("0 · 0 rpm"));
        assert_eq!(rpm_line(&[Some(0.0), Some(0.0)], true).as_deref(), Some("<300 · <300 rpm"));
    }
}
