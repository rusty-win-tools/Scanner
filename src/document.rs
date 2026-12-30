use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage, imageops};
use std::{
    collections::VecDeque,
    fs::File,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    native,
    process::{self, Edit, Filter, LONG_EDGE, Quad},
    worker::Control,
};

pub const FORMATS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "webp", "bmp", "tif", "tiff", "heif", "heic",
];
pub const PAGE_LIMIT: usize = 48;
pub const PIXEL_LIMIT: usize = 120_000_000;
const FILE_LIMIT: u64 = 80 << 20;

#[derive(Clone, Copy)]
pub struct Defaults {
    pub auto: bool,
    pub filter: Filter,
}

pub struct Page {
    pub name: String,
    pub source: Arc<RgbImage>,
    pub detected: Option<Quad>,
    pub edit: Edit,
    pub undo: VecDeque<Edit>,
    pub thumb: RgbImage,
    pub thumb_edit: Edit,
    pub text: String,
    pub text_edit: Option<Edit>,
}

impl Page {
    pub fn new(name: String, image: Arc<RgbImage>, defaults: Defaults) -> Result<Self> {
        ensure!(
            image.width().min(image.height()) >= 32,
            "Image is too small (minimum 32 × 32)"
        );
        let source = if image.width().max(image.height()) > LONG_EDGE {
            let (w, h) = process::fit(image.width(), image.height(), LONG_EDGE);
            Arc::new(imageops::thumbnail(&*image, w, h))
        } else {
            image
        };
        ensure!(
            source.width().min(source.height()) >= 32,
            "Image is too narrow for scanning"
        );
        let detected = process::detect(&source);
        let mut edit = Edit {
            filter: defaults.filter,
            ..Edit::default()
        };
        if defaults.auto
            && let Some(quad) = detected
        {
            edit.quad = quad;
        }
        let thumb = process::render(&source, edit, 184)?;
        Ok(Self {
            name,
            source,
            detected,
            edit,
            undo: VecDeque::new(),
            thumb,
            thumb_edit: edit,
            text: String::new(),
            text_edit: None,
        })
    }
    pub fn pixels(&self) -> usize {
        self.source.as_raw().len() / 3
    }
    pub fn record(&mut self, before: Edit) {
        if self.edit == before {
            return;
        }
        if self.undo.len() == 64 {
            self.undo.pop_front();
        }
        self.undo.push_back(before);
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            source: self.source.clone(),
            edit: self.edit,
            text: self.text.clone(),
        }
    }
    pub fn stale(&self) -> bool {
        !self.text.is_empty() && self.text_edit != Some(self.edit)
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub source: Arc<RgbImage>,
    pub edit: Edit,
    pub text: String,
}

impl Snapshot {
    pub fn render(&self) -> Result<RgbImage> {
        process::render(&self.source, self.edit, LONG_EDGE)
    }
}

pub struct Recognized {
    pub text: Vec<(usize, String)>,
    pub issues: Vec<String>,
}

pub fn read_text(
    pages: Vec<(usize, Snapshot)>,
    ctl: &Control,
    mut recognize: impl FnMut(&RgbImage) -> Result<String>,
) -> Recognized {
    let mut result = Recognized {
        text: Vec::new(),
        issues: Vec::new(),
    };
    for (i, page) in pages {
        if ctl.cancelled() {
            break;
        }
        ctl.post(format!("Reading text  •  page {}", i + 1));
        match page.render().and_then(|image| recognize(&image)) {
            Ok(text) => result.text.push((i, text)),
            Err(_) if ctl.cancelled() => break,
            Err(e) => result.issues.push(format!("Page {} • {e:#}", i + 1)),
        }
    }
    result
}

#[derive(Default)]
pub struct Document {
    pub pages: Vec<Page>,
    pub current: usize,
    pub dirty: bool,
}

