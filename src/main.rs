#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, Color32, Frame, Margin, RichText, Rounding, ScrollArea, Stroke, Vec2,
};
use rayon::prelude::*;
use rfd::FileDialog;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use walkdir::WalkDir;

// ── Palette (Tokyo Night) ─────────────────────────────────────────────────────

const BG: Color32       = Color32::from_rgb(26, 27, 38);
const SURFACE: Color32  = Color32::from_rgb(31, 32, 48);
const SURFACE2: Color32 = Color32::from_rgb(41, 46, 66);
const BORDER: Color32   = Color32::from_rgb(59, 66, 97);
const ACCENT: Color32   = Color32::from_rgb(122, 162, 247);
const TEXT: Color32     = Color32::from_rgb(192, 202, 245);
const TEXT_DIM: Color32 = Color32::from_rgb(86, 95, 137);
const GREEN: Color32    = Color32::from_rgb(158, 206, 106);
const RED: Color32      = Color32::from_rgb(247, 118, 142);

// ── File-type filter definitions ──────────────────────────────────────────────

struct FilterGroup {
    label:      &'static str,
    extensions: &'static [&'static str],
    enabled:    bool,
}

impl FilterGroup {
    const fn new(label: &'static str, extensions: &'static [&'static str]) -> Self {
        Self { label, extensions, enabled: true }
    }
}

fn default_filter_groups() -> Vec<FilterGroup> {
    vec![
        FilterGroup::new("PDF",              &["pdf"]),
        FilterGroup::new("Word",             &["doc", "docx"]),
        FilterGroup::new("PowerPoint",       &["ppt", "pptx"]),
        FilterGroup::new("Excel",            &["xls", "xlsx"]),
        FilterGroup::new("CSV",              &["csv"]),
        FilterGroup::new("Text / Markdown",  &["txt", "rtf", "md"]),
        FilterGroup::new("Images",           &["jpg", "jpeg", "png", "gif", "bmp", "svg", "webp", "tiff"]),
        FilterGroup::new("Audio",            &["mp3", "wav", "flac", "aac", "ogg"]),
        FilterGroup::new("Video",            &["mp4", "avi", "mov", "mkv", "wmv", "webm"]),
        FilterGroup::new("Archives",         &["zip", "rar", "7z", "tar", "gz", "bz2"]),
        FilterGroup::new("Code",             &["py", "js", "ts", "rs", "go", "java", "cpp", "c", "h", "cs", "rb", "php"]),
    ]
}

struct FileTypeFilter {
    all_types:   bool,
    groups:      Vec<FilterGroup>,
    custom_exts: Vec<String>,
    new_custom:  String,
}

impl Default for FileTypeFilter {
    fn default() -> Self {
        Self {
            all_types:   true,
            groups:      default_filter_groups(),
            custom_exts: Vec::new(),
            new_custom:  String::new(),
        }
    }
}

impl FileTypeFilter {
    /// Returns `None` when all types are allowed, `Some(set)` otherwise.
    fn active_extensions(&self) -> Option<HashSet<String>> {
        if self.all_types {
            return None;
        }
        let mut set = HashSet::new();
        for g in &self.groups {
            if g.enabled {
                for &ext in g.extensions {
                    set.insert(ext.to_string());
                }
            }
        }
        for ext in &self.custom_exts {
            set.insert(ext.to_lowercase());
        }
        // treat empty set as "nothing selected → allow all" to avoid surprising no-op
        if set.is_empty() { None } else { Some(set) }
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([880.0, 700.0])
            .with_min_inner_size([640.0, 520.0])
            .with_title("File Extractor"),
        ..Default::default()
    };
    eframe::run_native(
        "File Extractor",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(FileExtractorApp::default()))
        }),
    )
}

fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill  = BG;
    v.window_fill = BG;
    v.override_text_color = Some(TEXT);
    v.window_rounding = Rounding::same(10.0);
    v.window_shadow = egui::epaint::Shadow::NONE;

    v.widgets.noninteractive.bg_fill     = SURFACE;
    v.widgets.noninteractive.bg_stroke   = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.fg_stroke   = Stroke::new(1.0, TEXT_DIM);

    v.widgets.inactive.bg_fill   = SURFACE2;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);

    v.widgets.hovered.bg_fill   = Color32::from_rgb(55, 60, 90);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    v.widgets.active.bg_fill   = Color32::from_rgb(80, 100, 180);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    v.selection.bg_fill = Color32::from_rgb(65, 85, 160);
    v.selection.stroke  = Stroke::new(1.0, ACCENT);

    ctx.set_visuals(v);

    let mut s = (*ctx.style()).clone();
    s.spacing.item_spacing   = Vec2::new(8.0, 6.0);
    s.spacing.button_padding = Vec2::new(12.0, 7.0);
    s.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    s.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    ctx.set_style(s);
}

// ── App state ─────────────────────────────────────────────────────────────────

#[derive(PartialEq, Default)]
enum AppState { #[default] Idle, Running, Done }

enum LogLevel { Info, Success, Error }

enum WorkerMsg { TotalFound(usize), FileCopied, Error(String), Done }

struct FileExtractorApp {
    input_path:   String,
    output_path:  String,
    skip_folders: Vec<String>,
    new_skip:     String,
    filter:       FileTypeFilter,
    state:        AppState,
    rx:           Option<Receiver<WorkerMsg>>,
    log:          Vec<(String, LogLevel)>,
    copied:       usize,
    total:        usize,
    errors:       usize,
}

impl Default for FileExtractorApp {
    fn default() -> Self {
        Self {
            input_path:   String::new(),
            output_path:  String::new(),
            skip_folders: Vec::new(),
            new_skip:     String::new(),
            filter:       FileTypeFilter::default(),
            state:        AppState::Idle,
            rx:           None,
            log:          Vec::new(),
            copied:       0,
            total:        0,
            errors:       0,
        }
    }
}

impl FileExtractorApp {
    fn start_extraction(&mut self) {
        let (tx, rx) = channel();
        self.rx     = Some(rx);
        self.state  = AppState::Running;
        self.log.clear();
        self.copied = 0;
        self.total  = 0;
        self.errors = 0;

        let input  = PathBuf::from(self.input_path.trim());
        let output = PathBuf::from(self.output_path.trim());
        let skips: HashSet<String> = self.skip_folders.iter().cloned().collect();
        let allowed = self.filter.active_extensions();

        thread::spawn(move || extract_files(input, output, skips, allowed, tx));
    }

    fn poll_worker(&mut self) {
        let mut done = false;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    WorkerMsg::TotalFound(n) => {
                        self.total = n;
                        self.log.push((
                            format!("Found {n} matching file(s) — starting parallel copy…"),
                            LogLevel::Info,
                        ));
                    }
                    WorkerMsg::FileCopied => { self.copied += 1; }
                    WorkerMsg::Error(e)  => {
                        self.errors += 1;
                        self.log.push((e, LogLevel::Error));
                    }
                    WorkerMsg::Done => {
                        done = true;
                        let msg = if self.errors == 0 {
                            format!("All done — {} file(s) copied successfully", self.copied)
                        } else {
                            format!("Done — {} copied, {} error(s)", self.copied, self.errors)
                        };
                        self.log.push((
                            msg,
                            if self.errors == 0 { LogLevel::Success } else { LogLevel::Error },
                        ));
                    }
                }
            }
        }
        if done {
            self.state = AppState::Done;
            self.rx    = None;
        }
    }
}

// ── Extraction logic ──────────────────────────────────────────────────────────

