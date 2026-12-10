use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{self, Color32, Context, FontId, Pos2, Rect, RichText, Stroke, Vec2};
use image::imageops::FilterType;

use super::{ImageFullscreenApp, fitted_rect, load_color_image};

const BACKGROUND: Color32 = Color32::from_rgb(16, 21, 30);
const CARD: Color32 = Color32::from_rgb(25, 33, 46);
const FIELD: Color32 = Color32::from_rgb(18, 25, 36);
const ROW: Color32 = Color32::from_rgb(31, 41, 55);
const BORDER: Color32 = Color32::from_rgb(54, 67, 84);
const TEXT: Color32 = Color32::from_rgb(239, 243, 249);
const MUTED: Color32 = Color32::from_rgb(166, 180, 198);
const ACCENT: Color32 = Color32::from_rgb(67, 121, 238);
const ACCENT_TEXT: Color32 = Color32::from_rgb(161, 193, 255);
const SUPPORTED_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "webp"];

pub(super) fn configure_theme(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = FIELD;
    visuals.text_edit_bg_color = Some(FIELD);
    visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    visuals.widgets.inactive.fg_stroke.color = TEXT;
    visuals.widgets.inactive.bg_fill = ROW;
    visuals.widgets.inactive.weak_bg_fill = ROW;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(49, 63, 82);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(49, 63, 82);
    visuals.widgets.hovered.fg_stroke.color = TEXT;
    visuals.widgets.active.bg_fill = Color32::from_rgb(58, 77, 103);
    visuals.widgets.active.fg_stroke.color = TEXT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke.color = Color32::WHITE;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 34.0;
    });
}

fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(18, 16))
}

fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(
        RichText::new(text)
            .size(14.0)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(ACCENT)
    .stroke(Stroke::NONE)
    .corner_radius(7)
    .min_size(egui::vec2(0.0, 36.0))
}

fn secondary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).size(13.0))
        .corner_radius(7)
        .min_size(egui::vec2(0.0, 32.0))
}

fn photo_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let outline = rect.shrink(3.0);
    painter.rect_stroke(
        outline,
        4.0,
        Stroke::new(1.5, color),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        Pos2::new(
            outline.left() + outline.width() * 0.3,
            outline.top() + outline.height() * 0.3,
        ),
        2.5,
        color,
    );
    painter.line(
        vec![
            Pos2::new(outline.left() + 4.0, outline.bottom() - 5.0),
            Pos2::new(outline.center().x - 3.0, outline.center().y + 1.0),
            Pos2::new(outline.center().x + 1.0, outline.center().y + 5.0),
            Pos2::new(outline.right() - 7.0, outline.center().y - 1.0),
            Pos2::new(outline.right() - 3.0, outline.bottom() - 5.0),
        ],
        Stroke::new(1.5, color),
    );
}

impl ImageFullscreenApp {
    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        self.poll_thumbnail_loader(ui.ctx());

