use super::*;
use image::{Rgb, RgbImage};
use process::{FULL, Point};
use std::fs;

fn ctl() -> Control {
    Control::new(&Context::default())
}
fn settings() -> Defaults {
    Defaults {
        auto: false,
        filter: Filter::Color,
    }
}

fn page(name: &str, color: [u8; 3]) -> Page {
    let image = RgbImage::from_pixel(96, 64, Rgb(color));
    Page::new(name.into(), Arc::new(image), settings()).unwrap()
}

#[test]
fn recognition_uses_corrected_pixels_and_keeps_partial_results() {
    let mut rotated = page("sideways", [0, 40, 90]);
    rotated.edit.turns = 1;
    rotated.edit.filter = Filter::Gray;
    let other = page("empty", [255; 3]);
    let batch = vec![(3, other.snapshot()), (7, rotated.snapshot())];
    let result = document::read_text(batch.clone(), &ctl(), |image| {
        if image.width() > image.height() {
            anyhow::bail!("No text");
        }
        assert_eq!(image.dimensions(), (64, 96));
        let px = image.get_pixel(0, 0);
        assert_eq!(px[0], px[2]);
        Ok("Page text".into())
    });
    assert_eq!(result.text, [(7, "Page text".to_string())]);
    assert_eq!(result.issues, ["Page 4 • No text"]);
    let control = ctl();
    let result = document::read_text(batch, &control, |_| {
        control.stop();
        Ok("Read before cancellation".into())
    });
    assert_eq!(result.text.len(), 1);
    assert_eq!(result.text[0].0, 3);
    assert!(result.issues.is_empty());
}

#[test]
fn finds_trapezoid_and_rectifies_perspective() {
    let source = RgbImage::from_fn(401, 301, |x, y| {
        let inset = 90. - (y as f32 - 30.) / 4.;
        let inside = (30..=270).contains(&y) && x as f32 >= inset && x as f32 <= 400. - inset;
        if inside {
            Rgb([230, 240, 250])
        } else {
            Rgb([26, 32, 42])
        }
    });
    let q = process::detect(&source).expect("visible page");
    let expected = [
        Point(0.225, 0.1),
        Point(0.775, 0.1),
        Point(0.925, 0.9),
        Point(0.075, 0.9),
    ];
    for (a, b) in q.iter().zip(expected) {
        assert!(
            (a.0 - b.0).abs() < 0.02 && (a.1 - b.1).abs() < 0.02,
            "{q:?}"
        );
    }
    let gradient = RgbImage::from_fn(401, 301, |x, y| Rgb([(x / 2) as u8, (y / 2) as u8, 55]));
    let result = process::render(
        &gradient,
        Edit {
            quad: expected,
            ..Edit::default()
        },
        600,
    )
    .unwrap();
    assert_eq!(result.get_pixel(0, 0).0, [45, 15, 55]);
    assert_eq!(
        result.get_pixel(result.width() - 1, result.height() - 1).0,
        [185, 135, 55]
    );
    let center = result.get_pixel(result.width() / 2, result.height() / 2);
    assert_eq!(center[0], 100);
    assert!(
        (60..=64).contains(&center[1]),
        "Projective center must differ from bilinear interpolation"
    );
    assert!(process::detect(&RgbImage::new(180, 100)).is_none());
    let mut crossed = FULL;
    crossed.swap(1, 2);
    assert!(
        process::render(
            &source,
            Edit {
                quad: crossed,
                ..Edit::default()
            },
            640
        )
        .is_err()
    );
    crossed[0] = Point(f32::NAN, 0.);
    assert!(!process::valid(crossed));
}

#[test]
fn filters_and_deskew_correct_uneven_slanted_text() {
    let source = RgbImage::from_fn(320, 220, |x, y| {
        let line = y as i32 - (x as f32 * 0.07).round() as i32;
        if x > 22 && x < 300 && x % 41 < 32 && line > 10 && line % 19 < 3 {
            Rgb([15, 20, 30])
        } else {
            Rgb([150 + (x / 5) as u8, 175 + (x / 8) as u8, 180])
        }
    });
    let angle = process::straighten(&source, Edit::default()).unwrap();
    assert!((angle + 4.).abs() < 0.6, "{angle}");
    let corrected = process::render(
        &source,
        Edit {
            angle,
            turns: 1,
            filter: Filter::Mono,
            ..Edit::default()
        },
        640,
    )
    .unwrap();
    assert_eq!(corrected.dimensions(), (220, 320));
    assert!(corrected.pixels().all(|p| p.0 == [0; 3] || p.0 == [255; 3]));
    assert!(corrected.pixels().filter(|p| p[0] == 0).count() > 2000);
    let gray = process::render(
        &source,
        Edit {
            filter: Filter::Gray,
            ..Edit::default()
        },
        640,
    )
    .unwrap();
    let doc = process::render(
        &source,
        Edit {
            filter: Filter::Paper,
            ..Edit::default()
        },
        640,
    )
    .unwrap();
    assert_eq!(gray.get_pixel(0, 0)[0], gray.get_pixel(0, 0)[2]);
    assert!(doc.get_pixel(0, 0)[0] > gray.get_pixel(0, 0)[0]);
    assert!(process::straighten(&RgbImage::new(300, 100), Edit::default()).is_err());
}

