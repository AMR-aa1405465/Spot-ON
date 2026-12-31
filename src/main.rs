#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod model;
pub(crate) use model::*;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::*;
    #[derive(Clone)]
    pub struct WindowInfo {
        pub id: u32,
        pub label: String,
        pub bounds: Rect,
    }
    #[derive(Default)]
    pub struct Desktop;
    impl Desktop {
        pub fn apply(&mut self, _: Option<Rect>, _: Effect, _: u8) {}
    }
    pub struct ClickMonitor;
    impl ClickMonitor {
        pub fn new() -> Self {
            Self
        }
        pub fn outside_press(&mut self, _: Rect, _: Point) -> bool {
            false
        }
        pub fn discard(&mut self) {}
    }
    pub fn windows(_: Option<u32>) -> Vec<WindowInfo> {
        Vec::new()
    }
    pub fn mouse() -> Point {
        Point { x: 0.0, y: 0.0 }
    }
    pub fn key_down(_: u16) -> bool {
        false
    }
    pub fn input_permission() -> bool {
        false
    }
    pub fn request_input_permission() {}
    pub fn load_settings() -> Settings {
        Settings::default()
    }
    pub fn save_settings(_: &Settings) {}
}

use eframe::egui::{
    self, pos2, vec2, Align, Color32, Frame, Layout, Margin, RichText, Stroke, StrokeKind, Ui, Vec2,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const INK: Color32 = Color32::from_rgb(25, 25, 21);
const MUTED: Color32 = Color32::from_rgb(81, 79, 70);
const PAPER: Color32 = Color32::from_rgb(250, 247, 234);
const WHITE: Color32 = Color32::from_rgb(255, 253, 244);
const LINE: Color32 = INK;
const ACCENT: Color32 = Color32::from_rgb(215, 249, 82);
const TINT: Color32 = Color32::from_rgb(225, 250, 131);
const CORAL: Color32 = Color32::from_rgb(255, 133, 105);
const LILAC: Color32 = Color32::from_rgb(208, 191, 255);

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let screenshot = match args.next() {
        None => None,
        Some(arg) if arg == "--screenshot" => match args.next() {
            Some(path) if args.next().is_none() => Some(PathBuf::from(path)),
            _ => usage(),
        },
        Some(_) => usage(),
    };
    let capture = screenshot.is_some();
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([820.0, 676.0])
        .with_min_inner_size([710.0, 520.0])
        .with_active(!capture);
    #[cfg(target_os = "windows")]
    let viewport = if capture {
        viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom)
    } else {
        viewport
    };
    let options = eframe::NativeOptions {
        viewport,
        persist_window: false,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    let options = if capture {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        eframe::NativeOptions {
            event_loop_builder: Some(Box::new(|builder| {
                builder.with_activate_ignoring_other_apps(false);
            })),
            ..options
        }
    } else {
        options
    };
    #[cfg(target_os = "windows")]
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        ..options
    };
    let result = eframe::run_native(
        "Spot ON",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc, screenshot)))),
    );
    #[cfg(target_os = "windows")]
    if !capture {
        if let Err(error) = &result {
            platform::show_startup_error(error);
        }
    }
    result
}

fn usage() -> ! {
    eprintln!("Usage: spot-on [--screenshot <file.png>]");
    std::process::exit(2);
}

struct Capture {
    path: PathBuf,
    frames: u16,
}