fn extract_files(
    input:       PathBuf,
    output:      PathBuf,
    skips:       HashSet<String>,
    allowed_ext: Option<HashSet<String>>,  // None = all types
    tx:          Sender<WorkerMsg>,
) {
    if !input.is_dir() {
        let _ = tx.send(WorkerMsg::Error(format!("Not a directory: {}", input.display())));
        let _ = tx.send(WorkerMsg::Done);
        return;
    }
    if let Err(e) = fs::create_dir_all(&output) {
        let _ = tx.send(WorkerMsg::Error(format!("Cannot create output dir: {e}")));
        let _ = tx.send(WorkerMsg::Done);
        return;
    }

    let ci = input.canonicalize().unwrap_or_else(|_| input.clone());
    let co = output.canonicalize().unwrap_or_else(|_| output.clone());
    let output_inside_input = co.starts_with(&ci);

    // Phase 1 — walk and collect matching files
    let mut sources: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(&input)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if !e.file_type().is_dir() { return true; }
            if e.depth() == 0 { return true; }
            let name = e.file_name().to_string_lossy();
            if skips.contains(name.as_ref()) { return false; }
            if output_inside_input {
                let canon = e.path().canonicalize().unwrap_or_else(|_| e.path().to_path_buf());
                if canon == co { return false; }
            }
            true
        })
    {
        match entry {
            Ok(e) if e.file_type().is_file() => {
                let include = match &allowed_ext {
                    None => true,
                    Some(exts) => {
                        let ext = e.path()
                            .extension()
                            .map(|x| x.to_string_lossy().to_lowercase())
                            .unwrap_or_default();
                        exts.contains(&ext)
                    }
                };
                if include { sources.push(e.into_path()); }
            }
            Err(e) => { let _ = tx.send(WorkerMsg::Error(format!("Walk error: {e}"))); }
            _ => {}
        }
    }

    let _ = tx.send(WorkerMsg::TotalFound(sources.len()));
    if sources.is_empty() { let _ = tx.send(WorkerMsg::Done); return; }

    // Phase 2 — resolve name conflicts (sequential, case-insensitive)
    let mut used: HashSet<String> = HashSet::with_capacity(sources.len());
    let pairs: Vec<(PathBuf, PathBuf)> = sources.into_iter().map(|src| {
        let raw  = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext  = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();

        let mut name = raw;
        let mut n: u64 = 1;
        while used.contains(&name.to_lowercase()) {
            name = format!("{stem}_{n}{ext}");
            n += 1;
        }
        used.insert(name.to_lowercase());
        (src, output.join(name))
    }).collect();

    // Phase 3 — parallel copy
    let tx = Arc::new(Mutex::new(tx));
    pairs.par_iter().for_each(|(src, dest)| {
        match fs::copy(src, dest) {
            Ok(_)  => { let _ = tx.lock().unwrap().send(WorkerMsg::FileCopied); }
            Err(e) => {
                let name = src.file_name().unwrap_or_default().to_string_lossy();
                let _ = tx.lock().unwrap().send(WorkerMsg::Error(
                    format!("Copy failed — '{name}': {e}")
                ));
            }
        }
    });
    let _ = tx.lock().unwrap().send(WorkerMsg::Done);
}

// ── UI ────────────────────────────────────────────────────────────────────────

impl eframe::App for FileExtractorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        if self.state == AppState::Running { ctx.request_repaint(); }

        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG))
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_space(20.0);
                    padded(ui, |ui| render_app(ui, self));
                    ui.add_space(20.0);
                });
            });
    }
}

