#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod document;
mod export;
mod native;
mod process;
#[cfg(test)]
mod tests;
mod viewer;
mod worker;

use anyhow::{Context as _, Result};
use document::{Defaults, Document, Import, Page};
use export::{Format, Options, Paper};
use process::{Edit, Filter};
use pulse_ui::{self as p, Latest, Shell, eframe, egui::*};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use viewer::Viewer;
use worker::{Control, Task};

fn main() {
    p::run("Scanner", |cc, shell| Scanner::new(&cc.egui_ctx, shell));
}

enum Outcome {
    Imported(Import),
    Cameras(Vec<native::Camera>),
    Languages(Vec<(String, String)>),
    Angle(usize, f32),
    Ocr(document::Recognized),
    Saved {
        count: usize,
        expected: usize,
        folder: PathBuf,
        all: bool,
        format: Format,
    },
}

#[derive(Clone, Copy)]
enum Confirm {
    Close,
    Clear,
    Remove,
    ReplaceText(bool),
}

struct Live {
    devices: Vec<native::Camera>,
    selected: usize,
    reader: Option<Task<()>>,
    frames: Arc<Latest<native::Frame>>,
    frame: Option<(Arc<image::RgbImage>, Instant)>,
    texture: Option<TextureHandle>,
}

impl Live {
    fn new(ctx: &Context) -> Self {
        Self {
            devices: Vec::new(),
            selected: 0,
            reader: None,
            frames: Latest::new(ctx),
            frame: None,
            texture: None,
        }
    }
    fn start(&mut self, ctx: &Context) -> Result<()> {
        let device = self
            .devices
            .get(self.selected)
            .context("Find and select a camera first")?
            .clone();
        let frames = self.frames.clone();
        self.reader = Some(Task::start(ctx, "Opening camera…", move |ctl| {
            native::stream(device,frames,ctl).context("Camera not available. Check Settings → Privacy & security → Camera, close other camera apps and refresh.")
        })?);
        Ok(())
    }
    fn stop(&mut self) {
        if let Some(task) = &self.reader {
            task.control.stop();
        }
        self.frame = None;
        self.texture = None;
    }
    fn poll(&mut self, ctx: &Context) -> Result<()> {
        let Some(task) = &mut self.reader else {
            return Ok(());
        };
        if let Some(done) = task.poll() {
            let stopped = task.control.cancelled();
            self.reader = None;
            self.frames.take();
            self.frame = None;
            self.texture = None;
            if !stopped {
                done?;
            }
            return Ok(());
        }
        if !task.control.cancelled()
            && let Some(frame) = self.frames.take()
        {
            match &mut self.texture {
                Some(texture) => texture.set(viewer::color(&frame.preview), TextureOptions::LINEAR),
                None => self.texture = Some(viewer::texture(ctx, &frame.preview)),
            }
            self.frame = Some((frame.image, frame.when));
        }
        Ok(())
    }
}

struct Scanner {
    shell: Shell,
    tab: usize,
    doc: Document,
    viewer: Viewer,
    defaults: Defaults,
    live: Live,
    task: Option<Task<Outcome>>,
    message: String,
    issues: Vec<String>,
    show_issues: bool,
    editing: bool,
    languages: Vec<(String, String)>,
    language: usize,
    text_dirty: bool,
    options: Options,
    output_name: String,
    only_current: bool,
    confirm: Option<Confirm>,
    quitting: bool,
    scroll_to: bool,
}

impl Scanner {
    fn new(ctx: &Context, shell: Shell) -> Self {
        Self {
            shell,
            tab: 0,
            doc: Document::default(),
            viewer: Viewer::default(),
            defaults: Defaults {
                auto: true,
                filter: Filter::Color,
            },
            live: Live::new(ctx),
            task: None,
            message: "Offline  /  No camera in use".into(),
            issues: Vec::new(),
            show_issues: false,
            editing: false,
            languages: vec![("Windows default".into(), String::new())],
            language: 0,
            text_dirty: false,
            options: Options::default(),
            output_name: "Scan".into(),
            only_current: false,
            confirm: None,
            quitting: false,
            scroll_to: false,
        }
    }

    fn report(&mut self, message: impl Into<String>, issues: Vec<String>) {
        self.message = message.into();
        self.issues = issues;
        if !self.issues.is_empty() {
            self.show_issues = true;
        }
    }

    fn fail(&mut self, e: anyhow::Error) {
        self.report("Check the details and try again.", vec![format!("{e:#}")]);
    }