        egui::Panel::bottom("settings-footer")
            .frame(
                egui::Frame::new()
                    .fill(BACKGROUND)
                    .inner_margin(egui::Margin::symmetric(28, 12)),
            )
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1000.0));
                if let Some(error) = &self.error {
                    egui::Frame::new()
                        .fill(Color32::from_rgb(67, 37, 44))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(error).color(Color32::from_rgb(255, 198, 198)));
                        });
                    ui.add_space(8.0);
                }
                self.start_row(ui);
            });

        egui::Panel::bottom("settings-interval")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin {
                left: 28,
                right: 28,
                top: 0,
                bottom: 14,
            }))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1000.0));
                self.interval_card(ui);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin {
                left: 28,
                right: 28,
                top: 22,
                bottom: 14,
            }))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(1000.0));
                self.images_card(ui);
            });

        let hovered_count = ui.ctx().input(|input| input.raw.hovered_files.len());
        if hovered_count > 0 {
            draw_drop_overlay(ui.ctx(), hovered_count);
        }
    }

    fn images_card(&mut self, ui: &mut egui::Ui) {
        let mut thumbnail_request = None;
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("画像").size(17.0).strong().color(TEXT));
                ui.label(
                    RichText::new(format!("{} 枚", self.paths.len()))
                        .size(13.0)
                        .color(ACCENT_TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button("+ 画像を追加")).clicked() {
                        self.choose_images();
                    }
                });
            });
            ui.add_space(12.0);

            let footer_reserve = 10.0 + ui.spacing().item_spacing.y + ui.spacing().interact_size.y;
            let list_box_height = (ui.available_height() - footer_reserve).max(78.0);

            if self.paths.is_empty() {
                empty_list(ui, list_box_height);
            } else {
                egui::Frame::new()
                    .fill(FIELD)
                    .corner_radius(9)
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let list_inner_height = (list_box_height - 12.0).max(66.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        egui::ScrollArea::vertical()
                            .id_salt("image-list")
                            .min_scrolled_height(list_inner_height)
                            .max_height(list_inner_height)
                            .auto_shrink([false, false])
                            .show_rows(ui, 62.0, self.paths.len(), |ui, range| {
                                for index in range {
                                    let path = &self.paths[index];
                                    let name = path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| path.display().to_string());
                                    let (row, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 62.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(row, 7.0, ROW);
                                    let check_rect = Rect::from_min_size(
                                        row.min + egui::vec2(10.0, 18.0),
                                        egui::vec2(24.0, 26.0),
                                    );
                                    ui.put(
                                        check_rect,
                                        egui::Checkbox::new(&mut self.marked[index], ""),
                                    )
                                    .on_hover_text(format!("「{name}」を削除対象として選択"));
                                    let image_rect = Rect::from_min_size(
                                        row.min + egui::vec2(42.0, 7.0),
                                        Vec2::splat(48.0),
                                    );
                                    ui.painter().rect_filled(image_rect, 5.0, FIELD);
                                    match self.thumbnails.get(path) {
                                        Some(Some(texture)) => {
                                            let fitted = fitted_rect(
                                                image_rect.shrink(2.0),
                                                texture.size_vec2(),
                                            );
                                            ui.painter().image(
                                                texture.id(),
                                                fitted,
                                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                        _ => {
                                            photo_icon(
                                                ui.painter(),
                                                image_rect.shrink(10.0),
                                                MUTED,
                                            );
                                            if !self.thumbnails.contains_key(path)
                                                && self
                                                    .thumbnail_loading
                                                    .as_ref()
                                                    .is_none_or(|(loading, _)| loading != path)
                                                && thumbnail_request.is_none()
                                            {
                                                thumbnail_request = Some(path.clone());
                                            }
                                        }
                                    }
                                    let text_left = row.left() + 104.0;
                                    let text_width = (row.right() - text_left - 10.0).max(1.0);
                                    let name_rect = Rect::from_min_size(
                                        Pos2::new(text_left, row.top() + 10.0),
                                        egui::vec2(text_width, 22.0),
                                    );
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(name_rect).layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                        ),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(name).size(14.0).color(TEXT),
                                                )
                                                .truncate(),
                                            )
                                        },
                                    )
                                    .inner
                                    .on_hover_text(path.display().to_string());
                                    let parent = path
                                        .parent()
                                        .and_then(Path::file_name)
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let extension = path
                                        .extension()
                                        .map(|extension| extension.to_string_lossy().to_uppercase())
                                        .unwrap_or_default();
                                    let detail = if parent.is_empty() {
                                        extension
                                    } else {
                                        format!("{extension}  ·  {parent}")
                                    };
                                    let detail_rect = Rect::from_min_size(
                                        Pos2::new(text_left, row.top() + 34.0),
                                        egui::vec2(text_width, 18.0),
                                    );
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(detail_rect).layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                        ),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(detail).size(11.0).color(MUTED),
                                                )
                                                .truncate(),
                                            )
                                        },
                                    );
                                }
                            });
                    });
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let marked_count = self.marked.iter().filter(|marked| **marked).count();
                if ui
                    .add_enabled(marked_count > 0, secondary_button("選択を一覧から削除"))
                    .on_hover_text("チェックした画像を一覧から取り除く。元のファイルは削除しない。")
                    .clicked()
                {
                    self.remove_marked();
                }
                if ui
                    .add_enabled(!self.paths.is_empty(), secondary_button("すべてクリア"))
                    .on_hover_text("画像の一覧を空にする。")
                    .clicked()
                {
                    self.clear_paths();
                }
                if marked_count > 0 {
                    ui.label(
                        RichText::new(format!("{marked_count} 件選択中"))
                            .size(12.0)
                            .color(MUTED),
                    );
                }
            });
        });
        if let Some(path) = thumbnail_request
            && self.thumbnail_loading.is_none()
        {
            self.start_thumbnail_load(ui.ctx(), path);
        }
    }

    fn interval_card(&mut self, ui: &mut egui::Ui) {
        card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(
                    RichText::new("切り替え間隔")
                        .size(17.0)
                        .strong()
                        .color(TEXT),
                );
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.interval_text).desired_width(74.0))
                    .labelled_by(label.id);
                ui.label(RichText::new("秒").size(14.0).color(MUTED));
                ui.add_space(12.0);
                for seconds in [5, 10, 30] {
                    let selected =
                        self.interval_text.trim().parse::<f64>().ok() == Some(seconds as f64);
                    let fill = if selected {
                        Color32::from_rgb(42, 69, 116)
                    } else {
                        ROW
                    };
                    let text = RichText::new(format!("{seconds} 秒"))
                        .size(12.0)
                        .color(if selected { ACCENT_TEXT } else { TEXT });
                    if ui
                        .add(egui::Button::new(text).fill(fill).corner_radius(6))
                        .clicked()
                    {
                        self.interval_text = seconds.to_string();
                        self.error = None;
                    }
                }
            });
            ui.add_space(8.0);
            ui.checkbox(
                &mut self.shuffle,
                RichText::new("画像をランダムな順番で表示")
                    .size(13.5)
                    .color(TEXT),
            );
        });
    }

    fn start_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("矢印：切替　Space：一時停止・再開　Esc：戻る")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !self.paths.is_empty(),
                        primary_button("▶  全画面で表示").min_size(egui::vec2(190.0, 42.0)),
                    )
                    .clicked()
                {
                    self.start_slideshow(ui.ctx());
                }
            });
        });
    }

    fn choose_images(&mut self) {
        if let Some(paths) = rfd::FileDialog::new()
            .set_title("表示する画像を選択")
            .add_filter("JPEG / PNG / TIFF / WebP 画像", SUPPORTED_EXTENSIONS)
            .pick_files()
        {
            self.add_paths(paths);
        }
    }

    pub(super) fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped_paths: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if dropped_paths.is_empty() {
            return;
        }
        self.add_dropped_paths(dropped_paths);
        ctx.request_repaint();
    }

    pub(super) fn add_dropped_paths(&mut self, dropped_paths: Vec<PathBuf>) {
        let image_paths = collect_dropped_image_paths(dropped_paths);
        if image_paths.is_empty() {
            self.error = Some("追加できる JPG / PNG / TIFF / WebP 画像が見つからなかった。".to_owned());
            return;
        }
        self.add_paths(image_paths);
    }

    pub(super) fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut seen: HashSet<PathBuf> = self
            .paths
            .iter()
            .map(|path| path_dedup_key(path))
            .collect();
        for path in paths {
            if seen.insert(path_dedup_key(&path)) {
                self.paths.push(path);
                self.marked.push(false);
            }
        }
        self.error = None;
    }

    pub(super) fn remove_marked(&mut self) {
        let paths = std::mem::take(&mut self.paths);
        let marked = std::mem::take(&mut self.marked);
        self.paths = paths
            .into_iter()
            .zip(marked)
            .filter_map(|(path, remove)| (!remove).then_some(path))
            .collect();
        self.marked = vec![false; self.paths.len()];
        let remaining: HashSet<&PathBuf> = self.paths.iter().collect();
        self.thumbnails.retain(|path, _| remaining.contains(path));
        if self
            .thumbnail_loading
            .as_ref()
            .is_some_and(|(path, _)| !remaining.contains(path))
        {
            self.thumbnail_loading = None;
        }
    }

    fn clear_paths(&mut self) {
        self.paths.clear();
        self.marked.clear();
        self.thumbnails.clear();
        self.thumbnail_loading = None;
        self.error = None;
    }

    fn poll_thumbnail_loader(&mut self, ctx: &Context) {
        let finished = match &self.thumbnail_loading {
            Some((path, rx)) => match rx.try_recv() {
                Ok(image) => Some((path.clone(), Some(image))),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some((path.clone(), None)),
            },
            None => None,
        };
        if let Some((path, decoded)) = finished {
            self.thumbnail_loading = None;
            if let Some(image_opt) = decoded
                && self.paths.contains(&path)
            {
                let texture = image_opt.map(|image| {
                    ctx.load_texture(
                        format!("thumbnail:{}", path.display()),
                        image,
                        egui::TextureOptions::LINEAR,
                    )
                });
                self.thumbnails.insert(path, texture);
                ctx.request_repaint();
            }
        }
    }

    fn start_thumbnail_load(&mut self, ctx: &Context, path: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let thread_path = path.clone();
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let image = load_color_image(&thread_path, 96, FilterType::Triangle).ok();
            if tx.send(image).is_ok() {
                repaint_ctx.request_repaint();
            }
        });
        self.thumbnail_loading = Some((path, rx));
    }
}

