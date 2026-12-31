use anyhow::{Context, Result, ensure};
use image::{
    ImageEncoder, RgbImage,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

use crate::{document::Snapshot, worker::Control};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Jpeg,
    Png,
    Text,
}

impl Format {
    pub const ALL: [Self; 4] = [Self::Pdf, Self::Jpeg, Self::Png, Self::Text];
    pub fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Text => "Text",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Text => "txt",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Paper {
    A4,
    Letter,
    Actual,
}

#[derive(Clone, Copy)]
pub struct Options {
    pub format: Format,
    pub paper: Paper,
    pub margin_mm: u32,
    pub quality: u8,
    pub dpi: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            format: Format::Pdf,
            paper: Paper::A4,
            margin_mm: 6,
            quality: 90,
            dpi: 300,
        }
    }
}

fn jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(img)?;
    Ok(bytes)
}

fn dimensions(w: f32, h: f32, options: Options) -> (f32, f32, f32) {
    let margin = options.margin_mm.min(30) as f32 * 72. / 25.4;
    let (a, b) = match options.paper {
        Paper::A4 => (595.28, 841.89),
        Paper::Letter => (612., 792.),
        Paper::Actual => {
            let scale = 72. / options.dpi.clamp(72, 600) as f32;
            return (w * scale + 2. * margin, h * scale + 2. * margin, scale);
        }
    };
    let (page_w, page_h) = if w > h { (b, a) } else { (a, b) };
    (
        page_w,
        page_h,
        ((page_w - 2. * margin) / w).min((page_h - 2. * margin) / h),
    )
}

pub fn pdf(pages: &[Snapshot], options: Options, ctl: &Control) -> Result<Vec<u8>> {
    ensure!(!pages.is_empty(), "Document has no pages");
    let mut pdf = Pdf::new();
    let root = Ref::new(1);
    let tree = Ref::new(2);
    let refs: Vec<_> = (0..pages.len())
        .map(|i| Ref::new(3 + i as i32 * 3))
        .collect();
    pdf.catalog(root).pages(tree);
    pdf.pages(tree)
        .kids(refs.iter().copied())
        .count(pages.len() as i32);
    let mut encoded = 0;
    for (i, snapshot) in pages.iter().enumerate() {
        ensure!(!ctl.cancelled(), "Cancelled before saving PDF");
        ctl.post(format!(
            "Building PDF  •  page {} of {}",
            i + 1,
            pages.len()
        ));
        let img = snapshot
            .render()
            .with_context(|| format!("Page {}", i + 1))?;
        let data = jpeg(&img, options.quality)?;
        encoded += data.len();
        ensure!(
            encoded <= 128 << 20,
            "PDF exceeds 128 MiB. Lower JPEG quality or export a shorter batch."
        );
        let image = Ref::new(4 + i as i32 * 3);
        let content = Ref::new(5 + i as i32 * 3);
        let name = Name(b"Scan");
        let (w, h) = (img.width() as f32, img.height() as f32);
        let (pw, ph, scale) = dimensions(w, h, options);
        let mut page = pdf.page(refs[i]);
        page.parent(tree);
        page.media_box(Rect::new(0., 0., pw, ph));
        page.contents(content);
        page.resources().x_objects().pair(name, image);
        page.finish();
        let mut xobject = pdf.image_xobject(image, &data);
        xobject.width(img.width() as i32);
        xobject.height(img.height() as i32);
        xobject.filter(Filter::DctDecode);
        xobject.color_space().device_rgb();
        xobject.bits_per_component(8);
        xobject.finish();
        let mut commands = Content::new();
        commands.save_state();
        commands.transform([
            w * scale,
            0.,
            0.,
            h * scale,
            (pw - w * scale) * 0.5,
            (ph - h * scale) * 0.5,
        ]);
        commands.x_object(name);
        commands.restore_state();
        pdf.stream(content, &commands.finish());
    }
    Ok(pdf.finish())
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty()
            && name.len() <= 96
            && !name.ends_with(['.', ' '])
            && !name
                .chars()
                .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)),
        "Use a simple name up to 96 bytes, without path separators or trailing dots/spaces."
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    ensure!(
        !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !["COM", "LPT"].iter().any(|s| stem
                .strip_prefix(s)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())),
        "Choose a name that is not reserved by Windows."
    );
    Ok(())
}

fn publish(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = NamedTempFile::new_in(path.parent().context("No output folder")?)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)
        .map_err(|e| e.error)
        .with_context(|| {
            format!(
                "Cannot create {}. Choose another name or folder.",
                path.display()
            )
        })?;
    Ok(())
}

pub fn targets(dir: &Path, base: &str, format: Format, count: usize) -> Result<Vec<PathBuf>> {
    validate_name(base)?;
    ensure!(count > 0, "No pages to export");
    let ext = format.extension();
    let paths = if matches!(format, Format::Pdf | Format::Text) {
        vec![dir.join(format!("{base}.{ext}"))]
    } else {
        (1..=count)
            .map(|i| dir.join(format!("{base}-{i:03}.{ext}")))
            .collect()
    };
    Ok(paths)
}

pub fn write(
    pages: &[Snapshot],
    dir: &Path,
    base: &str,
    options: Options,
    ctl: &Control,
) -> Result<usize> {
    let paths = targets(dir, base, options.format, pages.len())?;
    for path in &paths {
        ensure!(
            !path.try_exists()?,
            "{} already exists. Use a different name or folder.",
            path.display()
        );
    }
    ensure!(!ctl.cancelled(), "Cancelled before writing");
    match options.format {
        Format::Pdf => {
            let data = pdf(pages, options, ctl)?;
            ensure!(!ctl.cancelled(), "Cancelled before writing PDF");
            publish(&paths[0], &data)?;
        }
        Format::Text => {
            ensure!(
                pages.iter().any(|p| !p.text.trim().is_empty()),
                "Run OCR or enter text on the Text page first."
            );
            let text = pages
                .iter()
                .map(|page| page.text.as_str())
                .collect::<Vec<_>>()
                .join("\r\n\u{c}\r\n");
            publish(&paths[0], text.as_bytes())?;
        }
        Format::Jpeg | Format::Png => {
            for (i, (page, path)) in pages.iter().zip(&paths).enumerate() {
                if ctl.cancelled() {
                    return Ok(i);
                }
                ctl.post(format!("Writing image {} of {}", i + 1, pages.len()));
                let result = || -> Result<()> {
                    let img = page.render()?;
                    let mut bytes = Vec::new();
                    if options.format == Format::Png {
                        PngEncoder::new(&mut bytes).write_image(
                            img.as_raw(),
                            img.width(),
                            img.height(),
                            image::ExtendedColorType::Rgb8,
                        )?;
                    } else {
                        bytes = jpeg(&img, options.quality)?;
                    }
                    publish(path, &bytes)
                };
                result().with_context(|| {
                    format!(
                        "Stopped after {i} of {} images; completed images remain in the folder",
                        pages.len()
                    )
                })?;
            }
        }
    }
    Ok(paths.len())
}
