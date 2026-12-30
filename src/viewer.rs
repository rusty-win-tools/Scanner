use image::{RgbImage, imageops};
use pulse_ui::{self as p, Palette, egui::*};
use std::sync::Arc;

use crate::{
    document::{Document, Page},
    process::{self, Edit, Point},
    worker::Task,
};

pub fn texture(ctx: &Context, image: &RgbImage) -> TextureHandle {
    ctx.load_texture("page", color(image), TextureOptions::LINEAR)
}
pub fn color(image: &RgbImage) -> ColorImage {
    ColorImage::from_rgb(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    )
}

pub fn fit(rect: Rect, texture: &TextureHandle) -> Rect {
    let native = texture.size_vec2();
    Rect::from_center_size(rect.center(), native * (rect.size() / native).min_elem())
}

pub fn paint(ui: &Ui, rect: Rect, texture: &TextureHandle) {
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

struct Proof {
    source: Arc<RgbImage>,
    edit: Edit,
    raw: RgbImage,
    output: Result<RgbImage, String>,
    thumb: Option<RgbImage>,
}

struct View {
    source: Arc<RgbImage>,
    edit: Edit,
    raw: TextureHandle,
    output: Result<TextureHandle, String>,
}

pub struct Viewer {
    pub corner: usize,
    pub crop: bool,
    pub zoom: f32,
    pan: Vec2,
    preview: Option<View>,
    work: Option<Task<Proof>>,
    pub thumbs: Vec<TextureHandle>,
}

impl Default for Viewer {
    fn default() -> Self {
        Self {
            corner: 0,
            crop: true,
            zoom: 1.,
            pan: Vec2::ZERO,
            preview: None,
            work: None,
            thumbs: Vec::new(),
        }
    }
}

impl Viewer {
    pub fn rebuild(&mut self, ctx: &Context, doc: &Document) {
        self.thumbs = doc
            .pages
            .iter()
            .map(|page| texture(ctx, &page.thumb))
            .collect();
        if doc.pages.is_empty() {
            self.preview = None;
        }
    }
    pub fn reset_zoom(&mut self) {
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
    }

    pub fn tick(
        &mut self,
        ctx: &Context,
        doc: &mut Document,
        show_preview: bool,
    ) -> anyhow::Result<()> {
        if let Some(task) = &mut self.work
            && let Some(result) = task.poll()
        {
            self.work = None;
            let proof = result?;
            if let Some((i, page)) = doc
                .pages
                .iter_mut()
                .enumerate()
                .find(|(_, page)| Arc::ptr_eq(&page.source, &proof.source))
            {
                if page.edit == proof.edit {
                    if let Some(thumb) = proof.thumb {
                        self.thumbs[i] = texture(ctx, &thumb);
                        page.thumb = thumb;
                    }
                    page.thumb_edit = proof.edit;
                }
                if i == doc.current {
                    self.preview = Some(View {
                        source: proof.source,
                        edit: proof.edit,
                        raw: texture(ctx, &proof.raw),
                        output: proof.output.map(|img| texture(ctx, &img)),
                    });
                }
            }
        }
        if self.work.is_some() || doc.pages.is_empty() || ctx.input(|i| i.pointer.any_down()) {
            return Ok(());
        }
        let current = &doc.pages[doc.current];
        let fresh = self
            .preview
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(&p.source, &current.source) && p.edit == current.edit);
        let target = if show_preview && !fresh {
            Some(current)
        } else {
            doc.pages.iter().find(|p| p.thumb_edit != p.edit)
        };
        if let Some(target) = target {
            let source = target.source.clone();
            let edit = target.edit;
            self.work = Some(Task::start(ctx, "Rendering preview", move |_| {
                let (w, h) = process::fit(source.width(), source.height(), 1440);
                let raw = imageops::thumbnail(&*source, w, h);
                let output = process::render(&source, edit, 1440).map_err(|e| e.to_string());
                let thumb = output.as_ref().ok().map(|img| {
                    let (w, h) = process::fit(img.width(), img.height(), 184);
                    imageops::thumbnail(img, w, h)
                });
                Ok(Proof {
                    source,
                    edit,
                    raw,
                    output,
                    thumb,
                })
            })?);
        }
        Ok(())
    }

    pub fn canvas(&mut self, ui: &mut Ui, t: Palette, page: &mut Page, size: Vec2) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 12, t.panel);
        let Some(view) = self
            .preview
            .as_ref()
            .filter(|p| Arc::ptr_eq(&p.source, &page.source))
        else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Preparing preview…",
                p::bold(16.),
                t.sub,
            );
            return;
        };
        if !self.crop {
            if let Ok(tex) = &view.output {
                if resp.double_clicked() {
                    self.zoom = if self.zoom == 1. { 2.5 } else { 1. };
                    self.pan = Vec2::ZERO;
                }
                if resp.dragged() {
                    self.pan += resp.drag_delta();
                }
                let size = fit(rect.shrink(14.), tex).size() * self.zoom;
                let bounds = ((size - rect.size()) * 0.5).max(Vec2::ZERO);
                self.pan = self.pan.clamp(-bounds, bounds);
                let target = Rect::from_center_size(rect.center() + self.pan, size);
                painter.image(
                    tex.id(),
                    target,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    Color32::WHITE,
                );
                if self.zoom > 1. {
                    resp.on_hover_cursor(CursorIcon::Grab);
                }
            } else if let Err(error) = &view.output {
                p::text(
                    ui,
                    rect.shrink(12.),
                    error,
                    p::bold(14.),
                    t.danger,
                    Align::Center,
                );
            }
            if page.edit != view.edit {
                let label = Rect::from_min_size(rect.min + vec2(7., 7.), vec2(135., 28.));
                painter.rect_filled(label, 7, t.panel);
                p::text(
                    ui,
                    label,
                    "Updating…",
                    p::bold(14.),
                    t.accent,
                    Align::Center,
                );
            }
            return;
        }
        let frame = fit(rect.shrink(19.), &view.raw);
        paint(ui, frame, &view.raw);
        let to_screen = |pt: Point| frame.min + frame.size() * vec2(pt.0, pt.1);
        let mut loupe = None;
        for i in 0..4 {
            let at = to_screen(page.edit.quad[i]);
            let handle = ui
                .interact(
                    Rect::from_center_size(at, vec2(34., 34.)),
                    ui.id().with(("corner", i)),
                    Sense::click_and_drag(),
                )
                .on_hover_cursor(CursorIcon::Crosshair);
            handle.widget_info(|| {
                WidgetInfo::labeled(
                    WidgetType::Button,
                    ui.is_enabled(),
                    format!("Corner {}", i + 1),
                )
            });
            if handle.clicked() || handle.drag_started() {
                self.corner = i;
            }
            if handle.dragged()
                && let Some(pointer) = handle.interact_pointer_pos()
            {
                self.corner = i;
                let v = ((pointer - frame.min) / frame.size()).clamp(Vec2::ZERO, Vec2::splat(1.));
                let mut proposed = page.edit.quad;
                proposed[i] = Point(v.x, v.y);
                if process::valid(proposed) {
                    page.edit.quad = proposed;
                }
                loupe = Some((v, process::valid(proposed)));
            }
        }
        let points = page.edit.quad.map(to_screen);
        let boundary = [
            frame.left_top(),
            frame.right_top(),
            frame.right_bottom(),
            frame.left_bottom(),
        ];
        for i in 0..4 {
            let next = (i + 1) % 4;
            painter.add(Shape::convex_polygon(
                vec![boundary[i], boundary[next], points[next], points[i]],
                Color32::from_black_alpha(112),
                Stroke::NONE,
            ));
            painter.line_segment(
                [points[i], points[next]],
                (4., Color32::from_black_alpha(140)),
            );
            painter.line_segment([points[i], points[next]], (2., t.accent));
        }
        for (i, pt) in points.iter().enumerate() {
            painter.circle(
                *pt,
                if self.corner == i { 13. } else { 11. },
                if self.corner == i { t.accent } else { t.panel },
                (2., t.accent),
            );
            painter.text(
                *pt,
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                p::bold(13.),
                if self.corner == i { t.contrast } else { t.ink },
            );
        }
        if let Some((v, valid)) = loupe {
            let width = 110.;
            let x = if v.x < 0.5 {
                rect.right() - width - 12.
            } else {
                rect.left() + 12.
            };
            let zoom = Rect::from_min_size(pos2(x, rect.top() + 12.), Vec2::splat(width));
            let color = if valid { t.accent } else { t.danger };
            painter.rect_filled(zoom, 5, t.panel);
            let size = frame.size() * 3.5;
            painter.with_clip_rect(zoom).image(
                view.raw.id(),
                Rect::from_min_size(zoom.center() - v * size, size),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            painter.rect_stroke(zoom, 5, (2., color), StrokeKind::Inside);
            painter.hline(zoom.x_range(), zoom.center().y, (1., color));
            painter.vline(zoom.center().x, zoom.y_range(), (1., color));
        }
    }
}