fn path_dedup_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

fn empty_list(ui: &mut egui::Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(rect, 9.0, FIELD);
    if height < 100.0 {
        let icon = Rect::from_center_size(
            Pos2::new(rect.left() + 30.0, rect.center().y),
            Vec2::splat(30.0),
        );
        photo_icon(ui.painter(), icon, MUTED);
        ui.painter().text(
            Pos2::new(rect.left() + 56.0, rect.center().y - 9.0),
            egui::Align2::LEFT_CENTER,
            "まだ画像が選択されていない",
            FontId::proportional(14.0),
            TEXT,
        );
        ui.painter().text(
            Pos2::new(rect.left() + 56.0, rect.center().y + 12.0),
            egui::Align2::LEFT_CENTER,
            "「画像を追加」またはドラッグ&ドロップで JPG / PNG / TIFF / WebP を追加",
            FontId::proportional(12.0),
            MUTED,
        );
        return;
    }
    let icon = Rect::from_center_size(rect.center() - egui::vec2(0.0, 25.0), Vec2::splat(36.0));
    photo_icon(ui.painter(), icon, MUTED);
    ui.painter().text(
        rect.center() + egui::vec2(0.0, 7.0),
        egui::Align2::CENTER_CENTER,
        "まだ画像が選択されていない",
        FontId::proportional(14.0),
        TEXT,
    );
    ui.painter().text(
        rect.center() + egui::vec2(0.0, 30.0),
        egui::Align2::CENTER_CENTER,
        "「画像を追加」またはドラッグ&ドロップで JPG / PNG / TIFF / WebP を追加",
        FontId::proportional(12.0),
        MUTED,
    );
}

