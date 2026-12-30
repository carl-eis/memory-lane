//! A task's images: the small copies on cards, and one of them large over everything else.
//! Taken from Asset Studio.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{
    self, Align, Align2, Color32, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, Ui, Vec2,
    pos2, vec2,
};

use super::pieces::{THUMB_BG, child};
use crate::theme;

fn bar_button(ui: &mut Ui, text: &str, enabled: bool, hover: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(13.0).color(theme::TEXT_DIM))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, theme::BORDER_HI))
            .corner_radius(6)
            .min_size(vec2(28.0, 28.0)),
    )
    .on_hover_text(hover)
}

const BAR_H: f32 = 48.0;
const FOOT_H: f32 = 28.0;
/// The room around an image that fills the window.
const ROOM: f32 = 24.0;

/// An image as it was read: ready to draw, and its size in the file.
type Read = Result<(egui::TextureHandle, Vec2), String>;

enum State {
    Reading(Receiver<Read>),
    Done(Read),
}

/// The row of images that was clicked, and the one that is shown.
pub struct Picture {
    /// Each image's file and its name.
    row: Vec<(PathBuf, String)>,
    at: usize,
    state: State,
    view: View,
}

impl Picture {
    /// Show image `at` of `row`, which holds at least that one.
    pub fn open(row: Vec<(PathBuf, String)>, at: usize, ctx: &egui::Context) -> Self {
        let state = State::Reading(read(&row[at].0, ctx));
        Self {
            row,
            at,
            state,
            view: View::default(),
        }
    }

    /// Show the image `by` places further, round the row's ends.
    fn step(&mut self, by: isize, ctx: &egui::Context) {
        self.at = (self.at as isize + by).rem_euclid(self.row.len() as isize) as usize;
        self.state = State::Reading(read(&self.row[self.at].0, ctx));
        self.view = View::default();
    }

    /// Draw it over the window. Returns whether it is to be closed.
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        if let State::Reading(news) = &self.state
            && let Ok(done) = news.try_recv()
        {
            self.state = State::Done(done);
        }
        let modal = egui::Modal::new(egui::Id::unique("task_picture"))
            .backdrop_color(Color32::from_rgba_unmultiplied(5, 6, 8, 235))
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let (full, _) = ui.allocate_exact_size(ctx.content_rect().size(), Sense::hover());
                let (bar, rest) = full.split_top_bottom_at_y(full.top() + BAR_H);
                let (canvas, foot) = rest.split_top_bottom_at_y(rest.bottom() - FOOT_H);
                let mut close = self.canvas(ui, canvas);
                child(ui, bar.shrink2(vec2(16.0, 10.0)), |ui| {
                    close |= self.bar(ui);
                });
                let hint = if self.row.len() > 1 {
                    "Scroll to zoom · drag to pan · ← → for the other images · Esc to close"
                } else {
                    "Scroll to zoom · drag to pan · Esc to close"
                };
                ui.painter().text(
                    foot.center(),
                    Align2::CENTER_CENTER,
                    hint,
                    theme::body(11.0),
                    theme::MUTED,
                );
                close
            });
        if self.row.len() > 1 {
            let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if pressed(Key::ArrowRight) {
                self.step(1, ctx);
            } else if pressed(Key::ArrowLeft) {
                self.step(-1, ctx);
            }
        }
        modal.inner || modal.should_close()
    }

    /// The top: what is shown, and the buttons.
    fn bar(&mut self, ui: &mut Ui) -> bool {
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            close = bar_button(ui, "✕", true, "Close (Esc)").clicked();
            if bar_button(
                ui,
                "Show in folder",
                true,
                "Open the folder the image is in",
            )
            .clicked()
            {
                show_in_folder(&self.row[self.at].0);
            }
            let there = matches!(self.state, State::Done(Ok(_)));
            if bar_button(ui, "1:1", there, "One pixel of the image per pixel").clicked() {
                self.view.zoom = Some(1.0 / ui.ctx().pixels_per_point());
                self.view.offset = Vec2::ZERO;
            }
            if bar_button(ui, "Fit", there, "Fit the image in the window").clicked() {
                self.view = View::default();
            }
            if self.row.len() > 1 {
                if bar_button(ui, "›", true, "The next image (→)").clicked() {
                    self.step(1, ui.ctx());
                }
                if bar_button(ui, "‹", true, "The image before (←)").clicked() {
                    self.step(-1, ui.ctx());
                }
            }
            let mut text = self.row[self.at].1.clone();
            if let State::Done(Ok((_, size))) = &self.state {
                text += &format!("  ·  {} × {}", size.x, size.y);
            }
            if self.row.len() > 1 {
                text += &format!("  ·  {} of {}", self.at + 1, self.row.len());
            }
            let left = ui.available_rect_before_wrap();
            ui.put(
                left,
                egui::Label::new(RichText::new(text).size(13.0).color(theme::TEXT)).truncate(),
            );
        });
        close
    }

    /// The image. Returns whether the empty space beside it was clicked.
    fn canvas(&mut self, ui: &mut Ui, canvas: Rect) -> bool {
        let resp = ui.interact(
            canvas,
            ui.scope_id().with("task_picture_canvas"),
            Sense::click_and_drag(),
        );
        let file = self.row[self.at].0.clone();
        resp.context_menu(|ui| {
            if ui.button("Show in folder").clicked() {
                show_in_folder(&file);
                ui.close();
            }
        });
        let (texture, size) = match &self.state {
            State::Done(Ok((texture, size))) => (texture, *size),
            State::Done(Err(e)) => {
                child(ui, canvas, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(format!("This image cannot be shown.\n{e}"))
                                .color(theme::MUTED),
                        );
                    });
                });
                return resp.clicked();
            }
            State::Reading(_) => {
                child(ui, canvas, |ui| {
                    ui.centered_and_justified(egui::Ui::spinner);
                });
                return resp.clicked();
            }
        };
        let pixel = 1.0 / ui.ctx().pixels_per_point();
        if resp.dragged() {
            self.view.pan(resp.drag_delta(), canvas.size(), size, pixel);
        }
        if let Some(pointer) = resp.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let by = (scroll * 0.004).exp() * pinch;
            if by != 1.0 {
                let from_middle = pointer - canvas.center();
                self.view
                    .zoom_about(from_middle, by, canvas.size(), size, pixel);
            }
        }
        let zoom = self.view.zoom(canvas.size(), size, pixel);
        let image = Rect::from_center_size(canvas.center() + self.view.offset, size * zoom);
        ui.painter_at(canvas).image(
            texture.id(),
            image,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        let on_image = |at: Option<egui::Pos2>| at.is_some_and(|at| image.contains(at));
        if on_image(resp.hover_pos()) && self.view.zoom.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        resp.clicked() && !on_image(resp.interact_pointer_pos())
    }
}