fn render_app(ui: &mut egui::Ui, app: &mut FileExtractorApp) {
    // Header
    ui.label(RichText::new("File Extractor").size(26.0).strong().color(TEXT));
    ui.add_space(2.0);
    ui.label(RichText::new(
        "Recursively copies every matching file from a folder tree into one flat output folder."
    ).size(13.0).color(TEXT_DIM));
    ui.add_space(20.0);

    // ── Paths card ────────────────────────────────────────────────────────────
    card(ui, |ui| {
        section_title(ui, "SOURCE");
        path_row(ui, &mut app.input_path, "Click Browse or paste a path…");
        ui.add_space(14.0);
        section_title(ui, "DESTINATION");
        path_row(ui, &mut app.output_path, "Output folder — created automatically if needed");
    });
    ui.add_space(12.0);

    // ── File type filter card ─────────────────────────────────────────────────
    card(ui, |ui| {
        section_title(ui, "FILE TYPES");

        // "All file types" master toggle
        let all_before = app.filter.all_types;
        ui.checkbox(
            &mut app.filter.all_types,
            RichText::new("All file types").color(TEXT).size(14.0),
        );

        // When toggling "all" back on, reset every group to enabled
        if !all_before && app.filter.all_types {
            for g in &mut app.filter.groups { g.enabled = true; }
        }

        if !app.filter.all_types {
            ui.add_space(10.0);

            // Select All / Deselect All quick links
            ui.horizontal(|ui| {
                ui.label(RichText::new("Select:").size(12.0).color(TEXT_DIM));
                if ui.small_button("All").clicked() {
                    for g in &mut app.filter.groups { g.enabled = true; }
                }
                if ui.small_button("None").clicked() {
                    for g in &mut app.filter.groups { g.enabled = false; }
                }
            });
            ui.add_space(6.0);

            // Type checkboxes in a wrapped row
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);
                for g in &mut app.filter.groups {
                    type_checkbox(ui, &mut g.enabled, g.label, g.extensions);
                }
            });

            // Custom extensions
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(RichText::new("Custom extensions:").size(12.0).color(TEXT_DIM));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut app.filter.new_custom)
                        .hint_text(".ext")
                        .desired_width(100.0),
                );
                let hit_enter =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if hit_enter || styled_btn(ui, "+ Add", SURFACE2, true) {
                    let raw = app.filter.new_custom.trim().to_lowercase();
                    let ext = raw.trim_start_matches('.').to_string();
                    if !ext.is_empty() && !app.filter.custom_exts.contains(&ext) {
                        app.filter.custom_exts.push(ext);
                    }
                    app.filter.new_custom.clear();
                }
            });

            if !app.filter.custom_exts.is_empty() {
                ui.add_space(6.0);
                let mut remove: Option<usize> = None;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (i, ext) in app.filter.custom_exts.iter().enumerate() {
                        if chip(ui, &format!(".{ext}")) { remove = Some(i); }
                    }
                });
                if let Some(i) = remove { app.filter.custom_exts.remove(i); }
            }
        }
    });
    ui.add_space(12.0);

    // ── Skip folders card ─────────────────────────────────────────────────────
    card(ui, |ui| {
        section_title(ui, "SKIP FOLDERS");
        ui.label(
            RichText::new("Folders with these names (at any depth) are ignored entirely.")
                .size(12.0)
                .color(TEXT_DIM),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.new_skip)
                    .hint_text("Folder name  (e.g. node_modules)")
                    .desired_width(280.0),
            );
            let hit_enter =
                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if hit_enter || styled_btn(ui, "+ Add", ACCENT, false) {
                let name = app.new_skip.trim().to_string();
                if !name.is_empty() && !app.skip_folders.contains(&name) {
                    app.skip_folders.push(name);
                }
                app.new_skip.clear();
            }
        });

        if !app.skip_folders.is_empty() {
            ui.add_space(10.0);
            let mut remove: Option<usize> = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for (i, name) in app.skip_folders.iter().enumerate() {
                    if chip(ui, name) { remove = Some(i); }
                }
            });
            if let Some(i) = remove { app.skip_folders.remove(i); }
        }
    });
    ui.add_space(20.0);

    // ── Extract button ────────────────────────────────────────────────────────
    let can_start = !app.input_path.trim().is_empty()
        && !app.output_path.trim().is_empty()
        && app.state != AppState::Running;

    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        let (label, fill) = match app.state {
            AppState::Done    => ("↺   Extract Again",   Color32::from_rgb(60,  100, 175)),
            AppState::Running => ("Extracting…",          Color32::from_rgb(45,   75, 140)),
            AppState::Idle    => ("Extract Files",        Color32::from_rgb(60,  130, 210)),
        };
        let btn = egui::Button::new(RichText::new(label).size(15.0).color(Color32::WHITE))
            .fill(if can_start { fill } else { SURFACE2 })
            .min_size(Vec2::new(220.0, 44.0));
        if ui.add_enabled(can_start, btn).clicked() { app.start_extraction(); }
        if app.state == AppState::Running {
            ui.add_space(8.0);
            ui.spinner();
        }
    });

    // ── Progress card ─────────────────────────────────────────────────────────
    if app.state == AppState::Running || app.state == AppState::Done {
        ui.add_space(20.0);
        card(ui, |ui| {
            let progress = if app.total > 0 {
                (app.copied + app.errors) as f32 / app.total as f32
            } else { 0.0 };
            ui.add(
                egui::ProgressBar::new(progress)
                    .show_percentage()
                    .animate(app.state == AppState::Running)
                    .fill(if app.errors > 0 { Color32::from_rgb(224, 175, 104) } else { ACCENT }),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} / {}  files copied", app.copied, app.total))
                        .color(TEXT).size(13.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if app.errors > 0 {
                        ui.label(RichText::new(format!("⚠  {} error(s)", app.errors)).color(RED).size(13.0));
                    } else if app.state == AppState::Done {
                        ui.label(RichText::new("✓  Complete").color(GREEN).size(13.0));
                    }
                });
            });
        });
    }

    // ── Log card ──────────────────────────────────────────────────────────────
    if !app.log.is_empty() {
        ui.add_space(12.0);
        card(ui, |ui| {
            section_title(ui, "LOG");
            ScrollArea::vertical()
                .max_height(160.0)
                .stick_to_bottom(true)
                .id_salt("log")
                .show(ui, |ui| {
                    for (text, level) in &app.log {
                        let (icon, color) = match level {
                            LogLevel::Info    => ("·", TEXT_DIM),
                            LogLevel::Success => ("✓", GREEN),
                            LogLevel::Error   => ("✗", RED),
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon).color(color).size(13.0).monospace());
                            ui.label(RichText::new(text).color(color).size(13.0));
                        });
                    }
                });
        });
    }
}

