use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, RgbImage, imageops};
use scan_core::{
    Latest,
    document::{self, Defaults, Document, Import, Page, Recognized},
    export::{self, Format, Options, Paper},
    native::{self, Camera, Frame},
    process::{self, Edit, Filter, Point},
    worker::Control,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

#[derive(Default)]
pub struct Engine {
    document: Document,
    text_dirty: bool,
    job: Option<Running<Outcome>>,
    devices: Vec<Camera>,
    camera: Option<Running<()>>,
    frames: Arc<Latest<Frame>>,
    displayed: Option<Frame>,
}

struct Running<T> {
    control: Arc<Control>,
    handle: thread::JoinHandle<Result<T>>,
}

impl<T: Send + 'static> Running<T> {
    fn start(work: impl FnOnce(&Control) -> Result<T> + Send + 'static) -> Result<Self> {
        let control = Arc::new(Control::default());
        let ctl = control.clone();
        let handle = thread::Builder::new()
            .name("Scanner work".to_owned())
            .spawn(move || work(&ctl))?;
        Ok(Self { control, handle })
    }

    fn finish(self) -> Result<T> {
        self.handle
            .join()
            .map_err(|_| anyhow::anyhow!("Processing stopped unexpectedly."))?
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop_camera();
        if let Some(job) = self.job.take() {
            job.control.stop();
            let _ = job.finish();
        }
    }
}

enum Outcome {
    Imported(Import),
    Read(Recognized),
    Saved {
        count: usize,
        expected: usize,
        all: bool,
        format: Format,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Command {
    Import {
        paths: Vec<PathBuf>,
        auto: bool,
        filter: usize,
    },
    Cameras,
    Start {
        index: usize,
    },
    Frame,
    Capture {
        auto: bool,
        filter: usize,
    },
    Stop,
    Progress,
    Cancel,
    View,
    Thumbnails,
    Languages,
    Select {
        index: usize,
    },
    Move {
        target: usize,
        from: Option<usize>,
    },
    Remove,
    Clear,
    Adjust {
        #[serde(default)]
        preview: bool,
        quad: [[f32; 2]; 4],
        filter: usize,
        brightness: i16,
        contrast: i16,
        detail: i16,
        angle: f32,
    },
    Rotate {
        clockwise: bool,
    },
    Level,
    Auto,
    Full,
    Reset,
    Undo,
    Text {
        text: String,
    },
    Read {
        all: bool,
        language: String,
        replace: bool,
    },
    Export {
        folder: PathBuf,
        name: String,
        all: bool,
        format: usize,
        paper: usize,
        margin: u32,
        dpi: u32,
        quality: u8,
    },
}

fn encoded(image: &RgbImage, format: ImageFormat) -> Result<String> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format)?;
    Ok(STANDARD.encode(bytes.into_inner()))
}

fn finish_filter(filter: usize) -> Result<Filter> {
    Filter::ALL.get(filter).copied().context("Choose a filter.")
}

fn verify_photo(path: &Path) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(
        crate::store::local(path) && document::FORMATS.contains(&ext.as_str()),
        "Choose a local JPEG, PNG, BMP, WebP, TIFF or HEIF photo."
    );
    let file = File::open(path)?;
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.len() <= 80 << 20,
        "Choose a regular photo file up to 80 MiB."
    );
    let mut header = Vec::new();
    file.take(64).read_to_end(&mut header)?;
    let matches = match ext.as_str() {
        "heic" | "heif" => {
            header.get(4..8) == Some(b"ftyp")
                && header[8..].as_chunks::<4>().0.iter().any(|brand| {
                    matches!(
                        brand,
                        b"heic" | b"heix" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
                    )
                })
        }
        "jfif" => image::guess_format(&header)? == ImageFormat::Jpeg,
        _ => image::guess_format(&header)? == ImageFormat::from_path(path)?,
    };
    ensure!(matches, "The photo format does not match its extension.");
    Ok(())
}

fn proposed(page: &Page, command: Command) -> Result<Edit> {
    let before = page.edit;
    let mut edit = before;
    match command {
        Command::Adjust {
            quad,
            filter,
            brightness,
            contrast,
            detail,
            angle,
            ..
        } => {
            ensure!(
                (-70..=70).contains(&brightness)
                    && (-60..=100).contains(&contrast)
                    && (1..=60).contains(&detail)
                    && (-15.0..=15.).contains(&angle),
                "Check the adjustment ranges."
            );
            edit = Edit {
                quad: quad.map(|[x, y]| Point(x, y)),
                filter: finish_filter(filter)?,
                brightness,
                contrast,
                detail,
                angle,
                ..before
            };
        }
        Command::Rotate { clockwise } => {
            edit.turns = (edit.turns + if clockwise { 1 } else { 3 }) % 4
        }
        Command::Level => edit.angle = process::straighten(&page.source, edit)?,
        Command::Auto => {
            edit.quad = page
                .detected
                .context("No clear edges detected. Set the corners manually.")?
        }
        Command::Full => edit.quad = process::FULL,
        Command::Reset => edit = Edit::default(),
        Command::Undo => edit = *page.undo.back().context("No adjustment to undo.")?,
        _ => bail!("Choose an adjustment."),
    }
    Ok(edit)
}