/// Where the image is in the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct View {
    /// Points per pixel of the image. `None` fits it in the window.
    zoom: Option<f32>,
    /// How far the image's middle is from the window's.
    offset: Vec2,
}

impl View {
    /// The zoom that is drawn. An image that is smaller than the window is not blown up:
    /// `pixel` is the zoom that shows it one to one.
    fn zoom(&self, canvas: Vec2, size: Vec2, pixel: f32) -> f32 {
        let room = (canvas - Vec2::splat(2.0 * ROOM)).max(Vec2::splat(1.0));
        self.zoom
            .unwrap_or_else(|| (room.x / size.x).min(room.y / size.y).min(pixel))
    }

    fn pan(&mut self, by: Vec2, canvas: Vec2, size: Vec2, pixel: f32) {
        self.zoom = Some(self.zoom(canvas, size, pixel));
        self.offset += by;
    }

    /// Zoom so that what is `at` from the window's middle stays there.
    fn zoom_about(&mut self, at: Vec2, by: f32, canvas: Vec2, size: Vec2, pixel: f32) {
        let before = self.zoom(canvas, size, pixel);
        let after = (before * by).clamp(0.01, 64.0);
        self.offset -= (at - self.offset) * (after / before - 1.0);
        self.zoom = Some(after);
    }
}

/// Read an image file on a thread.
fn read(path: &Path, ctx: &egui::Context) -> Receiver<Read> {
    let (tell, news) = mpsc::channel();
    let (path, ctx) = (path.to_path_buf(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tell.send(load(&path, &ctx));
        ctx.request_repaint();
    });
    news
}

/// Read an image, no larger than `side`, and its size in the file.
fn decode(path: &Path, side: u32) -> Result<(egui::ColorImage, Vec2), String> {
    let full = image::ImageReader::open(path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let size = vec2(full.width() as f32, full.height() as f32);
    let shown = if full.width().max(full.height()) > side {
        full.thumbnail(side, side)
    } else {
        full
    }
    .into_rgba8();
    let at = [shown.width() as usize, shown.height() as usize];
    Ok((
        egui::ColorImage::from_rgba_unmultiplied(at, shown.as_raw()),
        size,
    ))
}

fn load(path: &Path, ctx: &egui::Context) -> Read {
    // An image larger than the GPU takes is shown smaller.
    let (image, size) = decode(path, ctx.input(|i| i.max_texture_side) as u32)?;
    let texture = ctx.load_texture("task-picture", image, egui::TextureOptions::LINEAR);
    Ok((texture, size))
}

/// Open the folder a file is in, with the file selected where the system can.
fn show_in_folder(path: &Path) {
    let mut command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer reads its command line itself: the path goes in quotes right after the
        // comma. A file's name never holds a quote.
        command = std::process::Command::new("explorer");
        let path = path.to_string_lossy().replace('/', "\\");
        command.raw_arg(format!("/select,\"{path}\""));
    }
    #[cfg(target_os = "macos")]
    {
        command = std::process::Command::new("open");
        command.arg("-R").arg(path);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        command = std::process::Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
    }
    let _ = command.spawn();
}