impl Capture {
    fn update(&mut self, ctx: &egui::Context) {
        self.frames += 1;
        if self.frames == 120 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        let picture = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(picture) = picture {
            let rgba: Vec<u8> = picture
                .pixels
                .iter()
                .flat_map(|color| color.to_srgba_unmultiplied())
                .collect();
            let result = (|| -> Result<(), Box<dyn std::error::Error>> {
                if let Some(parent) = self
                    .path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                {
                    std::fs::create_dir_all(parent)?;
                }
                image::save_buffer(
                    &self.path,
                    &rgba,
                    picture.size[0] as u32,
                    picture.size[1] as u32,
                    image::ColorType::Rgba8,
                )?;
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("Could not save screenshot: {error}");
                std::process::exit(1);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.frames > 180 {
            eprintln!("The window did not return a screenshot");
            std::process::exit(1);
        }
        ctx.request_repaint();
    }
}

fn shortcut_down(keys: [usize; 2]) -> bool {
    keys.iter()
        .all(|&index| KEYS[index].1.iter().any(|&key| platform::key_down(key)))
}

// Watch only the configured shortcut without waking the renderer every frame.
// Dropping the app disconnects the channel and ends the worker.
fn shortcut_watcher(
    ctx: egui::Context,
    mut keys: [usize; 2],
    check: fn([usize; 2]) -> bool,
) -> std::sync::mpsc::Sender<[usize; 2]> {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut held = false;
        loop {
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(updated) => keys = updated,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let down = check(keys);
            if down != held {
                held = down;
                ctx.request_repaint();
            }
        }
    });
    tx
}

#[test]
fn idle_watcher_wakes_only_on_shortcut_transitions() {
    let ctx = egui::Context::default();
    let (wake, events) = std::sync::mpsc::channel();
    ctx.set_request_repaint_callback(move |_| {
        let _ = wake.send(());
    });
    let keys = shortcut_watcher(ctx.clone(), [0, 1], |pair| pair == [2, 3]);
    let quiet = Duration::from_millis(100);
    assert!(events.recv_timeout(quiet).is_err());
    keys.send([2, 3]).unwrap();
    events.recv_timeout(Duration::from_secs(1)).unwrap();
    for _ in 0..4 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    while events.try_recv().is_ok() {}
    assert!(events.recv_timeout(quiet).is_err());
    keys.send([0, 1]).unwrap();
    events.recv_timeout(Duration::from_secs(1)).unwrap();
}

struct App {
    watcher: Option<std::sync::mpsc::Sender<[usize; 2]>>,
    settings: Settings,
    saved_settings: Settings,
    enabled: bool,
    mode: Mode,
    region: Option<Rect>,
    pinned: Option<u32>,
    last_window_bounds: Option<(u32, Rect, Instant)>,
    windows: Vec<platform::WindowInfo>,
    next_window_scan: Instant,
    next_permission_scan: Instant,
    desktop: platform::Desktop,
    selection: Selection,
    escape: DoubleEscape,
    click_monitor: Option<platform::ClickMonitor>,
    capture: Option<Capture>,
    raised: bool,
    shortcut_panel: bool,
    has_input_permission: bool,
    preview_pointer: Option<egui::Pos2>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>) -> Self {
        let mut visuals = egui::Visuals::light();
        visuals.override_text_color = Some(INK);
        visuals.selection.bg_fill = TINT;
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.widgets.inactive.bg_fill = PAPER;
        visuals.widgets.inactive.weak_bg_fill = PAPER;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
        visuals.widgets.hovered.weak_bg_fill = TINT;
        visuals.widgets.hovered.bg_fill = TINT;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.widgets.active.bg_fill = TINT;
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.style_mut(|style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.slider_width = 180.0;
            style.spacing.interact_size.y = 26.0;
            for widget in [
                &mut style.visuals.widgets.noninteractive,
                &mut style.visuals.widgets.inactive,
                &mut style.visuals.widgets.hovered,
                &mut style.visuals.widgets.active,
                &mut style.visuals.widgets.open,
            ] {
                widget.corner_radius = egui::CornerRadius::ZERO;
            }
        });
        let mut settings = if screenshot.is_some() {
            Settings::default()
        } else {
            platform::load_settings()
        };
        if settings.keys.iter().any(|&key| key >= KEYS.len())
            || settings.keys[0] == settings.keys[1]
        {
            settings.keys = Settings::default().keys;
        }
        settings.escape_ms = settings.escape_ms.clamp(120, 350);
        let now = Instant::now();
        Self {
            settings,
            watcher: screenshot
                .is_none()
                .then(|| shortcut_watcher(cc.egui_ctx.clone(), settings.keys, shortcut_down)),
            saved_settings: settings,
            enabled: false,
            mode: Mode::Cursor,
            region: None,
            pinned: None,
            last_window_bounds: None,
            windows: Vec::new(),
            next_window_scan: now,
            next_permission_scan: now,
            desktop: platform::Desktop::default(),
            selection: Selection::default(),
            escape: DoubleEscape::default(),
            click_monitor: None,
            capture: screenshot.map(|path| Capture { path, frames: 0 }),
            raised: false,
            shortcut_panel: false,
            has_input_permission: false,
            preview_pointer: None,
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.next_window_scan = Instant::now();
    }