fn adjust(page: &mut Page, command: Command) -> Result<()> {
    let before = page.edit;
    let undo = matches!(command, Command::Undo);
    let edit = proposed(page, command)?;
    // Reject crossed or degenerate corners without changing the last usable page.
    let thumb = process::render(&page.source, edit, 184)?;
    page.edit = edit;
    page.thumb = thumb;
    page.thumb_edit = edit;
    if undo {
        page.undo.pop_back();
    } else {
        page.record(before);
    }
    Ok(())
}

impl Engine {
    fn stop_camera(&mut self) {
        if let Some(camera) = self.camera.take() {
            camera.control.stop();
            let _ = camera.finish();
        }
        self.displayed = None;
        self.frames.take();
    }

    fn frame(&mut self) -> Result<Value> {
        let camera = self.camera.as_ref().context("Start a camera first.")?;
        if camera.handle.is_finished() {
            let stopped = self.camera.take().context("Camera stopped.")?;
            self.stop_camera();
            stopped.finish()?;
            bail!("The camera stopped.");
        }
        if let Some(frame) = self.frames.take() {
            let image = encoded(&frame.preview, ImageFormat::Jpeg)?;
            self.displayed = Some(frame);
            Ok(json!({"image":image}))
        } else {
            Ok(json!({}))
        }
    }

    fn state(&self) -> Value {
        let pages: Vec<_> = self.document.pages.iter().map(|p| {
            json!({"name":p.name,"width":p.source.width(),"height":p.source.height(),"finish":p.edit.filter.label(),
                "stale":p.stale(),"hasText":!p.text.is_empty()})
        }).collect();
        let page = self.document.pages.get(self.document.current).map(|page| {
            let e = page.edit;
            json!({"quad":e.quad.map(|p| [p.0,p.1]),"turns":e.turns,"angle":e.angle,
                "brightness":e.brightness,"contrast":e.contrast,"detail":e.detail,
                "filter":Filter::ALL.iter().position(|f| *f==e.filter),"text":page.text,
                "detected":page.detected.is_some(),"autoQuad":page.detected.map(|q|q.map(|p|[p.0,p.1])),
                "undo":!page.undo.is_empty()})
        });
        json!({"pages":pages,"index":self.document.current,"page":page,"dirty":self.document.dirty||self.text_dirty})
    }

    fn view(&self) -> Result<Value> {
        let mut result = json!({"state":self.state()});
        if let Some(page) = self.document.pages.get(self.document.current) {
            let (w, h) = process::fit(page.source.width(), page.source.height(), 1280);
            result["source"] = json!(encoded(
                &imageops::thumbnail(&*page.source, w, h),
                ImageFormat::Jpeg
            )?);
            let image = process::render(&page.source, page.edit, 1440)?;
            result["result"] = json!(encoded(&image, ImageFormat::Png)?);
        }
        Ok(result)
    }

    fn begin(
        &mut self,
        work: impl FnOnce(&Control) -> Result<Outcome> + Send + 'static,
    ) -> Result<Value> {
        self.job = Some(Running::start(work)?);
        Ok(json!({"busy":true}))
    }

    fn progress(&mut self) -> Result<Value> {
        let job = self.job.as_ref().context("No active task.")?;
        if !job.handle.is_finished() {
            return Ok(json!({"busy":true,"message":job.control.status.take()}));
        }
        self.complete_job()
    }