/// The small copies of the images on cards and in the window, read on threads.
#[derive(Default)]
pub struct Thumbs(HashMap<PathBuf, Thumb>);

enum Thumb {
    Reading(Receiver<Option<egui::TextureHandle>>),
    Done(Option<egui::TextureHandle>),
}

impl Thumbs {
    /// Draw an image so that it covers `rect`, cut at the sides it overflows.
    pub fn paint(
        &mut self,
        ui: &Ui,
        path: &Path,
        rect: Rect,
        radius: impl Into<egui::CornerRadius>,
    ) {
        let radius = radius.into();
        ui.painter().rect_filled(rect, radius, THUMB_BG);
        let thumb = self.0.entry(path.to_path_buf()).or_insert_with(|| {
            let (tell, news) = mpsc::channel();
            let (path, ctx) = (path.to_path_buf(), ui.ctx().clone());
            std::thread::spawn(move || {
                let texture = decode(&path, 512).ok().map(|(image, _)| {
                    ctx.load_texture("task-thumb", image, egui::TextureOptions::LINEAR)
                });
                let _ = tell.send(texture);
                ctx.request_repaint();
            });
            Thumb::Reading(news)
        });
        if let Thumb::Reading(news) = thumb
            && let Ok(done) = news.try_recv()
        {
            *thumb = Thumb::Done(done);
        }
        let Thumb::Done(Some(texture)) = thumb else {
            return;
        };
        let size = texture.resolution_vec2();
        // The part of the image with the rectangle's shape, from its middle.
        let scale = (rect.width() / size.x).max(rect.height() / size.y);
        let part = (rect.size() / (size * scale)).min(Vec2::splat(1.0));
        let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
        ui.painter().add(
            egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
                .with_texture(texture.id(), uv),
        );
    }
}

/// The files the image button offers and a drop takes, by their ending.
pub const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "bmp", "gif"];

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ENDINGS.contains(&e.to_lowercase().as_str()))
}

/// Where an image comes from.
pub enum Source {
    /// The clipboard's image.
    Pasted(Arc<egui::ColorImage>),
    /// A file that was dropped or picked.
    File(PathBuf),
}

/// An image that was read for a task: its name and the bytes to keep.
pub type Taken = Result<(String, Vec<u8>), String>;

/// Read an image and check that it is one. Slow for a large one: call it on a thread.
pub fn take(source: Source) -> Taken {
    match source {
        Source::Pasted(pasted) => {
            let rgba: Vec<u8> = pasted
                .pixels()
                .iter()
                .flat_map(|p| p.to_srgba_unmultiplied())
                .collect();
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_raw(pasted.width() as u32, pasted.height() as u32, rgba)
                .ok_or("The clipboard's image could not be read.")?
                .write_to(&mut png, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Ok(("Pasted image.png".into(), png.into_inner()))
        }
        Source::File(path) => {
            let name = path
                .file_name()
                .map_or_else(|| "image".into(), |n| n.to_string_lossy().into_owned());
            let bytes = std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
            image::load_from_memory(&bytes).map_err(|e| format!("{name}: {e}"))?;
            Ok((name, bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANVAS: Vec2 = Vec2::new(1048.0, 648.0);

    #[test]
    fn a_large_image_fits_and_a_small_one_keeps_its_size() {
        let view = View::default();
        assert_eq!(view.zoom(CANVAS, vec2(2000.0, 1000.0), 1.0), 0.5);
        assert_eq!(view.zoom(CANVAS, vec2(200.0, 100.0), 1.0), 1.0);
        // On a screen with two pixels per point.
        assert_eq!(view.zoom(CANVAS, vec2(200.0, 100.0), 0.5), 0.5);
    }

    #[test]
    fn zooming_keeps_the_place_under_the_pointer() {
        let (size, at) = (vec2(2000.0, 1000.0), vec2(120.0, -40.0));
        let mut view = View::default();
        view.pan(vec2(30.0, 10.0), CANVAS, size, 1.0);
        let place = |v: &View| (at - v.offset) / v.zoom(CANVAS, size, 1.0);
        let before = place(&view);
        view.zoom_about(at, 3.0, CANVAS, size, 1.0);
        assert_eq!(view.zoom, Some(1.5));
        assert!((place(&view) - before).length() < 0.01);
    }

    #[test]
    fn stepping_goes_round_and_a_missing_file_says_so() {
        let ctx = egui::Context::default();
        let row = ["a.png", "b.png", "c.png"]
            .map(|n| (PathBuf::from("/nowhere").join(n), n.to_string()))
            .to_vec();
        let mut picture = Picture::open(row, 2, &ctx);
        picture.step(1, &ctx);
        assert_eq!(picture.at, 0);
        picture.step(-1, &ctx);
        assert_eq!(picture.at, 2);
        let State::Reading(news) = &picture.state else {
            panic!("it is read again");
        };
        assert!(news.recv().unwrap().is_err());
    }
}
