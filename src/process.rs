use anyhow::{Result, ensure};
use image::{GrayImage, Rgb, RgbImage, imageops};
use std::collections::VecDeque;

pub const LONG_EDGE: u32 = 3200;
pub type Quad = [Point; 4];
pub const FULL: Quad = [Point(0., 0.), Point(1., 0.), Point(1., 1.), Point(0., 1.)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point(pub f32, pub f32);

impl Point {
    fn distance(self, b: Self) -> f32 {
        (self.0 - b.0).hypot(self.1 - b.1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Filter {
    #[default]
    Color,
    Gray,
    Paper,
    Mono,
}

impl Filter {
    pub const ALL: [Self; 4] = [Self::Color, Self::Gray, Self::Paper, Self::Mono];
    pub fn label(self) -> &'static str {
        match self {
            Self::Color => "Color",
            Self::Gray => "Grayscale",
            Self::Paper => "Document",
            Self::Mono => "Black & white",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Edit {
    pub quad: Quad,
    pub turns: u8,
    pub angle: f32,
    pub filter: Filter,
    pub brightness: i16,
    pub contrast: i16,
    pub detail: i16,
}

impl Default for Edit {
    fn default() -> Self {
        Self {
            quad: FULL,
            turns: 0,
            angle: 0.,
            filter: Filter::Color,
            brightness: 0,
            contrast: 0,
            detail: 14,
        }
    }
}

fn cross(a: Point, b: Point, c: Point) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn area(q: Quad) -> f32 {
    (cross(q[0], q[1], q[2]) + cross(q[0], q[2], q[3])) / 2.
}

pub fn valid(q: Quad) -> bool {
    q.iter()
        .all(|p| (0.0..=1.).contains(&p.0) && (0.0..=1.).contains(&p.1))
        && area(q) > 0.008
        && (0..4).all(|i| {
            cross(q[i], q[(i + 1) % 4], q[(i + 2) % 4]) > 0.001
                && q[i].distance(q[(i + 1) % 4]) > 0.018
        })
}

fn otsu(gray: &GrayImage) -> u8 {
    let mut hist = [0u32; 256];
    let mut sum = 0.;
    for &pixel in gray.as_raw() {
        hist[pixel as usize] += 1;
        sum += f64::from(pixel);
    }
    let mut count = 0.;
    let mut dark = 0.;
    let mut best = 0.;
    let mut level = 0;
    for (i, &freq) in hist.iter().enumerate() {
        count += f64::from(freq);
        dark += i as f64 * f64::from(freq);
        let rest = gray.len() as f64 - count;
        if count == 0. || rest == 0. {
            continue;
        }
        let between = count * rest * (dark / count - (sum - dark) / rest).powi(2);
        if between > best {
            best = between;
            level = i as u8;
        }
    }
    level
}

fn hull_corners(points: &mut [Point]) -> Option<Quad> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut hull = Vec::new();
    for reversed in [false, true] {
        let base = hull.len();
        for i in 0..points.len() {
            let p = points[if reversed { points.len() - 1 - i } else { i }];
            while hull.len() >= base + 2
                && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.
            {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    if hull.len() < 4 {
        return None;
    }
    while hull.len() > 4 {
        let n = hull.len();
        let loss = |i: usize| cross(hull[(i + n - 1) % n], hull[i], hull[(i + 1) % n]);
        let i = (0..n).min_by(|&a, &b| loss(a).total_cmp(&loss(b)))?;
        hull.remove(i);
    }
    let start =
        (0..4).min_by(|&a, &b| (hull[a].0 + hull[a].1).total_cmp(&(hull[b].0 + hull[b].1)))?;
    let quad = std::array::from_fn(|i| hull[(i + start) % 4]);
    valid(quad).then_some(quad)
}

pub fn detect(source: &RgbImage) -> Option<Quad> {
    let (w, h) = fit(source.width(), source.height(), 480);
    if w.min(h) < 32 {
        return None;
    }
    let gray = imageops::grayscale(&imageops::thumbnail(source, w, h));
    let threshold = otsu(&gray);
    let pixels = gray.as_raw();
    if pixels.iter().max()?.saturating_sub(*pixels.iter().min()?) < 35 {
        return None;
    }
    let w = w as usize;
    let h = h as usize;
    let mut seen = vec![false; w * h];
    let mut queue = VecDeque::new();
    let mut best = 0.;
    let mut result = None;
    let mut component = Vec::new();
    for start in 0..pixels.len() {
        if seen[start] {
            continue;
        }
        let bright = pixels[start] > threshold;
        seen[start] = true;
        queue.push_back(start);
        component.clear();
        let mut border = 0;
        while let Some(i) = queue.pop_front() {
            component.push(i);
            let x = i % w;
            let y = i / w;
            if x == 0 || x == w - 1 || y == 0 || y == h - 1 {
                border += 1;
            }
            for j in [
                x.checked_sub(1).map(|_| i - 1),
                (x + 1 < w).then_some(i + 1),
                i.checked_sub(w),
                (y + 1 < h).then_some(i + w),
            ]
            .into_iter()
            .flatten()
            {
                if !seen[j] && (pixels[j] > threshold) == bright {
                    seen[j] = true;
                    queue.push_back(j);
                }
            }
        }
        let coverage = component.len() as f32 / pixels.len() as f32;
        if !(0.10..0.97).contains(&coverage) || border > (w + h) / 2 {
            continue;
        }
        let mut limits = vec![(w, 0); h];
        for &i in &component {
            let row = &mut limits[i / w];
            row.0 = row.0.min(i % w);
            row.1 = row.1.max(i % w);
        }
        let mut boundary = Vec::new();
        for (y, (lo, hi)) in limits.into_iter().enumerate() {
            if lo >= hi {
                continue;
            }
            for x in [lo, hi] {
                boundary.push(Point(x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32));
            }
        }
        let Some(q) = hull_corners(&mut boundary) else {
            continue;
        };
        if !(0.5..=1.18).contains(&(coverage / area(q))) {
            continue;
        }
        let score = coverage * if bright { 1. } else { 0.75 };
        if score > best {
            result = Some(q);
            best = score;
        }
    }
    result
}

pub fn fit(w: u32, h: u32, edge: u32) -> (u32, u32) {
    let scale = (edge as f64 / f64::from(w.max(h))).min(1.);
    (
        (w as f64 * scale).round().max(1.) as u32,
        (h as f64 * scale).round().max(1.) as u32,
    )
}

struct Projection {
    start: Point,
    horizontal: Point,
    vertical: Point,
    g: f32,
    h: f32,
}

impl Projection {
    fn new([a, b, c, d]: Quad) -> Result<Self> {
        // Inverse projective map from the output unit square to the source.
        let det = cross(c, b, d);
        ensure!(det.abs() > 1e-6, "Corners are too close together");
        let dx = a.0 - b.0 + c.0 - d.0;
        let dy = a.1 - b.1 + c.1 - d.1;
        let g = (dx * (d.1 - c.1) - dy * (d.0 - c.0)) / det;
        let h = (dy * (b.0 - c.0) - dx * (b.1 - c.1)) / det;
        Ok(Self {
            start: a,
            horizontal: Point((1. + g) * b.0 - a.0, (1. + g) * b.1 - a.1),
            vertical: Point((1. + h) * d.0 - a.0, (1. + h) * d.1 - a.1),
            g,
            h,
        })
    }

    fn project(&self, u: f32, v: f32) -> Point {
        let d = 1. + self.g * u + self.h * v;
        Point(
            (self.start.0 + self.horizontal.0 * u + self.vertical.0 * v) / d,
            (self.start.1 + self.horizontal.1 * u + self.vertical.1 * v) / d,
        )
    }
}

fn bilinear(img: &RgbImage, p: Point) -> Rgb<u8> {
    let x = p.0.clamp(0., (img.width() - 1) as f32);
    let y = p.1.clamp(0., (img.height() - 1) as f32);
    let (left, top) = (x as u32, y as u32);
    let right = (left + 1).min(img.width() - 1);
    let bottom = (top + 1).min(img.height() - 1);
    let px = img.get_pixel(left, top);
    let qx = img.get_pixel(right, top);
    let py = img.get_pixel(left, bottom);
    let qy = img.get_pixel(right, bottom);
    let (sx, sy) = (x - left as f32, y - top as f32);
    Rgb(std::array::from_fn(|i| {
        let upper = px[i] as f32 * (1. - sx) + qx[i] as f32 * sx;
        let lower = py[i] as f32 * (1. - sx) + qy[i] as f32 * sx;
        (upper * (1. - sy) + lower * sy).round() as u8
    }))
}

fn luminance(pixel: Rgb<u8>) -> u32 {
    (54 * u32::from(pixel[0]) + 183 * u32::from(pixel[1]) + 19 * u32::from(pixel[2])) >> 8
}

fn enhance(img: &mut RgbImage, edit: Edit) {
    if edit.filter == Filter::Color && edit.brightness == 0 && edit.contrast == 0 {
        return;
    }
    let w = img.width() as usize;
    let h = img.height() as usize;
    let stride = w + 1;
    let radius = (w.min(h) / 35).clamp(5, 100);
    let mut sums = Vec::new();
    if matches!(edit.filter, Filter::Paper | Filter::Mono) {
        sums.resize(stride * (h + 1), 0u32);
        for y in 0..h {
            let mut row = 0;
            for x in 0..w {
                row += luminance(*img.get_pixel(x as u32, y as u32));
                sums[(y + 1) * stride + x + 1] = row + sums[y * stride + x + 1];
            }
        }
    }
    let factor = (1. + edit.contrast as f32 / 100.).powi(2);
    let adjust = |v: f32| ((v - 127.) * factor + 127. + edit.brightness as f32).round() as u8;
    for (x, y, p) in img.enumerate_pixels_mut() {
        if edit.filter == Filter::Color {
            p.0 = p.0.map(|v| adjust(v as f32));
            continue;
        }
        let gray = luminance(*p) as f32;
        let mut v = gray;
        if !sums.is_empty() {
            let (x, y) = (x as usize, y as usize);
            let (l, r) = (x.saturating_sub(radius), (x + radius + 1).min(w));
            let (top, b) = (y.saturating_sub(radius), (y + radius + 1).min(h));
            let lower = sums[b * stride + r] - sums[b * stride + l];
            let upper = sums[top * stride + r] - sums[top * stride + l];
            let mean = (lower - upper) as f32 / ((b - top) * (r - l)) as f32;
            let delta = mean - gray;
            if edit.filter == Filter::Mono {
                let black = delta > edit.detail as f32 + edit.brightness as f32 / 2.
                    || gray < 48. - edit.brightness as f32;
                *p = Rgb([if black { 0 } else { 255 }; 3]);
                continue;
            }
            v = (255. - (delta - 1.).max(0.) * 3.3).min(gray * 1.85);
        }
        *p = Rgb([adjust(v); 3]);
    }
}

pub fn render(source: &RgbImage, edit: Edit, edge: u32) -> Result<RgbImage> {
    ensure!(
        source.width() > 1 && source.height() > 1,
        "Source is too small"
    );
    ensure!(
        valid(edit.quad),
        "Keep all four corners clockwise, uncrossed and separated"
    );
    let q = edit.quad.map(|p| {
        Point(
            p.0 * (source.width() - 1) as f32,
            p.1 * (source.height() - 1) as f32,
        )
    });
    let width = q[0].distance(q[1]).max(q[3].distance(q[2])).round() as u32 + 1;
    let height = q[0].distance(q[3]).max(q[1].distance(q[2])).round() as u32 + 1;
    let (w, h) = fit(width, height, edge.min(LONG_EDGE));
    ensure!(w > 1 && h > 1, "The selected crop is too narrow");
    let project = Projection::new(q)?;
    let (s, c) = edit.angle.to_radians().sin_cos();
    let (dw, dh) = ((w - 1) as f32, (h - 1) as f32);
    let mut img = RgbImage::from_fn(w, h, |x, y| {
        let (x, y) = (x as f32 - dw / 2., y as f32 - dh / 2.);
        let u = (c * x + s * y) / dw + 0.5;
        let v = (-s * x + c * y) / dh + 0.5;
        if !(-0.00001..=1.00001).contains(&u) || !(-0.00001..=1.00001).contains(&v) {
            return Rgb([255; 3]);
        }
        bilinear(source, project.project(u, v))
    });
    enhance(&mut img, edit);
    Ok(match edit.turns % 4 {
        1 => imageops::rotate90(&img),
        2 => imageops::rotate180(&img),
        3 => imageops::rotate270(&img),
        _ => img,
    })
}

pub fn straighten(source: &RgbImage, edit: Edit) -> Result<f32> {
    let image = render(
        source,
        Edit {
            angle: 0.,
            filter: Filter::Mono,
            brightness: 0,
            detail: 18,
            ..edit
        },
        720,
    )?;
    let ink: Vec<_> = image
        .enumerate_pixels()
        .filter(|(_, _, p)| p[0] == 0)
        .step_by(2)
        .map(|(x, y, _)| (x as f32, y as f32))
        .collect();
    ensure!(
        ink.len() > 45 && ink.len() * 4 < (image.width() * image.height()) as usize,
        "No clear text lines. Use the straighten slider."
    );
    let mut scores = Vec::new();
    // Level text by maximizing horizontal projection concentration.
    for step in -40..=40 {
        let angle = step as f32 * 0.2;
        let slope = angle.to_radians().tan();
        let mut bins = vec![0u32; image.height() as usize + 220];
        for &(x, y) in &ink {
            bins[(y + x * slope + 108.).round() as usize] += 1;
        }
        scores.push((
            bins.iter().map(|&v| u64::from(v).pow(2)).sum::<u64>(),
            angle,
        ));
    }
    let best = *scores.iter().max_by_key(|s| s.0).unwrap();
    ensure!(
        best.0 * 10 > scores.iter().map(|s| s.0).sum::<u64>() * 11 / 81,
        "Skew is uncertain. Use the straighten slider."
    );
    Ok(best.1)
}