    fn run(
        &mut self,
        ctx: &Context,
        label: &str,
        work: impl FnOnce(&Control) -> Result<Outcome> + Send + 'static,
    ) {
        if self.task.is_some() {
            self.shell
                .notice("Wait for the current operation or cancel it.");
            return;
        }
        match Task::start(ctx, label, work) {
            Ok(task) => self.task = Some(task),
            Err(e) => self.fail(e),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        if let Err(e) = self.live.poll(ctx) {
            self.fail(e);
        }
        if let Some(task) = &mut self.task
            && let Some(outcome) = task.poll()
        {
            let cancelled = task.control.cancelled();
            self.task = None;
            match outcome {
                Err(_) if cancelled => {
                    self.report("Cancelled. No new document was saved.", Vec::new())
                }
                Err(e) => self.fail(e),
                Ok(Outcome::Imported(batch)) => {
                    let n = batch.pages.len();
                    match self.doc.add(batch.pages) {
                        Ok(()) => {
                            if n > 0 {
                                self.viewer.rebuild(ctx, &self.doc);
                                self.viewer.crop = true;
                                self.viewer.reset_zoom();
                                self.tab = 1;
                            }
                            self.report(
                                format!(
                                    "{}Added {n} page(s)  •  Check the crop before export.",
                                    if cancelled { "Stopped. " } else { "" }
                                ),
                                batch.issues,
                            );
                        }
                        Err(e) => self.fail(e),
                    }
                }
                Ok(Outcome::Cameras(devices)) => {
                    self.live.devices = devices;
                    self.live.selected = 0;
                    self.report("Choose a device, then Start camera.", Vec::new());
                }
                Ok(Outcome::Languages(langs)) => {
                    self.language = 0;
                    self.languages.truncate(1);
                    self.languages.extend(langs);
                    self.report("Choose an installed OCR language.", Vec::new());
                }
                Ok(Outcome::Angle(index, angle)) => {
                    let page = &mut self.doc.pages[index];
                    let before = page.edit;
                    page.edit.angle = angle;
                    page.record(before);
                    self.doc.dirty = true;
                    self.viewer.crop = false;
                    self.report(format!("Straighten  •  {angle:.1}°"), Vec::new());
                }
                Ok(Outcome::Ocr(recognized)) => {
                    let n = recognized.text.len();
                    for (i, text) in recognized.text {
                        let page = &mut self.doc.pages[i];
                        page.text = text;
                        page.text_edit = Some(page.edit);
                    }
                    if n > 0 {
                        self.text_dirty = true;
                    }
                    self.report(
                        format!(
                            "{}Read {n} page(s). Proofread before saving.",
                            if cancelled { "Stopped. " } else { "" }
                        ),
                        recognized.issues,
                    );
                }
                Ok(Outcome::Saved {
                    count,
                    expected,
                    folder,
                    all,
                    format,
                }) => {
                    if all && count == expected {
                        if format == Format::Text {
                            self.text_dirty = false;
                        } else {
                            self.doc.dirty = false;
                        }
                    }
                    self.report(
                        format!(
                            "Saved {count} of {expected} file(s) to {}",
                            folder.display()
                        ),
                        Vec::new(),
                    );
                    self.shell.notice(self.message.clone());
                }
            }
        }
        if let Err(e) = self
            .viewer
            .tick(ctx, &mut self.doc, matches!(self.tab, 1 | 3))
        {
            self.fail(e);
        }
    }

    fn import(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        if self.task.is_some() {
            self.shell
                .notice("Wait for the current operation or cancel it first.");
            return;
        }
        self.live.stop();
        let defaults = self.defaults;
        let budget = self.doc.budget();
        self.run(ctx, "Reading photos…", move |ctl| {
            Ok(Outcome::Imported(document::import(
                paths, defaults, budget, ctl,
            )))
        });
    }

    fn browse(&mut self, ctx: &Context) {
        self.live.stop();
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Phone photos and images", document::FORMATS)
            .pick_files()
        {
            self.import(ctx, paths);
        }
    }

    fn capture(&mut self, ctx: &Context) {
        let Some((image, when)) = &self.live.frame else {
            return;
        };
        if when.elapsed() > Duration::from_secs(2) {
            self.shell.notice("Waiting for a fresh camera frame.");
            return;
        }
        let image = image.clone();
        self.live.stop();
        let defaults = self.defaults;
        let name = format!("Camera {}", self.doc.pages.len() + 1);
        self.run(ctx, "Preparing camera image…", move |_| {
            let page = Page::new(name, image, defaults)?;
            Ok(Outcome::Imported(Import {
                pages: vec![page],
                issues: Vec::new(),
            }))
        });
    }

    fn request_ocr(&mut self, ctx: &Context, all: bool) {
        if self
            .doc
            .pages
            .iter()
            .enumerate()
            .any(|(i, p)| (all || i == self.doc.current) && !p.text.is_empty())
        {
            self.confirm = Some(Confirm::ReplaceText(all));
        } else {
            self.ocr(ctx, all);
        }
    }

    fn ocr(&mut self, ctx: &Context, all: bool) {
        let pages: Vec<_> = self
            .doc
            .pages
            .iter()
            .enumerate()
            .filter(|(i, _)| all || *i == self.doc.current)
            .map(|(i, p)| (i, p.snapshot()))
            .collect();
        let tag = self.languages[self.language].1.clone();
        self.run(ctx, "Preparing OCR…", move |ctl| {
            Ok(Outcome::Ocr(document::read_text(pages, ctl, |image| {
                native::recognize(image, &tag, ctl)
            })))
        });
    }

    fn save(&mut self, ctx: &Context) {
        let options = self.options;
        let base = self.output_name.clone();
        if let Err(e) = export::validate_name(&base) {
            self.fail(e);
            return;
        }
        let Some(folder) = rfd::FileDialog::new()
            .set_title("Export to folder • existing files never replaced")
            .pick_folder()
        else {
            return;
        };
        let all = !self.only_current || self.doc.pages.len() == 1;
        let pages: Vec<_> = self
            .doc
            .pages
            .iter()
            .enumerate()
            .filter(|(i, _)| all || *i == self.doc.current)
            .map(|(_, p)| p.snapshot())
            .collect();
        self.run(ctx, "Preparing export…", move |ctl| {
            let expected = export::targets(&folder, &base, options.format, pages.len())?.len();
            let count = export::write(&pages, &folder, &base, options, ctl)?;
            Ok(Outcome::Saved {
                count,
                expected,
                folder,
                all,
                format: options.format,
            })
        });
    }

    fn select(&mut self, index: usize) {
        if index < self.doc.pages.len() {
            self.doc.current = index;
            self.viewer.reset_zoom();
            self.viewer.corner = 0;
            self.scroll_to = true;
        }
    }

    fn reorder(&mut self, from: usize, to: usize) {
        if from == to || to >= self.doc.pages.len() {
            return;
        }
        self.doc.move_page(from, to);
        let thumb = self.viewer.thumbs.remove(from);
        self.viewer.thumbs.insert(to, thumb);
        if self.doc.pages.iter().any(|p| !p.text.is_empty()) {
            self.text_dirty = true;
        }
        self.scroll_to = true;
    }

    fn undo(&mut self) {
        if let Some(page) = self.doc.pages.get_mut(self.doc.current)
            && let Some(edit) = page.undo.pop_back()
        {
            page.edit = edit;
            self.doc.dirty = true;
            self.shell.notice("Page adjustment undone.");
        }
    }

    fn shortcuts(&mut self, ctx: &Context) {
        let key = |m, k| ctx.input_mut(|i| i.consume_key(m, k));
        if key(Modifiers::CTRL, Key::O) {
            self.browse(ctx);
            return;
        }
        if self.tab == 0 && self.live.frame.is_some() && key(Modifiers::NONE, Key::Space) {
            self.capture(ctx);
            return;
        }
        if self.doc.pages.is_empty() {
            return;
        }
        if key(Modifiers::CTRL, Key::S) {
            self.live.stop();
            self.tab = 4;
            return;
        }
        if self.tab == 3 || self.tab == 4 {
            return;
        }
        let index = self.doc.current;
        if key(Modifiers::NONE, Key::PageUp) {
            self.select(index.saturating_sub(1));
        }
        if key(Modifiers::NONE, Key::PageDown) {
            self.select(index + 1);
        }
        if self.tab == 2 {
            if key(Modifiers::ALT, Key::ArrowUp) {
                self.reorder(index, index.saturating_sub(1));
            }
            if key(Modifiers::ALT, Key::ArrowDown) {
                self.reorder(index, index + 1);
            }
            if key(Modifiers::NONE, Key::Delete) {
                self.confirm = Some(Confirm::Remove);
            }
        }
        if self.tab != 1 {
            return;
        }
        if key(Modifiers::CTRL, Key::Z) {
            self.undo();
        }
        if key(Modifiers::NONE, Key::V) {
            self.viewer.crop = !self.viewer.crop;
        }
        let page = &mut self.doc.pages[self.doc.current];
        let before = page.edit;
        if key(Modifiers::NONE, Key::R) {
            page.edit.turns = (page.edit.turns + 1) % 4;
            self.viewer.crop = false;
        }
        if self.viewer.crop {
            for (i, k) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4]
                .into_iter()
                .enumerate()
            {
                if key(Modifiers::NONE, k) {
                    self.viewer.corner = i;
                }
            }
            for (k, dx, dy) in [
                (Key::ArrowLeft, -1., 0.),
                (Key::ArrowRight, 1., 0.),
                (Key::ArrowUp, 0., -1.),
                (Key::ArrowDown, 0., 1.),
            ] {
                let step = if key(Modifiers::SHIFT, k) {
                    10.
                } else if key(Modifiers::NONE, k) {
                    1.
                } else {
                    continue;
                };
                let mut quad = page.edit.quad;
                let p = &mut quad[self.viewer.corner];
                p.0 = (p.0 + dx * step / page.source.width() as f32).clamp(0., 1.);
                p.1 = (p.1 + dy * step / page.source.height() as f32).clamp(0., 1.);
                if process::valid(quad) {
                    page.edit.quad = quad;
                }
            }
        }
        if before != page.edit {
            page.record(before);
            self.doc.dirty = true;
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            if let Some(task) = &self.task {
                ui.spinner();
                if !task.control.cancelled() && ui.small_button("Cancel").clicked() {
                    task.control.stop();
                }
                ui.add(
                    Label::new(p::small(
                        t,
                        if task.control.cancelled() {
                            "Stopping…"
                        } else {
                            &task.label
                        },
                    ))
                    .truncate(),
                );
                return;
            }
            if self.live.reader.is_some() {
                if ui.button("Stop camera").clicked() {
                    self.live.stop();
                }
                if let Some((frame, _)) = &self.live.frame {
                    ui.colored_label(
                        t.series[0],
                        format!(
                            "LIVE   •   {} × {}   /   Video only",
                            frame.width(),
                            frame.height()
                        ),
                    );
                } else if self
                    .live
                    .reader
                    .as_ref()
                    .is_some_and(|task| task.control.cancelled())
                {
                    ui.label(p::small(t, "Releasing camera…"));
                } else {
                    ui.spinner();
                    ui.label(p::small(t, "Opening camera…"));
                }
                return;
            }
            if !self.issues.is_empty()
                && ui
                    .small_button(
                        RichText::new(format!("{} issues", self.issues.len())).color(t.warning),
                    )
                    .clicked()
            {
                self.show_issues = true;
            }
            let (slots, pixels) = self.doc.budget();
            ui.label(p::small(
                t,
                format!(
                    "{} pages  /  {:.1} MP",
                    self.doc.pages.len(),
                    (document::PIXEL_LIMIT - pixels) as f32 / 1e6
                ),
            ))
            .on_hover_text(format!(
                "{slots} free page slots, {:.1} MP left",
                pixels as f32 / 1e6
            ));
            ui.separator();
            ui.add(Label::new(p::small(t, &self.message)).truncate())
                .on_hover_text(&self.message);
        });
    }

    fn header(&mut self, ui: &mut Ui, title: &str, with_pages: bool) {
        let t = self.shell.t;
        p::header(ui, title, |ui| {
            ui.add_enabled_ui(self.task.is_none(), |ui| {
                if p::primary(ui, t, "Import photos")
                    .on_hover_text("Ctrl+O")
                    .clicked()
                {
                    self.browse(ui.ctx());
                }
                if with_pages {
                    let i = self.doc.current;
                    if p::glyph_button(ui, "\u{e76c}", "Next page (Page Down)").clicked() {
                        self.select(i + 1);
                    }
                    ui.label(p::small(t, format!("{} / {}", i + 1, self.doc.pages.len())));
                    if p::glyph_button(ui, "\u{e76b}", "Previous page (Page Up)").clicked() {
                        self.select(i.saturating_sub(1));
                    }
                } else if !self.doc.pages.is_empty() && ui.button("New scan…").clicked() {
                    self.confirm = Some(Confirm::Clear);
                }
            });
        });
        self.status(ui);
    }

    fn capture_tab(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.header(ui, "Scan", false);
        if let Some(texture) = &self.live.texture {
            let area = ui
                .allocate_exact_size(
                    vec2(
                        ui.available_width(),
                        (ui.available_height() - 53.).max(125.),
                    ),
                    Sense::hover(),
                )
                .0;
            ui.painter().rect_filled(area, 12, t.panel);
            let frame = viewer::fit(area.shrink(8.), texture);
            viewer::paint(ui, frame, texture);
            let guide = frame.shrink2(frame.size() * 0.075);
            for p in [
                guide.left_top(),
                guide.left_bottom(),
                guide.right_top(),
                guide.right_bottom(),
            ] {
                let delta = guide.center() - p;
                let d = vec2(delta.x.signum(), delta.y.signum());
                ui.painter()
                    .line_segment([p, p + vec2(26. * d.x, 0.)], (3., t.accent));
                ui.painter()
                    .line_segment([p, p + vec2(0., 26. * d.y)], (3., t.accent));
            }
            ui.horizontal(|ui| {
                if p::primary(ui, t, "Capture  •  Space").clicked() {
                    self.capture(ui.ctx());
                }
                ui.label(p::small(
                    t,
                    "Hold still. Capturing closes the camera and opens the editor.",
                ));
            });
            return;
        }
        ScrollArea::vertical().id_salt("source").show(ui,|ui| {
            p::empty(ui,t,"\u{e8a5}","Drop phone photos here","Import JPEG, PNG, HEIC with Windows codecs, TIFF, BMP or WebP. Each photo adds a page. No uploads or background capture.");
            ui.add_enabled_ui(self.task.is_none() && self.live.reader.is_none(),|ui| {
                p::panel(ui,t,|ui| {
                    ui.label(p::section("Webcam"));
                    ui.label(p::small(t,"Find cameras lists devices only. Start camera opens a live video preview without audio. Leaving Scan stops it."));
                    ui.horizontal_wrapped(|ui| {
                        let label=if self.live.devices.is_empty(){"Find cameras"}else{"Refresh"};
                        if ui.button(label).clicked(){self.run(ui.ctx(),"Finding cameras…",|ctl|native::cameras(ctl).map(Outcome::Cameras));}
                        if !self.live.devices.is_empty() {
                            ComboBox::from_id_salt("camera").width(220.).truncate().selected_text(&self.live.devices[self.live.selected].name).show_ui(ui,|ui|{
                                for (i,camera) in self.live.devices.iter().enumerate(){ui.selectable_value(&mut self.live.selected,i,&camera.name);}
                            });
                            if p::primary(ui,t,"Start camera").clicked() && let Err(e)=self.live.start(ui.ctx()){self.fail(e);}
                        }
                    });
                });
                p::panel(ui,t,|ui| {
                    ui.label(p::section("New page settings"));
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.defaults.auto,"Detect page edges");
                        ComboBox::from_id_salt("default-filter").selected_text(self.defaults.filter.label()).show_ui(ui,|ui|{
                            for f in Filter::ALL{ui.selectable_value(&mut self.defaults.filter,f,f.label());}
                        });
                        if !self.doc.pages.is_empty() && ui.button("Resume editing").clicked(){self.tab=1;}
                    });
                    ui.label(p::small(t,"Up to 48 pages or 120 MP per document. Pages live in memory until exported."));
                });
            });
        });
    }

    fn edit_tab(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.header(ui, "Edit page", true);
        let index = self.doc.current;
        let mut auto = false;
        let mut undo = false;
        ui.add_enabled_ui(self.task.is_none(), |ui| {
            let page = &mut self.doc.pages[index];
            let before = page.edit;
            let w = ui.available_width();
            let h = ui.available_height();
            let inspector = (w * 0.31).clamp(230., 285.);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(w - inspector - 12., h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.viewer.crop, true, "Corners");
                            ui.selectable_value(&mut self.viewer.crop, false, "Result");
                            ui.add(Label::new(p::small(t, &page.name)).truncate())
                                .on_hover_text(&page.name);
                        });
                        self.viewer.canvas(
                            ui,
                            t,
                            page,
                            vec2(
                                ui.available_width(),
                                (ui.available_height() - 45.).max(110.),
                            ),
                        );
                        if self.viewer.crop {
                            ui.add(
                                Label::new(p::small(
                                    t,
                                    "Drag handles • 1–4 select • arrows adjust • V previews",
                                ))
                                .truncate(),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                if ui.button("Fit").clicked() {
                                    self.viewer.reset_zoom();
                                }
                                ui.add(
                                    Slider::new(&mut self.viewer.zoom, 1.0..=5.0)
                                        .suffix("×")
                                        .fixed_decimals(1),
                                );
                                ui.label(p::small(t, "Drag to pan"));
                            });
                        }
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(inspector, h),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ScrollArea::vertical().id_salt("adjust").show(ui, |ui| {
                            ui.spacing_mut().slider_width = (inspector - 90.).max(105.);
                            ui.label(p::section("Perspective"));
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled(page.detected.is_some(), Button::new("Auto crop"))
                                    .clicked()
                                    && let Some(q) = page.detected
                                {
                                    page.edit.quad = q;
                                    self.viewer.crop = true;
                                }
                                if ui.button("Full frame").clicked() {
                                    page.edit.quad = process::FULL;
                                    self.viewer.crop = true;
                                }
                            });
                            if page.detected.is_none() {
                                ui.label(p::small(
                                    t,
                                    "No clear border. Position the corners manually.",
                                ));
                            }
                            ui.horizontal(|ui| {
                                if ui.button("−90°").on_hover_text("Rotate left").clicked() {
                                    page.edit.turns = (page.edit.turns + 3) % 4;
                                    self.viewer.crop = false;
                                }
                                if ui
                                    .button("+90°")
                                    .on_hover_text("Rotate right (R)")
                                    .clicked()
                                {
                                    page.edit.turns = (page.edit.turns + 1) % 4;
                                    self.viewer.crop = false;
                                }
                                ui.label(p::small(
                                    t,
                                    format!("{}°", u16::from(page.edit.turns) * 90),
                                ));
                            });
                            ui.horizontal(|ui| {
                                ui.label(p::small(t, "Straighten"));
                                auto = ui.small_button("Level text").clicked();
                            });
                            if ui
                                .add(
                                    Slider::new(&mut page.edit.angle, -15.0..=15.0)
                                        .suffix("°")
                                        .fixed_decimals(1),
                                )
                                .changed()
                            {
                                self.viewer.crop = false;
                            }
                            ui.separator();
                            ui.label(p::section("Finish"));
                            ComboBox::from_id_salt("filter")
                                .width(inspector - 22.)
                                .selected_text(page.edit.filter.label())
                                .show_ui(ui, |ui| {
                                    for f in Filter::ALL {
                                        if ui
                                            .selectable_value(&mut page.edit.filter, f, f.label())
                                            .changed()
                                        {
                                            self.viewer.crop = false;
                                        }
                                    }
                                });
                            ui.label(p::small(t, "Brightness"));
                            if ui
                                .add(Slider::new(&mut page.edit.brightness, -70..=70))
                                .changed()
                            {
                                self.viewer.crop = false;
                            }
                            if page.edit.filter == Filter::Mono {
                                ui.label(p::small(t, "Ink threshold"));
                                if ui.add(Slider::new(&mut page.edit.detail, 1..=60)).changed() {
                                    self.viewer.crop = false;
                                }
                            } else {
                                ui.label(p::small(t, "Contrast"));
                                if ui
                                    .add(Slider::new(&mut page.edit.contrast, -60..=100))
                                    .changed()
                                {
                                    self.viewer.crop = false;
                                }
                            }
                            ui.horizontal_wrapped(|ui| {
                                undo = ui
                                    .add_enabled(!page.undo.is_empty(), Button::new("Undo"))
                                    .clicked();
                                if ui.button("Reset").clicked() {
                                    page.edit = Edit::default();
                                    self.viewer.crop = true;
                                }
                                if p::primary(ui, t, "Pages").clicked() {
                                    self.tab = 2;
                                    self.scroll_to = true;
                                }
                            });
                        });
                    },
                );
            });
            if page.edit != before {
                if !self.editing {
                    page.record(before);
                }
                self.doc.dirty = true;
                self.editing = ui.input(|i| i.pointer.any_down());
            }
            if !ui.input(|i| i.pointer.any_down()) {
                self.editing = false;
            }
        });
        if undo {
            self.undo();
        }
        if auto {
            let page = self.doc.pages[index].snapshot();
            self.run(ui.ctx(), "Finding text angle…", move |_| {
                process::straighten(&page.source, page.edit).map(|a| Outcome::Angle(index, a))
            });
        }
    }

    fn pages_tab(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.header(ui, "Pages", false);
        ui.add_enabled_ui(self.task.is_none(),|ui| {
            let current=self.doc.current;
            let n=self.doc.pages.len();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(current>0,Button::new("Move up")).clicked(){self.reorder(current,current-1);}
                if ui.add_enabled(current+1<n,Button::new("Move down")).clicked(){self.reorder(current,current+1);}
                if ui.button("Remove…").clicked(){self.confirm=Some(Confirm::Remove);}
                if ui.button("Edit page").clicked(){self.tab=1;}
                if ui.button("Add scan").clicked(){self.tab=0;}
                if p::primary(ui,t,"Export").clicked(){self.tab=4;}
            });
            ui.label(p::small(t,"Drag a page onto another to move it. Double-click to edit. This is the export order."));
            let mut area=ScrollArea::vertical().id_salt("pages");
            if self.scroll_to {area=area.vertical_scroll_offset((self.doc.current as f32*111.-ui.available_height()/2.+52.).max(0.));self.scroll_to=false;}
            let mut move_to=None;
            area.show_rows(ui,104.,n,|ui,range| {
                for i in range {
                    let page=&self.doc.pages[i];
                    let (rect,response)=ui.allocate_exact_size(vec2(ui.available_width(),104.),Sense::click_and_drag());
                    let selected=i==self.doc.current;
                    let hover=response.dnd_hover_payload::<usize>().is_some() || response.hovered() || response.has_focus();
                    response.dnd_set_drag_payload(i);
                    response.widget_info(||WidgetInfo::selected(WidgetType::SelectableLabel,true,selected,&page.name));
                    ui.painter().rect(rect,10,if selected {t.hover}else{t.panel},(1.,if selected||hover {t.accent}else{t.line}),StrokeKind::Inside);
                    ui.painter().text(pos2(rect.left()+26.,rect.center().y),Align2::CENTER_CENTER,format!("{:02}",i+1),p::bold(18.),if selected {t.accent}else{t.sub});
                    let thumb=&self.viewer.thumbs[i];
                    viewer::paint(ui,viewer::fit(Rect::from_min_size(rect.min+vec2(49.,8.),vec2(104.,88.)),thumb),thumb);
                    let text=|dy|Rect::from_min_size(rect.min+vec2(168.,dy),vec2(rect.width()-182.,23.));
                    p::text(ui,text(13.),&page.name,p::bold(16.),t.ink,Align::Min);
                    p::text(ui,text(41.),&format!("{} × {} source   /   {}   /   {}°   /   {:+.1}°",page.source.width(),page.source.height(),page.edit.filter.label(),u16::from(page.edit.turns)*90,page.edit.angle),FontId::proportional(14.),t.sub,Align::Min);
                    let detail=if page.stale() {"Review text after edits"}else if !page.text.is_empty(){"Text ready"}else if page.edit.quad==process::FULL{"Full frame"}else{"Perspective corrected"};
                    p::text(ui,text(68.),detail,p::bold(13.),if page.stale(){t.warning}else{t.accent},Align::Min);
                    if let Some(from)=response.dnd_release_payload::<usize>() {move_to=Some((*from,i));}
                    if response.clicked(){self.select(i);}
                    if response.double_clicked(){self.select(i);self.tab=1;}
                }
            });
            if let Some((from,to))=move_to {self.reorder(from,to);}
        });
    }

    fn text_tab(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.header(ui, "Text", true);
        ui.add_enabled_ui(self.task.is_none(),|ui| {
            ui.horizontal_wrapped(|ui| {
                if p::primary(ui,t,"Read page").clicked(){self.request_ocr(ui.ctx(),false);}
                if ui.button("Read all").clicked(){self.request_ocr(ui.ctx(),true);}
                ComboBox::from_id_salt("lang").width(165.).truncate().selected_text(&self.languages[self.language].0).show_ui(ui,|ui| {
                    for (i,(name,tag)) in self.languages.iter().enumerate(){ui.selectable_value(&mut self.language,i,name).on_hover_text(tag);}
                });
                if ui.button("List languages").clicked(){self.run(ui.ctx(),"Checking OCR packs…",|_|native::languages().map(Outcome::Languages));}
            });
            let page=&mut self.doc.pages[self.doc.current];
            if page.stale(){
                ui.horizontal(|ui| {
                    ui.colored_label(t.warning,"This page changed since the text was read.");
                    if ui.button("Mark checked").clicked(){page.text_edit=Some(page.edit);}
                });
            } else {ui.label(p::small(t,"On-device Windows OCR • review or type text here. Text exports separately from scanned pages."));}
            let w=(ui.available_width()-8.)/2.;
            let h=(ui.available_height()-50.).max(130.);
            ui.horizontal_top(|ui| {
                self.viewer.crop=false;
                self.viewer.canvas(ui,t,page,vec2(w,h));
                ScrollArea::vertical().id_salt(("text",self.doc.current)).max_height(h).max_width(w).show(ui,|ui| {
                    let response=ui.add(TextEdit::multiline(&mut page.text).id_salt(("ocr",self.doc.current)).char_limit(131072).desired_width(w-26.).min_size(vec2(w-26.,h-15.)).hint_text("Recognized text will appear here. You can also type or paste notes."));
                    if response.changed(){page.text_edit=Some(page.edit);self.text_dirty=true;}
                });
            });
            ui.horizontal(|ui| {
                ui.label(p::small(t,format!("{} characters",page.text.chars().count())));
                if ui.button("Copy page text").clicked(){ui.ctx().copy_text(page.text.clone());self.shell.notice("Page text copied.");}
                if ui.button("Export text").clicked(){self.options.format=Format::Text;self.tab=4;}
            });
        });
    }

    fn export_tab(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        self.header(ui, "Export", true);
        ScrollArea::vertical().id_salt("export").show(ui,|ui| {
            ui.add_enabled_ui(self.task.is_none(),|ui| {
                p::panel(ui,t,|ui| {
                    ui.horizontal_wrapped(|ui|{
                        for f in Format::ALL {ui.selectable_value(&mut self.options.format,f,f.label());}
                        ui.checkbox(&mut self.only_current,"Current page only");
                    });
                    ui.horizontal(|ui| {
                        ui.label("File name");
                        ui.add(TextEdit::singleline(&mut self.output_name).desired_width(210.).char_limit(96));
                        let suffix=if matches!(self.options.format,Format::Jpeg|Format::Png){"-001."}else{"."};
                        ui.label(p::small(t,format!("{suffix}{}",self.options.format.extension())));
                    });
                    match self.options.format {
                        Format::Pdf=>{
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Paper");
                                for (paper,name) in [(Paper::A4,"A4"),(Paper::Letter,"Letter"),(Paper::Actual,"From pixels")] {ui.selectable_value(&mut self.options.paper,paper,name);}
                                if self.options.paper==Paper::Actual {ui.add(DragValue::new(&mut self.options.dpi).range(72..=600).suffix(" dpi"));}
                            });
                            ui.add(Slider::new(&mut self.options.margin_mm,0..=30).text("Margin").suffix(" mm"));
                            ui.label(p::small(t,"Image-only PDF. Paper orientation follows each page. Export OCR text separately."));
                        }
                        Format::Text=>{
                            let selected=if self.only_current {std::slice::from_ref(&self.doc.pages[self.doc.current])}else{&self.doc.pages[..]};
                            let blank=selected.iter().filter(|p|p.text.trim().is_empty()).count();
                            let stale=selected.iter().filter(|p|p.stale()).count();
                            ui.label(p::small(t,"UTF-8 text in page order with form-feed separators."));
                            if blank+stale>0 {ui.colored_label(t.warning,format!("{blank} blank • {stale} changed since OCR. Check Text before saving."));}
                        }
                        _=>{ui.label(p::small(t,"One image per page, numbered in document order. PNG is lossless; JPEG makes smaller files."));}
                    }
                    if matches!(self.options.format,Format::Pdf|Format::Jpeg) {ui.add(Slider::new(&mut self.options.quality,60..=98).text("JPEG quality"));}
                    let valid=export::validate_name(&self.output_name);
                    if let Err(e)=&valid {ui.colored_label(t.warning,e.to_string());}
                    ui.horizontal_wrapped(|ui| {
                        let count=if self.only_current{1}else{self.doc.pages.len()};
                        ui.add_enabled_ui(valid.is_ok(),|ui| {
                            if p::primary(ui,t,"Choose folder and save…").clicked(){self.save(ui.ctx());}
                        });
                        ui.label(p::small(t,format!("{count} page(s) • existing files never overwritten.")));
                    });
                });
                ui.label(p::section("Page order"));
                ui.horizontal_wrapped(|ui| {
                    for (i,texture) in self.viewer.thumbs.iter().enumerate(){
                        if self.only_current && i!=self.doc.current {continue;}
                        let (rect,response)=ui.allocate_exact_size(vec2(84.,105.),Sense::click());
                        ui.painter().rect_filled(rect,8,t.panel);
                        let frame=Rect::from_min_size(rect.min+vec2(4.,4.),vec2(76.,77.));
                        viewer::paint(ui,viewer::fit(frame,texture),texture);
                        ui.painter().text(rect.center_bottom()-vec2(0.,12.),Align2::CENTER_CENTER,(i+1).to_string(),p::bold(13.),t.accent);
                        if response.on_hover_text("Edit page").clicked(){self.doc.current=i;self.tab=1;}
                    }
                });
            });
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if self.show_issues {
            Window::new("Scanner • Details")
                .open(&mut self.show_issues)
                .default_width(475.)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(&self.message);
                    ScrollArea::vertical().max_height(260.).show(ui, |ui| {
                        for issue in &self.issues {
                            ui.add(Label::new(issue).wrap());
                        }
                    });
                });
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            self.live.stop();
            if self.doc.dirty
                || self.text_dirty
                || self.task.is_some()
                || self.live.reader.is_some()
            {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.confirm = Some(Confirm::Close);
            }
        }
        if self.quitting && self.task.is_none() && self.live.reader.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let Some(action) = self.confirm else {
            return;
        };
        let (title, body, verb) = match action {
            Confirm::Close => (
                "Close Scanner?",
                "Pages and text only live in memory. Unexported work will be lost. A running task stops after the current step; completed files remain.",
                "Close",
            ),
            Confirm::Clear => (
                "Start a new scan?",
                "All pages, edits and OCR text will be cleared from memory. Export first to keep your work.",
                "Start new",
            ),
            Confirm::Remove => (
                "Remove this page?",
                "Its image, edits and text will be removed from this document. Files on disk remain unchanged.",
                "Remove",
            ),
            Confirm::ReplaceText(_) => (
                "Replace existing text?",
                "OCR replaces the current text on successfully read pages, including your manual corrections. Pages that fail are unchanged.",
                "Read again",
            ),
        };
        let mut yes = false;
        if p::dialog(ctx, t, title, |ui| {
            ui.label(body);
            ui.horizontal(|ui| {
                yes = p::primary(ui, t, verb).clicked();
                ui.button("Cancel").clicked() || yes
            })
            .inner
        }) {
            self.confirm = None;
        }
        if !yes {
            return;
        }
        match action {
            Confirm::Close => {
                self.quitting = true;
                self.live.stop();
                if let Some(task) = &self.task {
                    task.control.stop();
                }
                ctx.request_repaint();
            }
            Confirm::Clear => {
                self.live.stop();
                self.viewer = Viewer::default();
                self.doc = Document::default();
                self.tab = 0;
                self.text_dirty = false;
                self.only_current = false;
                self.report("Ready for a new scan", Vec::new());
            }
            Confirm::Remove => {
                drop(self.viewer.thumbs.remove(self.doc.current));
                self.doc.remove();
                self.text_dirty = self.doc.pages.iter().any(|p| !p.text.is_empty());
                if self.doc.pages.is_empty() {
                    self.viewer = Viewer::default();
                    self.tab = 0;
                }
            }
            Confirm::ReplaceText(all) => self.ocr(ctx, all),
        }
    }
}