// ── Widget helpers ────────────────────────────────────────────────────────────

fn padded(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width() - 24.0);
            content(ui);
        });
    });
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(18.0, 16.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui);
        });
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(10.0).color(TEXT_DIM).strong());
    ui.add_space(6.0);
}

fn path_row(ui: &mut egui::Ui, path: &mut String, hint: &str) {
    ui.horizontal(|ui| {
        let available = ui.available_width();
        let color = if path.is_empty() { TEXT_DIM } else { TEXT };
        ui.add(
            egui::TextEdit::singleline(path)
                .hint_text(hint)
                .text_color(color)
                .desired_width(available - 96.0),
        );
        if styled_btn(ui, "Browse…", SURFACE2, true) {
            if let Some(p) = FileDialog::new().pick_folder() {
                *path = p.to_string_lossy().into_owned();
            }
        }
    });
}

fn styled_btn(ui: &mut egui::Ui, label: &str, fill: Color32, border: bool) -> bool {
    let stroke = if border { Stroke::new(1.0, BORDER) } else { Stroke::NONE };
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(TEXT))
            .fill(fill)
            .stroke(stroke),
    )
    .clicked()
}

/// A checkbox styled as a pill/chip. Shows extensions as a subtitle.
fn type_checkbox(ui: &mut egui::Ui, enabled: &mut bool, label: &str, exts: &[&str]) {
    let fill = if *enabled { Color32::from_rgb(50, 65, 110) } else { SURFACE2 };
    let border = if *enabled {
        Stroke::new(1.0, ACCENT)
    } else {
        Stroke::new(1.0, BORDER)
    };

    let resp = Frame::none()
        .fill(fill)
        .stroke(border)
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.set_min_width(90.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let label_color = if *enabled { TEXT } else { TEXT_DIM };
                ui.label(RichText::new(label).size(13.0).color(label_color));
                let ext_str = exts.iter()
                    .take(3)
                    .map(|e| format!(".{e}"))
                    .collect::<Vec<_>>()
                    .join("  ");
                let suffix = if exts.len() > 3 { "…" } else { "" };
                ui.label(
                    RichText::new(format!("{ext_str}{suffix}"))
                        .size(10.0)
                        .color(TEXT_DIM),
                );
            });
        })
        .response;

    if resp.interact(egui::Sense::click()).clicked() {
        *enabled = !*enabled;
    }
}