    fn enable(&mut self) {
        self.enabled = true;
        self.next_window_scan = Instant::now();
        self.escape.reset(platform::key_down(53));
        if let Some(monitor) = &mut self.click_monitor {
            monitor.discard();
        }
    }

    fn save_region(&mut self, region: Rect) {
        self.settings.last_region = Some(region);
        self.region = Some(region);
        self.set_mode(Mode::Region);
        self.enable();
    }

    fn pinned_bounds(&self, now: Instant) -> Option<Rect> {
        self.windows
            .iter()
            .find(|window| Some(window.id) == self.pinned)
            .map(|window| window.bounds)
            .or_else(|| {
                self.last_window_bounds
                    .filter(|(id, _, seen)| {
                        Some(*id) == self.pinned
                            && now.saturating_duration_since(*seen) < Duration::from_millis(350)
                    })
                    .map(|(_, bounds, _)| bounds)
            })
    }

    fn pause(&mut self) {
        self.enabled = false;
        self.selection.cancel();
    }

    fn active_hole(&self, cursor: Point) -> Option<Rect> {
        self.enabled
            .then(|| match self.mode {
                Mode::Cursor => Some(Rect::cursor(
                    cursor,
                    f64::from(self.settings.size),
                    self.settings.cursor_shape,
                )),
                Mode::Window => self.pinned_bounds(Instant::now()),
                Mode::Region => self.region,
            })
            .flatten()
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if now >= self.next_permission_scan {
            self.has_input_permission = platform::input_permission();
            self.next_permission_scan = now + Duration::from_secs(2);
        }
        let focused = ctx.input(|input| input.viewport().focused.unwrap_or(false));
        let browsing = self.mode == Mode::Window && focused;
        if self.mode == Mode::Window && (self.enabled || focused) && now >= self.next_window_scan {
            self.windows = platform::windows(self.pinned);
            if self.enabled && self.pinned.is_none() {
                self.pinned = self.windows.first().map(|window| window.id);
            }
            if let Some(window) = self
                .windows
                .iter()
                .find(|window| Some(window.id) == self.pinned)
            {
                self.last_window_bounds = Some((window.id, window.bounds, now));
            }
            self.next_window_scan =
                now + Duration::from_millis(if self.enabled { 65 } else { 750 });
        }
        let cursor = platform::mouse();
        let escape_down =
            platform::key_down(53) || ctx.input(|input| input.key_down(egui::Key::Escape));
        let double_escape =
            if self.settings.double_escape && (self.enabled || self.selection.is_drawing()) {
                self.escape.update(
                    escape_down,
                    now,
                    Duration::from_millis(u64::from(self.settings.escape_ms)),
                )
            } else {
                self.escape.reset(escape_down);
                false
            };
        let pinned_hole = (self.mode != Mode::Cursor && !self.selection.is_drawing())
            .then(|| self.active_hole(cursor))
            .flatten();
        let outside_click = if self.settings.outside_click {
            let monitor = self
                .click_monitor
                .get_or_insert_with(platform::ClickMonitor::new);
            if let Some(hole) = pinned_hole {
                monitor.outside_press(hole, cursor)
            } else {
                monitor.discard();
                false
            }
        } else {
            self.click_monitor = None;
            false
        };
        let chord = shortcut_down(self.settings.keys);
        let selected = self.selection.update(chord, cursor);
        if double_escape || outside_click {
            self.pause();
        } else if let Some(region) = selected {
            self.save_region(region);
        }
        let preview = self.selection.preview(cursor);
        let hole = preview.or_else(|| self.active_hole(cursor));
        let effect = if preview.is_some() {
            Effect::Dim
        } else {
            self.settings.effect
        };
        let strength = if preview.is_some() {
            62
        } else {
            self.settings.strength()
        };
        self.desktop.apply(hole, effect, strength);
        let raised = focused && hole.is_some();
        if raised != self.raised {
            self.raised = raised;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if raised {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        }
        if self.settings != self.saved_settings {
            if self.settings.keys != self.saved_settings.keys {
                if let Some(tx) = &self.watcher {
                    let _ = tx.send(self.settings.keys);
                }
            }
            platform::save_settings(&self.settings);
            self.saved_settings = self.settings;
        }
        if self.enabled || chord {
            ctx.request_repaint_after(Duration::from_millis(if hole.is_some() || chord {
                8
            } else {
                16
            }));
        } else if self.watcher.is_none() {
            ctx.request_repaint_after(Duration::from_millis(30));
        } else if browsing {
            ctx.request_repaint_after(self.next_window_scan.saturating_duration_since(now));
        } else if focused && !self.has_input_permission {
            ctx.request_repaint_after(self.next_permission_scan.saturating_duration_since(now));
        }
    }

    fn settings_column(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            heading(ui, "Spotlight target");
            ui.add_space(4.0);
            for (mode, name, detail) in [
                (
                    Mode::Cursor,
                    "Follow cursor",
                    "Move the spotlight with your pointer",
                ),
                (
                    Mode::Window,
                    "Pin a window",
                    "Keep an app window in view as it moves",
                ),
                (
                    Mode::Region,
                    "Pin a region",
                    "Keep a fixed area of your screen in view",
                ),
            ] {
                if mode_row(ui, mode, name, detail, self.mode == mode).clicked() {
                    self.set_mode(mode);
                }
            }
            match self.mode {
                Mode::Cursor => {
                    ui.add_space(7.0);
                    ui.horizontal(|ui| {
                        for (shape, label) in [
                            (CursorShape::Rectangle, "Rectangle"),
                            (CursorShape::Square, "Square"),
                        ] {
                            if choice(ui, label, self.settings.cursor_shape == shape).clicked() {
                                self.settings.cursor_shape = shape;
                            }
                        }
                    });
                    slider(
                        ui,
                        "Spotlight width",
                        &mut self.settings.size,
                        120..=900,
                        if cfg!(windows) { " px" } else { " pt" },
                    );
                }
                Mode::Window => {
                    ui.add_space(7.0);
                    window_dropdown(ui, &self.windows, &mut self.pinned);
                }
                Mode::Region => {
                    ui.add_space(7.0);
                    if let Some(region) = self.region {
                        ui.horizontal(|ui| {
                            muted(
                                ui,
                                format!(
                                    "Pinned {} × {} {}",
                                    region.width().round(),
                                    region.height().round(),
                                    if cfg!(windows) { "px" } else { "pt" }
                                ),
                            );
                            if ui.small_button("Clear").clicked() {
                                self.region = None;
                            }
                        });
                    } else {
                        muted(
                            ui,
                            format!(
                                "Hold {} + {} and move the mouse.",
                                key_label(self.settings.keys[0]),
                                key_label(self.settings.keys[1])
                            ),
                        );
                    }
                }
            }
        });
        ui.add_space(11.0);
        card(ui, |ui| {
            heading(ui, "Outside the spotlight");
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                for effect in [Effect::Dim, Effect::Blur, Effect::Blackout] {
                    if choice(ui, effect.name(), self.settings.effect == effect).clicked() {
                        self.settings.effect = effect;
                    }
                }
            });
            ui.add_space(4.0);
            match self.settings.effect {
                Effect::Dim => slider(ui, "Darkness", &mut self.settings.dim, 0..=100, "%"),
                Effect::Blur => {
                    slider(ui, "Blur visibility", &mut self.settings.blur, 0..=100, "%")
                }
                Effect::Blackout => {
                    muted(ui, "Hide everything outside the highlighted area.");
                }
            }
        });
    }

    fn preview_column(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            heading(ui, "Preview");
            ui.add_space(4.0);
            self.draw_preview(ui);
            muted(
                ui,
                match self.mode {
                    Mode::Cursor => "Move your mouse over the preview.",
                    Mode::Window => "The clear area follows your chosen window.",
                    Mode::Region => "The clear area stays where you set it.",
                },
            );
        });
        ui.add_space(11.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                heading(ui, "Quick select");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(if self.shortcut_panel {
                            "Done"
                        } else {
                            "Edit keys"
                        })
                        .clicked()
                    {
                        self.shortcut_panel = !self.shortcut_panel;
                    }
                });
            });
            ui.horizontal(|ui| {
                keycap(ui, key_label(self.settings.keys[0]));
                muted(ui, "+");
                keycap(ui, key_label(self.settings.keys[1]));
            });
            muted(
                ui,
                "Hold both keys at the first corner, move to the opposite corner, then release.",
            );
            #[cfg(target_os = "macos")]
            {
                let saved = self
                    .settings
                    .last_region
                    .filter(|region| region.measurable());
                let available = saved.filter(|region| platform::region_visible(*region));
                let restore = egui::Button::new(RichText::new("Restore last region").strong())
                    .fill(LILAC)
                    .stroke(Stroke::new(1.5_f32, INK))
                    .corner_radius(0);
                if ui.add_enabled(available.is_some(), restore).clicked() {
                    if let Some(region) = available {
                        self.save_region(region);
                    }
                }
                if saved.is_some() && available.is_none() {
                    muted(ui, "The saved region is outside the connected displays.");
                }
            }
            if self.shortcut_panel {
                for index in 0..2 {
                    egui::ComboBox::from_id_salt(("key", index))
                        .width(104.0)
                        .selected_text(key_label(self.settings.keys[index]))
                        .show_ui(ui, |ui| {
                            for key in 0..KEYS.len() {
                                if key != self.settings.keys[1 - index] {
                                    ui.selectable_value(
                                        &mut self.settings.keys[index],
                                        key,
                                        key_label(key),
                                    );
                                }
                            }
                        });
                }
                if !self.has_input_permission && cfg!(target_os = "macos") {
                    muted(ui, "If shortcuts don’t respond in other apps, allow Input Monitoring in System Settings.");
                    if ui.button("Request keyboard access").clicked() && self.capture.is_none() {
                        platform::request_input_permission();
                    }
                }
            }
        });
        ui.add_space(11.0);
        card(ui, |ui| {
            heading(ui, "Pause controls");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.double_escape, "Press Esc twice");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled(
                        self.settings.double_escape,
                        egui::DragValue::new(&mut self.settings.escape_ms)
                            .range(120..=350)
                            .suffix(" ms"),
                    )
                    .on_hover_text("Maximum time between Esc presses");
                });
            });
            ui.checkbox(
                &mut self.settings.outside_click,
                "Click outside the spotlight",
            );
            muted(
                ui,
                if cfg!(target_os = "macos") {
                    "Outside clicks pause pinned targets. Spot ON controls stay usable."
                } else {
                    "Outside clicks apply to pinned windows and regions."
                },
            );
        });
    }

    fn draw_preview(&mut self, ui: &mut Ui) {
        let (canvas, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 151.0), egui::Sense::hover());
        let painter = ui.painter_at(canvas);
        let sample = canvas.shrink(14.0);
        let max_width = sample.width() * 0.80;
        let (width, height) = match self.mode {
            Mode::Cursor => {
                let aspect = self.settings.cursor_shape.aspect_ratio();
                let width = (f32::from(self.settings.size) * 0.27)
                    .max(44.0)
                    .min(max_width)
                    .min(85.0 / aspect);
                (width, width * aspect)
            }
            Mode::Window => (max_width, (max_width * 0.66).min(85.0)),
            Mode::Region => {
                let width = max_width * 0.72;
                (width, (width * 0.66).min(85.0))
            }
        };
        if self.mode == Mode::Cursor {
            self.preview_pointer = response.hover_pos().map(|point| {
                pos2(
                    point
                        .x
                        .clamp(sample.left() + width / 2.0, sample.right() - width / 2.0),
                    point
                        .y
                        .clamp(sample.top() + height / 2.0, sample.bottom() - height / 2.0),
                )
            });
        }
        let center = self
            .preview_pointer
            .filter(|_| self.mode == Mode::Cursor)
            .unwrap_or_else(|| sample.center() + vec2(12.0, 6.0));
        let hole = egui::Rect::from_center_size(center, vec2(width, height));
        let draw_sample = |paint: &egui::Painter, soft: bool| {
            paint.rect_filled(
                canvas,
                0,
                if soft {
                    Color32::from_rgb(176, 163, 192)
                } else {
                    LILAC
                },
            );
            let window = sample.shrink2(vec2(16.0, 5.0));
            paint.rect_filled(window.translate(vec2(5.0, 5.0)), 0, INK);
            paint.rect_filled(window, if soft { 7 } else { 0 }, WHITE);
            let stroke = Stroke::new(2.0_f32, INK);
            paint.rect_stroke(window, 0, stroke, StrokeKind::Inside);
            let header = egui::Rect::from_min_size(window.min, vec2(window.width(), 19.0));
            paint.rect_filled(header.shrink(1.0), 0, CORAL);
            paint.hline(window.x_range(), header.bottom(), stroke);
            for dot in 0..3 {
                paint.circle_filled(
                    header.left_center() + vec2(11.0 + dot as f32 * 8.0, 0.0),
                    2.4,
                    INK,
                );
            }
            let content = window.shrink2(vec2(15.0, 12.0));
            let tile_size = vec2(content.width() * 0.22, 43.0);
            let tile = egui::Rect::from_min_size(content.min + vec2(0.0, 21.0), tile_size);
            paint.rect_filled(tile, if soft { 8 } else { 0 }, ACCENT);
            if !soft {
                paint.rect_stroke(tile, 0, stroke, StrokeKind::Inside);
            }
            for (index, fraction) in [0.54, 0.46, 0.37].into_iter().enumerate() {
                paint.rect_filled(
                    egui::Rect::from_min_size(
                        tile.right_top() + vec2(14.0, 5.0 + index as f32 * 12.0),
                        vec2(content.width() * fraction, if soft { 7.0 } else { 4.0 }),
                    ),
                    if soft { 4 } else { 0 },
                    if soft { MUTED } else { INK },
                );
            }
        };
        let strength = self.settings.strength();
        draw_sample(
            &painter,
            self.settings.effect == Effect::Blur && strength > 0,
        );
        let alpha = f32::from(strength)
            * if self.settings.effect == Effect::Blur {
                1.20
            } else {
                2.55
            };
        painter.rect_filled(canvas, 0, Color32::from_black_alpha(alpha.round() as u8));
        draw_sample(&painter.with_clip_rect(hole), false);
        painter.rect_stroke(hole, 0, Stroke::new(2.5_f32, ACCENT), StrokeKind::Inside);
        painter.rect_stroke(canvas, 0, Stroke::new(2.0_f32, INK), StrokeKind::Inside);
        if self.mode == Mode::Cursor {
            let arrow = [
                center,
                center + vec2(4.0, 15.0),
                center + vec2(7.0, 9.0),
                center + vec2(13.0, 8.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                arrow.to_vec(),
                Color32::WHITE,
                Stroke::new(1.5_f32, INK),
            ));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(PAPER).inner_margin(Margin::same(24)))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(CORAL)
                    .stroke(Stroke::new(2.0_f32, INK))
                    .shadow(hard_shadow())
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            draw_mark(ui);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(RichText::new("Spot ON").size(41.0).strong());
                                muted(ui, "Desktop spotlight");
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = if self.enabled {
                                    "Pause spotlight"
                                } else {
                                    "Enable spotlight"
                                };
                                let button =
                                    egui::Button::new(RichText::new(label).size(15.0).strong())
                                        .fill(if self.enabled { WHITE } else { ACCENT })
                                        .stroke(Stroke::new(2.0_f32, INK))
                                        .corner_radius(0)
                                        .min_size(vec2(152.0, 42.0));
                                if ui
                                    .add_enabled(
                                        cfg!(any(target_os = "macos", target_os = "windows")),
                                        button,
                                    )
                                    .clicked()
                                {
                                    if self.enabled {
                                        self.pause();
                                    } else {
                                        self.enable();
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(18.0);
                ui.spacing_mut().scroll = egui::style::ScrollStyle {
                    bar_width: 12.0,
                    handle_min_length: 30.0,
                    bar_inner_margin: 10.0,
                    foreground_color: true,
                    ..egui::style::ScrollStyle::solid()
                };
                egui::ScrollArea::vertical()
                    .id_salt("settings-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !cfg!(any(target_os = "macos", target_os = "windows")) {
                            ui.label("Desktop spotlight is available on macOS and Windows.");
                        }
                        ui.spacing_mut().item_spacing.x = 15.0;
                        ui.columns(2, |columns| {
                            self.settings_column(&mut columns[0]);
                            self.preview_column(&mut columns[1]);
                        });
                        ui.add_space(10.0);
                        let message = if !self.enabled {
                            "Spotlight paused"
                        } else if self.mode == Mode::Window
                            && self.pinned_bounds(Instant::now()).is_none()
                        {
                            if self.pinned.is_some() {
                                "Waiting for the pinned window to return"
                            } else {
                                "Open a visible window to begin"
                            }
                        } else if self.mode == Mode::Region && self.region.is_none() {
                            "Use Quick select to draw a region"
                        } else {
                            "Spotlight active"
                        };
                        ui.horizontal(|ui| {
                            let (dot, _) =
                                ui.allocate_exact_size(Vec2::splat(9.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                dot.center(),
                                3.5,
                                if self.enabled {
                                    Color32::from_rgb(73, 111, 20)
                                } else {
                                    MUTED
                                },
                            );
                            muted(ui, message);
                        });
                    });
            });
        if let Some(capture) = &mut self.capture {
            capture.update(ctx);
        } else {
            self.tick(ctx);
        }
    }
}