fn is_supported_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SUPPORTED_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

fn collect_dropped_image_paths(dropped_paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut images = Vec::new();
    for path in dropped_paths {
        if path.is_dir() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            let mut dir_images: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|entry_path| entry_path.is_file() && is_supported_image_path(entry_path))
                .collect();
            dir_images.sort_by(|a, b| {
                let a_name = a
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase());
                let b_name = b
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase());
                a_name.cmp(&b_name).then_with(|| a.cmp(b))
            });
            images.extend(dir_images);
        } else if is_supported_image_path(&path) {
            images.push(path);
        }
    }
    images
}

fn draw_drop_overlay(ctx: &Context, hovered_count: usize) {
    let rect = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("drop-overlay"),
    ));
    painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(12, 17, 26, 205));

    let frame_rect = rect.shrink(20.0);
    if frame_rect.width() <= 0.0 || frame_rect.height() <= 0.0 {
        return;
    }
    painter.rect(
        frame_rect,
        14.0,
        Color32::from_rgba_unmultiplied(25, 39, 64, 225),
        Stroke::new(2.5, ACCENT),
        egui::StrokeKind::Inside,
    );

    let icon_rect = Rect::from_center_size(
        frame_rect.center() - egui::vec2(0.0, 34.0),
        Vec2::splat(48.0),
    );
    photo_icon(&painter, icon_rect, ACCENT_TEXT);

    let heading = if hovered_count > 1 {
        format!("{hovered_count} 件の項目をドロップして画像を追加")
    } else {
        "ここにドロップして画像を追加".to_owned()
    };
    painter.text(
        frame_rect.center() + egui::vec2(0.0, 12.0),
        egui::Align2::CENTER_CENTER,
        heading,
        FontId::proportional(20.0),
        TEXT,
    );
    painter.text(
        frame_rect.center() + egui::vec2(0.0, 40.0),
        egui::Align2::CENTER_CENTER,
        "JPG / PNG / TIFF / WebP 画像・フォルダに対応",
        FontId::proportional(13.0),
        MUTED,
    );
}