impl eframe::App for Scanner {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        if self.confirm.is_none() && !self.quitting {
            if self.task.is_none() {
                self.shortcuts(ctx);
            }
            let paths = p::dropped(ctx);
            if !paths.is_empty() {
                self.import(ctx, paths);
            }
        }
        let old = self.tab;
        self.shell.nav(
            ctx,
            &mut self.tab,
            &[
                ("\u{e722}", "Scan"),
                ("\u{e70f}", "Edit"),
                ("\u{e8a5}", "Pages"),
                ("\u{e8d2}", "Text"),
                ("\u{e74e}", "Export"),
            ],
            "Ctrl+O  Import photos\nV  Corners / result\nCtrl+S  Export",
        );
        if self.tab != old {
            self.scroll_to = true;
            self.viewer.reset_zoom();
        }
        if self.tab != 0 || ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.live.stop();
        }
        p::body(self.shell.t).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            if self.doc.pages.is_empty() && self.tab != 0 {
                self.header(ui, "No pages yet", false);
                p::empty(
                    ui,
                    self.shell.t,
                    "\u{e8a5}",
                    "Add a page to get started",
                    "Drop phone photos, choose Import photos or open Scan to use a webcam.",
                );
                if ui.button("Go to Scan").clicked() {
                    self.tab = 0;
                }
                return;
            }
            match self.tab {
                0 => self.capture_tab(ui),
                1 => self.edit_tab(ui),
                2 => self.pages_tab(ui),
                3 => self.text_tab(ui),
                _ => self.export_tab(ui),
            }
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }
}