fn key_label(index: usize) -> &'static str {
    match (cfg!(windows), KEYS[index].0) {
        (true, "Option") => "Alt",
        (true, "Command") => "Windows",
        (_, name) => name,
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).strong().size(20.0));
}

fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).color(MUTED).size(12.5));
}

fn hard_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [4, 4],
        blur: 0,
        spread: 0,
        color: INK,
    }
}

fn card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(WHITE)
        .stroke(Stroke::new(2.0_f32, INK))
        .shadow(hard_shadow())
        .inner_margin(Margin::same(15))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
}

fn keycap(ui: &mut Ui, key: &str) {
    Frame::new()
        .fill(PAPER)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(0)
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(key).size(12.0).strong());
        });
}

fn slider<T: egui::emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    unit: &str,
) {
    ui.label(RichText::new(name).size(13.0));
    ui.add(egui::Slider::new(value, range).suffix(unit));
}

fn window_dropdown(ui: &mut Ui, windows: &[platform::WindowInfo], pinned: &mut Option<u32>) {
    let current = windows.iter().find(|window| Some(window.id) == *pinned);
    let missing = pinned.is_some() && current.is_none();
    let label = current.map_or("Choose a visible window", |window| window.label.as_str());
    let width = ui.available_width();
    ui.scope(|ui| {
        let style = ui.style_mut();
        style.visuals.window_fill = WHITE;
        style.visuals.window_stroke = Stroke::new(2.0_f32, INK);
        style.visuals.popup_shadow = hard_shadow();
        style.visuals.menu_corner_radius = egui::CornerRadius::ZERO;
        style.spacing.interact_size.y = 34.0;
        style.spacing.button_padding = vec2(9.0, 5.0);
        for (style, fill) in [
            (&mut style.visuals.widgets.inactive, LILAC),
            (&mut style.visuals.widgets.hovered, ACCENT),
            (&mut style.visuals.widgets.active, CORAL),
            (&mut style.visuals.widgets.open, CORAL),
        ] {
            style.bg_fill = fill;
            style.weak_bg_fill = fill;
            style.bg_stroke = Stroke::new(2.0_f32, INK);
            style.fg_stroke = Stroke::new(2.0_f32, INK);
        }
        egui::ComboBox::from_id_salt("window")
            .width(width)
            .selected_text(RichText::new(label).strong().size(14.0))
            .truncate()
            .show_ui(ui, |ui| {
                ui.set_width(width - 16.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                if windows.is_empty() {
                    muted(ui, "Open another app window to pin it.");
                }
                for window in windows {
                    let selected = Some(window.id) == *pinned;
                    let button = egui::Button::new(RichText::new(&window.label).strong())
                        .truncate()
                        .fill(if selected { ACCENT } else { WHITE })
                        .stroke(Stroke::new(1.0_f32, INK))
                        .min_size(vec2(ui.available_width(), 32.0));
                    let response = ui.add(button).on_hover_text(&window.label);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            selected,
                            &window.label,
                        )
                    });
                    if response.clicked() {
                        *pinned = Some(window.id);
                    }
                }
            });
    });
    if missing {
        muted(ui, "Pinned window is currently hidden or closed.");
    }
}