impl Document {
    pub fn budget(&self) -> (usize, usize) {
        (
            PAGE_LIMIT - self.pages.len(),
            PIXEL_LIMIT - self.pages.iter().map(Page::pixels).sum::<usize>(),
        )
    }
    pub fn add(&mut self, pages: Vec<Page>) -> Result<()> {
        let (free, pixels) = self.budget();
        ensure!(
            pages.len() <= free && pages.iter().map(Page::pixels).sum::<usize>() <= pixels,
            "Document is full. Export this batch and start a new scan."
        );
        if !pages.is_empty() {
            self.current = self.pages.len();
            self.pages.extend(pages);
            self.dirty = true;
        }
        Ok(())
    }
    pub fn move_page(&mut self, from: usize, to: usize) {
        if from != to && from < self.pages.len() && to < self.pages.len() {
            let page = self.pages.remove(from);
            self.pages.insert(to, page);
            self.current = to;
            self.dirty = true;
        }
    }
    pub fn remove(&mut self) {
        if !self.pages.is_empty() {
            self.pages.remove(self.current);
            self.current = self.current.min(self.pages.len().saturating_sub(1));
            self.dirty = !self.pages.is_empty();
        }
    }
}

fn decode(path: &Path, ctl: &Control) -> Result<RgbImage> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "Choose a photo, not a folder");
    ensure!(metadata.len() <= FILE_LIMIT, "File exceeds 80 MiB");
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= FILE_LIMIT, "File grew while reading");
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "heic" | "heif") {
        return native::heif(&bytes, ctl)
            .context("HEIF needs a compatible Windows image codec. Try a JPEG copy.");
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 << 20);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .context("Unsupported or damaged image")?;
    let (w, h) = decoder.dimensions();
    ensure!(
        w.min(h) >= 32
            && u64::from(w) * u64::from(h) <= 52_000_000
            && decoder.total_bytes() <= 256 << 20,
        "Outside the 32 px to 52 MP / 256 MiB decoder limits"
    );
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    if w.max(h) > LONG_EDGE {
        image = image.thumbnail(LONG_EDGE, LONG_EDGE);
    }
    if image.color().has_alpha() {
        let mut result = RgbImage::from_pixel(image.width(), image.height(), image::Rgb([255; 3]));
        for (p, src) in result.pixels_mut().zip(image.into_rgba8().pixels()) {
            let alpha = u16::from(src[3]);
            p.0 = std::array::from_fn(|i| (255 - (255 - u16::from(src[i])) * alpha / 255) as u8);
        }
        Ok(result)
    } else {
        Ok(image.into_rgb8())
    }
}

pub struct Import {
    pub pages: Vec<Page>,
    pub issues: Vec<String>,
}

pub fn import(
    paths: Vec<PathBuf>,
    defaults: Defaults,
    budget: (usize, usize),
    ctl: &Control,
) -> Import {
    let mut out = Import {
        pages: Vec::new(),
        issues: Vec::new(),
    };
    let (free, mut pixels) = budget;
    let total = paths.len();
    for (i, path) in paths.into_iter().enumerate() {
        if ctl.cancelled() {
            break;
        }
        if out.pages.len() >= free || i >= 200 {
            out.issues.push(format!(
                "Stopped before image {}. Document or 200-file import limit reached.",
                i + 1
            ));
            break;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        ctl.post(format!("Reading {} of {total}  •  {name}", i + 1));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let image = decode(&path, ctl)?;
            Page::new(name, Arc::new(image), defaults)
        }))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("Image decoder failed")));
        match result {
            Ok(page) if page.pixels() <= pixels => {
                pixels -= page.pixels();
                out.pages.push(page);
            }
            Ok(_) => {
                out.issues.push(format!(
                    "Stopped at {}. The 120 MP working limit was reached.",
                    path.display()
                ));
                break;
            }
            Err(error) => out.issues.push(format!("{} • {error:#}", path.display())),
        }
    }
    out
}