    fn complete_job(&mut self) -> Result<Value> {
        let job = self.job.take().context("No active task.")?;
        let cancelled = job.control.cancelled();
        let outcome = match job.finish() {
            Ok(result) => result,
            Err(error) => {
                return Ok(json!({
                    "busy":false, "cancelled":cancelled, "failed":true,
                    "message":format!("{error:#}"), "issues":[]
                }));
            }
        };
        let (message, issues) = match outcome {
            Outcome::Imported(import) => {
                if cancelled || !import.issues.is_empty() {
                    return Ok(json!({
                        "busy":false, "cancelled":cancelled, "failed":!import.issues.is_empty(),
                        "message":"No photos were added. The current scan is unchanged.",
                        "issues":import.issues
                    }));
                }
                let count = import.pages.len();
                self.document.add(import.pages)?;
                (
                    format!("Added {count} page(s). Check corners before exporting."),
                    import.issues,
                )
            }
            Outcome::Read(recognized) => {
                if cancelled {
                    return Ok(json!({
                        "busy":false,"cancelled":true,"failed":false,
                        "message":"Existing page text was kept.", "issues":recognized.issues
                    }));
                }
                let count = recognized.text.len();
                for (i, text) in recognized.text {
                    let page = &mut self.document.pages[i];
                    page.text = text;
                    page.text_edit = Some(page.edit);
                }
                self.text_dirty |= count > 0;
                (
                    format!("Read {count} page(s). Check recognized text."),
                    recognized.issues,
                )
            }
            Outcome::Saved {
                count,
                expected,
                all,
                format,
            } => {
                if all && count == expected {
                    if format == Format::Text {
                        self.text_dirty = false;
                    } else {
                        self.document.dirty = false;
                    }
                }
                (
                    format!("Saved {count} of {expected} {} file(s).", format.label()),
                    Vec::new(),
                )
            }
        };
        Ok(
            json!({"busy":false,"cancelled":cancelled,"failed":false,"message":message,"issues":issues}),
        )
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let command: Command = serde_json::from_value(request.clone())?;
        if let Command::Stop = command {
            self.stop_camera();
            return Ok(json!(true));
        }
        if self.job.is_some() {
            return match command {
                Command::Progress => self.progress(),
                Command::Cancel => {
                    if let Some(job) = &self.job {
                        job.control.stop();
                    }
                    Ok(json!(true))
                }
                _ => bail!("Wait for the current task or cancel it first."),
            };
        }
        if self.camera.is_some() {
            ensure!(
                matches!(command, Command::Frame | Command::Capture { .. }),
                "Stop the camera first."
            );
        }
        let index = self.document.current;
        let count = self.document.pages.len();
        match command {
            Command::Import {
                paths,
                auto,
                filter,
            } => {
                let budget = self.document.budget();
                ensure!(
                    (1..=budget.0).contains(&paths.len()),
                    "Choose one photo per page. This scan has room for {} more pages.",
                    budget.0
                );
                let defaults = Defaults {
                    auto,
                    filter: finish_filter(filter)?,
                };
                return self.begin(move |ctl| {
                    for path in &paths {
                        ensure!(!ctl.cancelled(), "Import cancelled. No photos were added.");
                        verify_photo(path)
                            .with_context(|| format!("Cannot import {}", path.display()))?;
                    }
                    Ok(Outcome::Imported(document::import(
                        paths, defaults, budget, ctl,
                    )))
                });
            }
            Command::Cameras => {
                self.devices = native::cameras(&Control::default())?;
                return Ok(json!(
                    self.devices
                        .iter()
                        .map(|camera| &camera.name)
                        .collect::<Vec<_>>()
                ));
            }
            Command::Start { index } => {
                ensure!(
                    count < document::PAGE_LIMIT,
                    "Free up space before capturing another page."
                );
                let device = self.devices.get(index).context("Choose a camera.")?.clone();
                let frames = self.frames.clone();
                self.camera = Some(Running::start(move |ctl| {
                    native::stream(device, frames, ctl)
                })?);
                return Ok(json!(true));
            }
            Command::Frame => return self.frame(),
            Command::Capture { auto, filter } => {
                let frame = self.displayed.as_ref().context("Wait for a live frame.")?;
                ensure!(
                    frame.when.elapsed() < Duration::from_secs(2),
                    "Wait for a fresh frame."
                );
                let image = frame.image.clone();
                self.stop_camera();
                let page = Page::new(
                    format!("Camera {}", count + 1),
                    image,
                    Defaults {
                        auto,
                        filter: finish_filter(filter)?,
                    },
                )?;
                self.document.add(vec![page])?;
            }
            Command::View => {}
            Command::Thumbnails => {
                let images = self
                    .document
                    .pages
                    .iter()
                    .map(|p| encoded(&p.thumb, ImageFormat::Jpeg))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(json!(images));
            }
            Command::Languages => return Ok(json!(native::languages()?)),
            Command::Select { index } => {
                ensure!(index < count, "Choose a page.");
                self.document.current = index;
            }
            Command::Move { target, from } => {
                let index = from.unwrap_or(index);
                ensure!(
                    index < count && target < count,
                    "Choose an existing page position."
                );
                self.document.move_page(index, target);
                self.text_dirty |=
                    index != target && self.document.pages.iter().any(|p| !p.text.is_empty());
            }
            Command::Remove => {
                self.document.remove();
                self.text_dirty = self.document.pages.iter().any(|p| !p.text.is_empty());
            }
            Command::Clear => {
                self.document = Document::default();
                self.text_dirty = false;
            }
            Command::Text { text } => {
                ensure!(text.len() <= 512 * 1024, "Keep page text within 512 KiB.");
                let page = self
                    .document
                    .pages
                    .get_mut(index)
                    .context("Choose a page.")?;
                self.text_dirty |= page.text != text;
                page.text = text;
                page.text_edit = Some(page.edit);
                return Ok(self.state());
            }
            Command::Read {
                all,
                language,
                replace,
            } => {
                ensure!(count > 0, "Add a page first.");
                let pages: Vec<_> = self
                    .document
                    .pages
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| all || *i == index)
                    .map(|(i, p)| (i, p.snapshot()))
                    .collect();
                ensure!(
                    replace || pages.iter().all(|(_, p)| p.text.is_empty()),
                    "Confirm replacement of existing text."
                );
                return self.begin(move |ctl| {
                    Ok(Outcome::Read(document::read_text(pages, ctl, |image| {
                        native::recognize(image, &language, ctl)
                    })))
                });
            }
            Command::Export {
                folder,
                name,
                all,
                format,
                paper,
                margin,
                dpi,
                quality,
            } => {
                ensure!(count > 0, "Add a page first.");
                ensure!(
                    crate::store::local(&folder) && folder.is_dir(),
                    "Choose an existing local folder."
                );
                ensure!(
                    margin <= 30 && (72..=600).contains(&dpi) && (60..=98).contains(&quality),
                    "Check print dimensions and quality."
                );
                let format = *Format::ALL.get(format).context("Choose a format.")?;
                let paper = *[Paper::A4, Paper::Letter, Paper::Actual]
                    .get(paper)
                    .context("Choose a paper size.")?;
                let options = Options {
                    format,
                    paper,
                    margin_mm: margin,
                    quality,
                    dpi,
                };
                let all = all || count == 1;
                let pages: Vec<_> = self
                    .document
                    .pages
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| all || *i == index)
                    .map(|(_, p)| p.snapshot())
                    .collect();
                let expected = export::targets(&folder, &name, format, pages.len())?.len();
                return self.begin(move |ctl| {
                    let count = export::write(&pages, &folder, &name, options, ctl)?;
                    Ok(Outcome::Saved {
                        count,
                        expected,
                        all,
                        format,
                    })
                });
            }
            Command::Progress | Command::Cancel | Command::Stop => bail!("No active task."),
            cmd @ Command::Adjust { preview: true, .. } => {
                let page = self.document.pages.get(index).context("Choose a page.")?;
                let image = process::render(&page.source, proposed(page, cmd)?, 1440)?;
                return Ok(json!(encoded(&image, ImageFormat::Png)?));
            }
            _ => {
                let page = self
                    .document
                    .pages
                    .get_mut(index)
                    .context("Choose a page.")?;
                adjust(page, command)?;
                self.document.dirty = true;
            }
        }
        self.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn sheet() -> Result<Page> {
        let image = RgbImage::from_fn(128, 96, |x, y| Rgb([x as u8, y as u8, 150]));
        Page::new(
            "Sheet".into(),
            Arc::new(image),
            Defaults {
                auto: false,
                filter: Filter::Color,
            },
        )
    }

    fn scanner() -> Result<Engine> {
        let mut engine = Engine::default();
        engine.document.add(vec![sheet()?])?;
        Ok(engine)
    }

    #[test]
    fn perspective_adjustment_invalidates_text_until_undo() -> Result<()> {
        let mut scanner = scanner()?;
        scanner.handle(&json!({"op":"text","text":"Synthetic text"}))?;
        let result = scanner.handle(
            &json!({"op":"adjust","quad":[[0.1,0.1],[0.8,0.05],[0.9,0.8],[0.2,0.9]],
            "filter":1,"brightness":0,"contrast":0,"angle":0,"detail":14}),
        )?;
        assert_eq!(result["state"]["pages"][0]["stale"], true);
        let image = image::load_from_memory(&STANDARD.decode(result["result"].as_str().unwrap())?)?
            .into_rgb8();
        assert!(image.width() < 128 && image.pixels().all(|p| p[0] == p[2]));
        let restored = scanner.handle(&json!({"op":"undo"}))?;
        assert_eq!(restored["state"]["pages"][0]["stale"], false);
        assert_eq!(restored["state"]["page"]["text"], "Synthetic text");
        Ok(())
    }

    #[test]
    fn bad_crops_and_unconfirmed_ocr_leave_page_intact() -> Result<()> {
        let mut scanner = scanner()?;
        scanner.handle(&json!({"op":"text","text":"Hand-corrected"}))?;
        assert!(
            scanner
                .handle(&json!({"op":"read","language":"","all":true,"replace":false}))
                .is_err()
        );
        assert!(
            scanner
                .handle(
                    &json!({"op":"adjust","quad":[[0,0],[1,1],[1,0],[0,1]],"filter":2,
            "brightness":0,"contrast":0,"angle":0,"detail":14})
                )
                .is_err()
        );
        assert_eq!(scanner.document.pages[0].edit, Edit::default());
        assert_eq!(scanner.document.pages[0].text, "Hand-corrected");
        assert!(scanner.job.is_none());
        Ok(())
    }

    #[test]
    fn capture_requires_a_recent_displayed_frame_and_stops_stream() -> Result<()> {
        let mut scanner = Engine::default();
        let capture = json!({"op":"capture","auto":false,"filter":0});
        assert!(scanner.handle(&capture).is_err());
        scanner.displayed = Some(Frame {
            image: Arc::new(RgbImage::new(64, 64)),
            preview: RgbImage::new(32, 32),
            when: std::time::Instant::now(),
        });
        scanner.handle(&capture)?;
        assert!(scanner.displayed.is_none());
        assert_eq!(scanner.document.pages.len(), 1);
        Ok(())
    }

    #[test]
    fn stopped_export_keeps_unsaved_scan_and_releases_worker() -> Result<()> {
        let mut scanner = scanner()?;
        scanner.begin(|_| bail!("Stopped before publishing"))?;
        scanner.handle(&json!({"op":"cancel"}))?;
        let response = scanner.complete_job()?;
        assert_eq!(response["busy"], false);
        assert_eq!(response["cancelled"], true);
        assert_eq!(response["failed"], true);
        assert_eq!(response["message"], "Stopped before publishing");
        let view = scanner.handle(&json!({"op":"view"}))?;
        assert_eq!(view["state"]["dirty"], true);
        assert_eq!(view["state"]["pages"].as_array().unwrap().len(), 1);
        Ok(())
    }

    #[test]
    fn incomplete_import_and_cancelled_recognition_leave_drafts_intact() -> Result<()> {
        let mut engine = scanner()?;
        engine.handle(&json!({"op":"text","text":"Keep this correction"}))?;
        for cancelled in [false, true] {
            let pages = vec![sheet()?];
            engine.begin(move |_| {
                Ok(Outcome::Imported(Import {
                    pages,
                    issues: if cancelled {
                        vec![]
                    } else {
                        vec!["Bad second photo".into()]
                    },
                }))
            })?;
            if cancelled {
                engine.handle(&json!({"op":"cancel"}))?;
            }
            let result = engine.complete_job()?;
            assert_eq!(result["failed"], !cancelled);
            assert_eq!(result["cancelled"], cancelled);
            assert_eq!(engine.document.pages.len(), 1);
        }
        engine.begin(|_| {
            Ok(Outcome::Read(Recognized {
                text: vec![(0, "Partial OCR".into())],
                issues: vec![],
            }))
        })?;
        engine.handle(&json!({"op":"cancel"}))?;
        engine.complete_job()?;
        assert_eq!(engine.document.pages[0].text, "Keep this correction");
        Ok(())
    }

    #[test]
    fn proof_is_not_an_edit_and_dragging_keeps_text_with_its_page() -> Result<()> {
        let mut engine = scanner()?;
        engine.handle(&json!({"op":"text","text":"First page"}))?;
        let proof = engine.handle(&json!({
            "op":"adjust","preview":true,"quad":[[0,0],[0.5,0],[0.5,1],[0,1]],
            "filter":1,"brightness":0,"contrast":0,"angle":0,"detail":14
        }))?;
        let bytes = STANDARD.decode(proof.as_str().unwrap())?;
        assert!(image::load_from_memory(&bytes)?.width() < 128);
        assert_eq!(engine.document.pages[0].edit, Edit::default());
        assert!(engine.document.pages[0].undo.is_empty());
        engine.document.add(vec![sheet()?])?;
        let view = engine.handle(&json!({"op":"move","from":0,"target":1}))?;
        assert_eq!(view["state"]["page"]["text"], "First page");
        assert_eq!(view["state"]["pages"][1]["stale"], false);
        Ok(())
    }
}