fn choice(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).strong().color(INK))
            .fill(if selected { ACCENT } else { WHITE })
            .stroke(Stroke::new(1.5_f32, INK))
            .corner_radius(0)
            .min_size(vec2(66.0, 28.0)),
    )
}

fn mode_row(ui: &mut Ui, mode: Mode, label: &str, detail: &str, selected: bool) -> egui::Response {
    let response = Frame::new()
        .fill(if selected { TINT } else { PAPER })
        .stroke(Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, INK))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
                let outline = icon.shrink(3.0);
                let stroke = Stroke::new(1.5_f32, INK);
                match mode {
                    Mode::Cursor => {
                        ui.painter().circle_stroke(icon.center(), 7.0, stroke);
                        ui.painter().circle_filled(icon.center(), 2.2, INK);
                    }
                    Mode::Window => {
                        ui.painter()
                            .rect_stroke(outline, 2, stroke, StrokeKind::Inside);
                        ui.painter()
                            .hline(outline.x_range(), outline.top() + 5.0, stroke);
                    }
                    Mode::Region => {
                        for (corner, direction) in [
                            (outline.left_top(), vec2(1.0, 1.0)),
                            (outline.right_top(), vec2(-1.0, 1.0)),
                            (outline.left_bottom(), vec2(1.0, -1.0)),
                            (outline.right_bottom(), vec2(-1.0, -1.0)),
                        ] {
                            ui.painter().line_segment(
                                [corner, corner + vec2(direction.x * 5.0, 0.0)],
                                stroke,
                            );
                            ui.painter().line_segment(
                                [corner, corner + vec2(0.0, direction.y * 5.0)],
                                stroke,
                            );
                        }
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(label).size(14.0).strong());
                    muted(ui, detail);
                });
            });
        })
        .response
        .interact(egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn draw_mark(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(50.0), egui::Sense::hover());
    let painter = ui.painter();
    let middle = rect.center();
    painter.rect_filled(rect, 0, INK);
    painter.circle_stroke(middle, 15.0, Stroke::new(2.0_f32, ACCENT));
    painter.circle_stroke(middle, 8.0, Stroke::new(2.0_f32, ACCENT));
    painter.circle_filled(middle, 2.5, ACCENT);
}