#[test]
fn import_skips_corruption_and_obeys_cancellation_and_budget() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let good = dir.path().join("phone.png");
    let bad = dir.path().join("broken.jpg");
    RgbImage::new(128, 90).save(&good).unwrap();
    fs::write(&bad, b"invalid data").unwrap();
    let paths = vec![bad, good.clone()];
    let import = document::import(paths.clone(), settings(), (5, 50_000), &ctl());
    assert_eq!(import.pages.len(), 1);
    assert_eq!(import.issues.len(), 1);
    let control = ctl();
    control.stop();
    assert!(
        document::import(paths, settings(), (5, 50_000), &control)
            .pages
            .is_empty()
    );
    let limited = document::import(vec![good], settings(), (2, 5000), &ctl());
    assert!(limited.pages.is_empty() && limited.issues[0].contains("120 MP"));
}

#[test]
fn reordering_and_edit_history_keep_recognized_text_with_its_page() {
    let mut doc = Document::default();
    let mut second = page("second", [16, 16, 16]);
    second.text = "Invoice".into();
    second.text_edit = Some(second.edit);
    let original = second.edit;
    second.edit.turns = 3;
    second.record(original);
    assert!(second.stale());
    second.edit = second.undo.pop_back().unwrap();
    assert!(!second.stale());
    doc.add(vec![page("first", [233, 234, 235]), second])
        .unwrap();
    doc.move_page(1, 0);
    assert_eq!(doc.pages[0].text, "Invoice");
    doc.remove();
    assert_eq!(doc.pages[doc.current].name, "first");
}

#[test]
fn writes_real_ordered_pdf_images_and_unicode_text_without_clobbering() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let mut first = page("blue", [12, 22, 230]);
    let mut second = page("red", [230, 22, 12]);
    first.text = "Début".into();
    second.text = "終".into();
    second.edit.turns = 1;
    let pages = [first.snapshot(), second.snapshot()];
    let mut options = Options::default();
    export::write(&pages, dir.path(), "Receipts", options, &ctl()).unwrap();
    let bytes = fs::read(dir.path().join("Receipts.pdf")).unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(text.matches("/Type /Page\n").count(), 2);
    assert!(text.contains("/Count 2") && text.contains("startxref") && text.contains("%%EOF"));
    let mut start = 0;
    for channel in [2, 0] {
        let begin = start
            + bytes[start..]
                .windows(2)
                .position(|s| s == [255, 216])
                .unwrap();
        let end = begin
            + bytes[begin..]
                .windows(2)
                .position(|s| s == [255, 217])
                .unwrap()
            + 2;
        let decoded = image::load_from_memory(&bytes[begin..end])
            .unwrap()
            .into_rgb8();
        assert!(decoded.get_pixel(30, 30)[channel] > 210);
        assert_eq!(
            decoded.dimensions(),
            if channel == 2 { (96, 64) } else { (64, 96) }
        );
        start = end;
    }
    assert!(export::write(&pages, dir.path(), "Receipts", options, &ctl()).is_err());
    assert_eq!(fs::read(dir.path().join("Receipts.pdf")).unwrap(), bytes);
    options.format = Format::Png;
    fs::write(dir.path().join("Conflict-002.png"), b"original").unwrap();
    assert!(export::write(&pages, dir.path(), "Conflict", options, &ctl()).is_err());
    assert!(!dir.path().join("Conflict-001.png").exists());
    assert_eq!(
        export::write(&pages, dir.path(), "Pages", options, &ctl()).unwrap(),
        2
    );
    assert_eq!(
        image::open(dir.path().join("Pages-002.png"))
            .unwrap()
            .width(),
        64
    );
    options.format = Format::Text;
    export::write(&pages, dir.path(), "Notes", options, &ctl()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("Notes.txt")).unwrap(),
        "Début\r\n\u{c}\r\n終"
    );
    for base in ["", "..\\x", "NUL", "a:b"] {
        assert!(export::write(&pages, dir.path(), base, options, &ctl()).is_err());
    }
    let control = ctl();
    control.stop();
    assert!(export::pdf(&pages, options, &control).is_err());
}

#[test]
fn camera_conversion_validates_frame_length_and_channel_order() {
    let image = native::bgra_to_rgb(vec![1, 2, 3, 255, 4, 5, 6, 255], 1, 2).unwrap();
    assert_eq!(image.get_pixel(0, 0).0, [3, 2, 1]);
    assert_eq!(image.get_pixel(0, 1).0, [6, 5, 4]);
    assert!(native::bgra_to_rgb(vec![0; 7], 2, 1).is_err());
    assert!(native::bgra_to_rgb(Vec::new(), u32::MAX, u32::MAX).is_err());
}