/// Chip tag. Returns true if × was clicked.
fn chip(ui: &mut egui::Ui, name: &str) -> bool {
    let mut removed = false;
    Frame::none()
        .fill(SURFACE2)
        .stroke(Stroke::new(1.0, BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin { left: 10.0, right: 4.0, top: 4.0, bottom: 4.0 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(name).size(12.0).color(TEXT));
                let x = ui.add(
                    egui::Button::new(RichText::new("✕").size(10.0).color(TEXT_DIM))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .frame(false),
                );
                if x.on_hover_text("Remove").clicked() { removed = true; }
            });
        });
    removed
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn run(
        input: PathBuf,
        output: PathBuf,
        skips: HashSet<String>,
        allowed: Option<HashSet<String>>,
    ) -> (usize, usize, usize) {
        let (tx, rx) = channel();
        extract_files(input, output, skips, allowed, tx);
        let (mut total, mut copied, mut errors) = (0, 0, 0);
        loop {
            match rx.recv().unwrap() {
                WorkerMsg::TotalFound(n) => total = n,
                WorkerMsg::FileCopied    => copied += 1,
                WorkerMsg::Error(_)      => errors += 1,
                WorkerMsg::Done          => break,
            }
        }
        (total, copied, errors)
    }

    #[test]
    fn copies_files_and_skips_folders() {
        let tmp = std::env::temp_dir().join("fe_t1");
        let inp = tmp.join("in");
        let out = tmp.join("out");
        let _ = fs::remove_dir_all(&tmp);

        fs::create_dir_all(inp.join("sub1")).unwrap();
        fs::create_dir_all(inp.join("skip_me")).unwrap();
        fs::create_dir_all(inp.join("sub2")).unwrap();

        fs::write(inp.join("root.txt"),           "root").unwrap();
        fs::write(inp.join("sub1/a.txt"),         "a").unwrap();
        fs::write(inp.join("skip_me/secret.txt"), "skip").unwrap();
        fs::write(inp.join("sub2/b.txt"),         "b").unwrap();
        fs::write(inp.join("sub2/root.txt"),      "dup").unwrap();

        let mut skips = HashSet::new();
        skips.insert("skip_me".into());
        let (total, copied, errors) = run(inp, out.clone(), skips, None);

        assert_eq!(total,  4);
        assert_eq!(copied, 4);
        assert_eq!(errors, 0);
        assert!(out.join("root.txt").exists());
        assert!(out.join("a.txt").exists());
        assert!(out.join("b.txt").exists());
        assert!(out.join("root_1.txt").exists(), "duplicate renamed");
        assert!(!out.join("secret.txt").exists(), "skipped file must be absent");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn file_type_filter_works() {
        let tmp = std::env::temp_dir().join("fe_t5");
        let inp = tmp.join("in");
        let out = tmp.join("out");
        let _ = fs::remove_dir_all(&tmp);

        fs::create_dir_all(inp.join("sub")).unwrap();
        fs::write(inp.join("report.pdf"),    "pdf").unwrap();
        fs::write(inp.join("notes.txt"),     "txt").unwrap();
        fs::write(inp.join("sub/deck.pptx"), "ppt").unwrap();
        fs::write(inp.join("sub/photo.jpg"), "img").unwrap();

        let mut allowed = HashSet::new();
        allowed.insert("pdf".into());
        allowed.insert("pptx".into());

        let (total, copied, errors) = run(inp, out.clone(), HashSet::new(), Some(allowed));

        assert_eq!(total,  2, "only pdf + pptx should match");
        assert_eq!(copied, 2);
        assert_eq!(errors, 0);
        assert!(out.join("report.pdf").exists());
        assert!(out.join("deck.pptx").exists());
        assert!(!out.join("notes.txt").exists());
        assert!(!out.join("photo.jpg").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn output_nested_inside_input_is_skipped() {
        let tmp = std::env::temp_dir().join("fe_t2");
        let inp = tmp.join("in");
        let out = inp.join("output");
        let _ = fs::remove_dir_all(&tmp);

        fs::create_dir_all(&inp).unwrap();
        fs::write(inp.join("file.txt"), "hi").unwrap();

        let (total, copied, errors) = run(inp, out.clone(), HashSet::new(), None);

        assert_eq!(total,  1);
        assert_eq!(copied, 1);
        assert_eq!(errors, 0);
        assert!(out.join("file.txt").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deep_nesting_and_multiple_duplicates() {
        let tmp = std::env::temp_dir().join("fe_t4");
        let inp = tmp.join("in");
        let out = tmp.join("out");
        let _ = fs::remove_dir_all(&tmp);

        fs::create_dir_all(inp.join("a/b/c")).unwrap();
        fs::write(inp.join("a/img.jpg"),     "1").unwrap();
        fs::write(inp.join("a/b/img.jpg"),   "2").unwrap();
        fs::write(inp.join("a/b/c/img.jpg"), "3").unwrap();

        let (total, copied, errors) = run(inp, out.clone(), HashSet::new(), None);

        assert_eq!(total,  3);
        assert_eq!(copied, 3);
        assert_eq!(errors, 0);
        assert!(out.join("img.jpg").exists());
        assert!(out.join("img_1.jpg").exists());
        assert!(out.join("img_2.jpg").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
