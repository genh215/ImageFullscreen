#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod settings;

use std::collections::HashMap;
use std::io::{BufRead, Seek};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Context, Key, Pos2, Rect, TextureHandle};
use image::ImageDecoder;
use image::imageops::FilterType;

const MIN_INTERVAL: Duration = Duration::from_millis(1);
const MAX_INTERVAL_SECONDS: f64 = 2_147_000.0;

struct Countdown {
    interval: Duration,
    deadline: Option<Instant>,
    remaining: Duration,
}

impl Countdown {
    fn new(interval: Duration, now: Instant) -> Self {
        Self {
            interval,
            deadline: Some(now + interval),
            remaining: interval,
        }
    }

    fn is_paused(&self) -> bool {
        self.deadline.is_none()
    }

    fn toggle_pause(&mut self, now: Instant) {
        if let Some(deadline) = self.deadline.take() {
            self.remaining = deadline.saturating_duration_since(now).max(MIN_INTERVAL);
        } else {
            self.deadline = Some(now + self.remaining);
        }
    }

    fn reset_if_running(&mut self, now: Instant) {
        if self.deadline.is_some() {
            self.remaining = self.interval;
            self.deadline = Some(now + self.interval);
        }
    }

    fn remaining_if_running(&self, now: Instant) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    fn is_due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }
}

struct SimpleRng(u64);

impl SimpleRng {
    fn from_entropy() -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};

        let mut hasher = RandomState::new().build_hasher();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as u64);
        hasher.write_u64(nanos);
        let mut seed = hasher.finish();
        if seed == 0 {
            seed = 0x9E37_79B9_7F4A_7C15;
        }
        Self(seed)
    }

    #[cfg(test)]
    fn from_seed(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, upper_exclusive: usize) -> usize {
        debug_assert!(upper_exclusive > 0);
        (self.next_u64() % (upper_exclusive as u64)) as usize
    }
}

fn build_play_order(
    len: usize,
    shuffle: bool,
    avoid_first: Option<usize>,
    rng: &mut SimpleRng,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if shuffle && len > 1 {
        for i in (1..len).rev() {
            let j = rng.next_usize(i + 1);
            order.swap(i, j);
        }
        if let Some(prev) = avoid_first
            && order[0] == prev
        {
            let swap_idx = 1 + rng.next_usize(len - 1);
            order.swap(0, swap_idx);
        }
    }
    order
}

enum PrefetchState {
    Idle,
    Loading {
        path: PathBuf,
        rx: mpsc::Receiver<Result<egui::ColorImage, String>>,
    },
    Ready {
        path: PathBuf,
        result: Result<TextureHandle, String>,
    },
}

struct ImageFullscreenApp {
    paths: Vec<PathBuf>,
    marked: Vec<bool>,
    thumbnails: HashMap<PathBuf, Option<TextureHandle>>,
    thumbnail_loading: Option<(PathBuf, mpsc::Receiver<Option<egui::ColorImage>>)>,
    interval_text: String,
    shuffle: bool,
    play_order: Vec<usize>,
    next_play_order: Option<Vec<usize>>,
    play_pos: usize,
    current_index: usize,
    texture: Option<TextureHandle>,
    prefetch: PrefetchState,
    countdown: Option<Countdown>,
    error: Option<String>,
}

impl Default for ImageFullscreenApp {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            marked: Vec::new(),
            thumbnails: HashMap::new(),
            thumbnail_loading: None,
            interval_text: "5".to_owned(),
            shuffle: false,
            play_order: Vec::new(),
            next_play_order: None,
            play_pos: 0,
            current_index: 0,
            texture: None,
            prefetch: PrefetchState::Idle,
            countdown: None,
            error: None,
        }
    }
}

impl ImageFullscreenApp {
    fn ensure_play_order(&mut self) {
        let len = self.paths.len();
        if self.play_order.len() != len {
            self.play_order = (0..len).collect();
            self.play_pos = self.current_index.min(len.saturating_sub(1));
            self.next_play_order = None;
        }
    }

    fn next_forward_path(&mut self) -> Option<PathBuf> {
        let len = self.paths.len();
        if len <= 1 {
            return None;
        }
        self.ensure_play_order();
        let next_index = if self.play_pos + 1 < len {
            self.play_order[self.play_pos + 1]
        } else if self.shuffle {
            let current = self.current_index;
            let next_order = self.next_play_order.get_or_insert_with(|| {
                let mut rng = SimpleRng::from_entropy();
                build_play_order(len, true, Some(current), &mut rng)
            });
            next_order[0]
        } else {
            self.play_order[0]
        };
        Some(self.paths[next_index].clone())
    }

    fn poll_prefetch(&mut self, ctx: &Context) {
        let next_state = match &self.prefetch {
            PrefetchState::Loading { path, rx } => match rx.try_recv() {
                Ok(result) => {
                    let texture_result = result.map(|image| {
                        ctx.load_texture("slideshow-prefetch", image, egui::TextureOptions::LINEAR)
                    });
                    Some(PrefetchState::Ready {
                        path: path.clone(),
                        result: texture_result,
                    })
                }
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(PrefetchState::Idle),
            },
            _ => None,
        };
        if let Some(state) = next_state {
            self.prefetch = state;
        }
    }

    fn schedule_next_prefetch(&mut self, ctx: &Context) {
        if self.countdown.is_none() || self.paths.len() <= 1 {
            self.prefetch = PrefetchState::Idle;
            return;
        }
        let Some(next_path) = self.next_forward_path() else {
            self.prefetch = PrefetchState::Idle;
            return;
        };
        let already_targeted = match &self.prefetch {
            PrefetchState::Loading { path, .. } | PrefetchState::Ready { path, .. } => {
                path == &next_path
            }
            PrefetchState::Idle => false,
        };
        if already_targeted {
            return;
        }

        let max_side = max_texture_side(ctx);
        let (tx, rx) = mpsc::channel();
        let thread_path = next_path.clone();
        let repaint_ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = load_color_image(&thread_path, max_side, FilterType::Lanczos3);
            if tx.send(result).is_ok() {
                repaint_ctx.request_repaint();
            }
        });
        self.prefetch = PrefetchState::Loading {
            path: next_path,
            rx,
        };
    }

    fn take_or_load_texture(
        &mut self,
        ctx: &Context,
        target_path: &Path,
    ) -> Result<TextureHandle, String> {
        self.poll_prefetch(ctx);
        match std::mem::replace(&mut self.prefetch, PrefetchState::Idle) {
            PrefetchState::Ready { path, result } if path == target_path => result,
            PrefetchState::Loading { path, rx } if path == target_path => match rx.recv() {
                Ok(result) => result.map(|image| {
                    ctx.load_texture("slideshow-image", image, egui::TextureOptions::LINEAR)
                }),
                Err(_) => load_texture(ctx, target_path),
            },
            _ => load_texture(ctx, target_path),
        }
    }

    fn start_slideshow(&mut self, ctx: &Context) {
        if self.countdown.is_some() {
            return;
        }
        if self.paths.is_empty() {
            self.error = Some("先に表示する画像を選択する。".to_owned());
            return;
        }

        let seconds = match self.interval_text.trim().parse::<f64>() {
            Ok(seconds)
                if seconds.is_finite() && seconds > 0.0 && seconds <= MAX_INTERVAL_SECONDS =>
            {
                seconds
            }
            _ => {
                self.error = Some(
                    "切り替え間隔には、0より大きい秒数を入力する（最大約24.8日）。".to_owned(),
                );
                return;
            }
        };
        let interval = Duration::from_secs_f64(seconds).max(MIN_INTERVAL);

        let mut rng = SimpleRng::from_entropy();
        let play_order = build_play_order(self.paths.len(), self.shuffle, None, &mut rng);
        let first_index = play_order[0];

        match load_texture(ctx, &self.paths[first_index]) {
            Ok(texture) => {
                self.texture = Some(texture);
                self.play_order = play_order;
                self.next_play_order = None;
                self.play_pos = 0;
                self.current_index = first_index;
                self.prefetch = PrefetchState::Idle;
                self.countdown = Some(Countdown::new(interval, Instant::now()));
                self.error = None;
                self.schedule_next_prefetch(ctx);
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn change_image(&mut self, ctx: &Context, forward: bool) {
        let len = self.paths.len();
        if len == 0 {
            return;
        }
        if len == 1 {
            if let Some(countdown) = &mut self.countdown {
                countdown.reset_if_running(Instant::now());
            }
            return;
        }

        self.ensure_play_order();
        let (next_order, next_pos) = if forward {
            if self.play_pos + 1 < len {
                (None, self.play_pos + 1)
            } else if self.shuffle {
                let current = self.current_index;
                let order = self.next_play_order.take().unwrap_or_else(|| {
                    let mut rng = SimpleRng::from_entropy();
                    build_play_order(len, true, Some(current), &mut rng)
                });
                (Some(order), 0)
            } else {
                (None, 0)
            }
        } else {
            (None, (self.play_pos + len - 1) % len)
        };

        let next_index = match &next_order {
            Some(order) => order[next_pos],
            None => self.play_order[next_pos],
        };
        let target_path = self.paths[next_index].clone();

        match self.take_or_load_texture(ctx, &target_path) {
            Ok(texture) => {
                if let Some(order) = next_order {
                    self.play_order = order;
                }
                self.play_pos = next_pos;
                self.current_index = next_index;
                self.texture = Some(texture);
                if let Some(countdown) = &mut self.countdown {
                    countdown.reset_if_running(Instant::now());
                }
                self.schedule_next_prefetch(ctx);
                ctx.request_repaint();
            }
            Err(error) => {
                self.error = Some(error);
                self.return_to_settings(ctx);
            }
        }
    }

    fn return_to_settings(&mut self, ctx: &Context) {
        self.texture = None;
        self.prefetch = PrefetchState::Idle;
        self.play_order.clear();
        self.next_play_order = None;
        self.play_pos = 0;
        self.countdown = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        ctx.set_cursor_icon(egui::CursorIcon::Default);
        ctx.request_repaint();
    }

    fn handle_input_and_timer(&mut self, ctx: &Context) {
        let keys = ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        ..
                    } => Some(*key),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });

        for key in keys {
            if key == Key::Escape {
                if self.countdown.is_some() {
                    self.return_to_settings(ctx);
                } else if !ctx.text_edit_focused() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                return;
            }
            if self.countdown.is_none() {
                continue;
            }
            match key {
                Key::Space => {
                    if let Some(countdown) = &mut self.countdown {
                        countdown.toggle_pause(Instant::now());
                    }
                    ctx.request_repaint();
                }
                Key::ArrowLeft | Key::ArrowUp => self.change_image(ctx, false),
                Key::ArrowRight | Key::ArrowDown => self.change_image(ctx, true),
                _ => {}
            }
        }

        if self.countdown.is_none() {
            self.handle_dropped_files(ctx);
            return;
        }

        self.poll_prefetch(ctx);

        let now = Instant::now();
        if self
            .countdown
            .as_ref()
            .is_some_and(|countdown| countdown.is_due(now))
        {
            self.change_image(ctx, true);
        }
        if let Some(remaining) = self
            .countdown
            .as_ref()
            .and_then(|countdown| countdown.remaining_if_running(Instant::now()))
        {
            ctx.request_repaint_after(remaining.max(MIN_INTERVAL));
        }
    }

    fn slideshow_ui(&self, ui: &mut egui::Ui) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(0))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                if let Some(texture) = &self.texture {
                    let image_rect = fitted_rect(rect, texture.size_vec2());
                    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                    ui.painter()
                        .image(texture.id(), image_rect, uv, Color32::WHITE);
                }
                if self.countdown.as_ref().is_some_and(Countdown::is_paused) {
                    let label = ui.painter().layout_no_wrap(
                        "一時停止中  ·  Space で再開".to_owned(),
                        egui::FontId::proportional(15.0),
                        Color32::WHITE,
                    );
                    let label_rect = Rect::from_min_size(
                        rect.min + egui::vec2(18.0, 18.0),
                        label.size() + egui::vec2(44.0, 20.0),
                    );
                    ui.painter()
                        .rect_filled(label_rect, 8.0, Color32::from_black_alpha(215));
                    let bar_top = label_rect.center().y - 6.0;
                    for x in [label_rect.left() + 14.0, label_rect.left() + 21.0] {
                        ui.painter().rect_filled(
                            Rect::from_min_size(Pos2::new(x, bar_top), egui::vec2(3.0, 12.0)),
                            1.0,
                            Color32::WHITE,
                        );
                    }
                    ui.painter().galley(
                        label_rect.min + egui::vec2(33.0, 10.0),
                        label,
                        Color32::WHITE,
                    );
                }
            });
    }
}

impl eframe::App for ImageFullscreenApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_input_and_timer(&ctx);
        if self.countdown.is_some() {
            self.slideshow_ui(ui);
        } else {
            self.settings_ui(ui);
        }
    }
}

fn fitted_rect(available: Rect, image_size: egui::Vec2) -> Rect {
    if available.width() <= 0.0
        || available.height() <= 0.0
        || image_size.x <= 0.0
        || image_size.y <= 0.0
    {
        return Rect::from_center_size(available.center(), egui::Vec2::ZERO);
    }
    let scale = (available.width() / image_size.x).min(available.height() / image_size.y);
    Rect::from_center_size(available.center(), image_size * scale)
}

fn max_texture_side(ctx: &Context) -> u32 {
    ctx.input(|input| input.max_texture_side)
        .max(1)
        .min(u32::MAX as usize) as u32
}

fn load_color_image(
    path: &Path,
    max_side: u32,
    filter: FilterType,
) -> Result<egui::ColorImage, String> {
    let load = || -> Result<egui::ColorImage, Box<dyn std::error::Error>> {
        let reader = image::ImageReader::open(path)?.with_guessed_format()?;
        decode_color_image_with_filter(reader, max_side, filter)
    };
    load().map_err(|error| format!("画像を読み込めなかった。\n{}\n{}", path.display(), error))
}

fn load_texture(ctx: &Context, path: &Path) -> Result<TextureHandle, String> {
    let image = load_color_image(path, max_texture_side(ctx), FilterType::Lanczos3)?;
    Ok(ctx.load_texture("slideshow-image", image, egui::TextureOptions::LINEAR))
}

#[cfg(test)]
fn decode_color_image<R: BufRead + Seek>(
    reader: image::ImageReader<R>,
    max_side: u32,
) -> Result<egui::ColorImage, Box<dyn std::error::Error>> {
    decode_color_image_with_filter(reader, max_side, FilterType::Lanczos3)
}

fn decode_color_image_with_filter<R: BufRead + Seek>(
    reader: image::ImageReader<R>,
    max_side: u32,
    filter: FilterType,
) -> Result<egui::ColorImage, Box<dyn std::error::Error>> {
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation().ok();
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    if image.width() > max_side || image.height() > max_side {
        image = image.resize(max_side, max_side, filter);
    }
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    ))
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([860.0, 720.0])
            .with_min_inner_size([600.0, 540.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "画像フルスクリーン表示",
        options,
        Box::new(|creation_context| {
            settings::configure_theme(&creation_context.egui_ctx);
            Ok(Box::new(ImageFullscreenApp::default()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Arc;

    #[derive(Debug)]
    struct TestDroppedFile(PathBuf);

    impl egui::DroppedFile for TestDroppedFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|error| error.to_string())
        }
    }

    fn send_dropped_files(ctx: &Context, app: &mut ImageFullscreenApp, paths: Vec<PathBuf>) {
        let dropped_files = paths
            .into_iter()
            .map(|path| Arc::new(TestDroppedFile(path)) as egui::DroppedFileHandle)
            .collect();
        let input = egui::RawInput {
            dropped_files,
            ..Default::default()
        };
        let mut output = ctx.run_pass(input, |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();
    }

    #[test]
    fn adding_and_removing_images_preserves_order() {
        let mut app = ImageFullscreenApp::default();
        let first = PathBuf::from("first.jpg");
        let second = PathBuf::from("second.png");
        let third = PathBuf::from("third.jpg");
        app.add_paths(vec![first.clone(), second.clone()]);
        app.marked[1] = true;
        app.add_paths(vec![second, third.clone()]);
        assert_eq!(
            app.paths,
            vec![first.clone(), PathBuf::from("second.png"), third.clone()]
        );
        assert_eq!(app.marked, vec![false, true, false]);

        app.remove_marked();
        assert_eq!(app.paths, vec![first, third]);
        assert_eq!(app.marked, vec![false, false]);
    }

    fn send_key(
        ctx: &Context,
        app: &mut ImageFullscreenApp,
        key: Key,
        pressed: bool,
        repeat: bool,
    ) {
        let event = egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat,
            modifiers: egui::Modifiers::default(),
        };
        let input = egui::RawInput {
            events: vec![event],
            ..Default::default()
        };
        let mut output = ctx.run_pass(input, |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();
    }

    #[test]
    fn escape_returns_to_settings_from_running_or_paused_slideshow() {
        for paused in [false, true] {
            let ctx = Context::default();
            let now = Instant::now();
            let mut countdown = Countdown::new(Duration::from_secs(5), now);
            if paused {
                countdown.toggle_pause(now);
            } else {
                countdown.deadline = Some(now - Duration::from_millis(1));
            }
            let paths = vec![PathBuf::from("first.jpg"), PathBuf::from("second.png")];
            let texture = ctx.load_texture(
                "test-image",
                egui::ColorImage::filled([1, 1], Color32::WHITE),
                egui::TextureOptions::LINEAR,
            );
            let mut app = ImageFullscreenApp {
                paths: paths.clone(),
                marked: vec![true, false],
                interval_text: "4.5".to_owned(),
                current_index: 1,
                texture: Some(texture),
                countdown: Some(countdown),
                ..Default::default()
            };
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            };

            let mut output = ctx.run_pass(input, |ctx| app.handle_input_and_timer(ctx));
            output.textures_delta.clear();
            assert!(app.countdown.is_none());
            assert!(app.texture.is_none());
            assert_eq!(app.paths, paths);
            assert_eq!(app.marked, vec![true, false]);
            assert_eq!(app.interval_text, "4.5");
            assert_eq!(app.current_index, 1);
            assert_eq!(
                output.platform_output.cursor_icon,
                egui::CursorIcon::Default
            );
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            assert!(
                commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::Fullscreen(false)))
            );
            assert!(
                !commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
            );
        }
    }

    #[test]
    fn escape_from_settings_still_closes_the_app() {
        let ctx = Context::default();
        let mut app = ImageFullscreenApp::default();
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        };
        let mut output = ctx.run_pass(input, |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
        );
    }

    #[test]
    fn space_repeat_does_not_resume_a_paused_slideshow() {
        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            countdown: Some(Countdown::new(Duration::from_secs(60), Instant::now())),
            ..Default::default()
        };
        send_key(&ctx, &mut app, Key::Space, true, false);
        assert!(app.countdown.as_ref().unwrap().is_paused());
        send_key(&ctx, &mut app, Key::Space, true, true);
        assert!(app.countdown.as_ref().unwrap().is_paused());
        send_key(&ctx, &mut app, Key::Space, false, false);
        send_key(&ctx, &mut app, Key::Space, true, false);
        assert!(!app.countdown.as_ref().unwrap().is_paused());
    }

    #[test]
    fn real_files_support_pause_navigation_and_automatic_switching() {
        struct Fixtures(PathBuf);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("first.jpg"));
                let _ = std::fs::remove_file(self.0.join("second.png"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "imagefullscreen-test-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let fixtures = Fixtures(dir);
        let first = fixtures.0.join("first.jpg");
        let second = fixtures.0.join("second.png");
        image::RgbImage::from_pixel(8, 4, image::Rgb([220, 30, 30]))
            .save(&first)
            .unwrap();
        image::RgbaImage::from_pixel(4, 8, image::Rgba([20, 50, 220, 128]))
            .save(&second)
            .unwrap();

        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            paths: vec![first, second],
            marked: vec![false, false],
            interval_text: "60".to_owned(),
            ..Default::default()
        };
        let mut output = ctx.run_pass(Default::default(), |ctx| app.start_slideshow(ctx));
        output.textures_delta.clear();
        assert!(app.texture.is_some());
        send_key(&ctx, &mut app, Key::Space, true, false);
        send_key(&ctx, &mut app, Key::ArrowRight, true, false);
        assert_eq!(app.current_index, 1);
        assert!(app.countdown.as_ref().unwrap().is_paused());

        send_key(&ctx, &mut app, Key::Space, false, false);
        send_key(&ctx, &mut app, Key::Space, true, false);
        app.countdown.as_mut().unwrap().deadline = Some(Instant::now() - Duration::from_millis(1));
        let mut output = ctx.run_pass(Default::default(), |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();
        assert_eq!(app.current_index, 0);
        assert!(!app.countdown.as_ref().unwrap().is_paused());
    }

    #[test]
    fn supported_formats_decode_with_expected_dimensions() {
        for (image, format, alpha) in [
            (
                image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                    8,
                    4,
                    image::Rgb([220, 30, 30]),
                )),
                image::ImageFormat::Jpeg,
                255,
            ),
            (
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    8,
                    4,
                    image::Rgba([20, 50, 220, 128]),
                )),
                image::ImageFormat::Png,
                128,
            ),
            (
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    8,
                    4,
                    image::Rgba([40, 180, 90, 128]),
                )),
                image::ImageFormat::Tiff,
                128,
            ),
            (
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    8,
                    4,
                    image::Rgba([200, 160, 30, 128]),
                )),
                image::ImageFormat::WebP,
                128,
            ),
        ] {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            bytes.set_position(0);
            let reader = image::ImageReader::new(bytes)
                .with_guessed_format()
                .unwrap();
            let decoded = decode_color_image(reader, 2).unwrap();
            assert_eq!(decoded.size, [2, 1]);
            assert!(decoded.pixels.iter().all(|pixel| pixel.a() == alpha));
        }
    }

    #[test]
    fn portrait_image_fits_inside_landscape_screen() {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0));
        let image = fitted_rect(screen, egui::vec2(400.0, 800.0));
        assert_eq!(image.width(), 540.0);
        assert_eq!(image.height(), 1080.0);
        assert_eq!(image.center(), screen.center());
    }

    #[test]
    fn pause_preserves_remaining_time_until_resume() {
        let start = Instant::now();
        let mut clock = Countdown::new(Duration::from_secs(10), start);
        clock.toggle_pause(start + Duration::from_secs(3));
        assert!(clock.is_paused());
        assert!(!clock.is_due(start + Duration::from_secs(100)));

        clock.toggle_pause(start + Duration::from_secs(100));
        assert_eq!(
            clock.remaining_if_running(start + Duration::from_secs(106)),
            Some(Duration::from_secs(1))
        );
        assert!(clock.is_due(start + Duration::from_secs(107)));
    }

    #[test]
    fn manual_change_keeps_paused_clock_stopped() {
        let start = Instant::now();
        let mut clock = Countdown::new(Duration::from_secs(5), start);
        clock.toggle_pause(start + Duration::from_secs(2));
        clock.reset_if_running(start + Duration::from_secs(20));
        assert!(clock.is_paused());
        clock.toggle_pause(start + Duration::from_secs(20));
        assert_eq!(
            clock.remaining_if_running(start + Duration::from_secs(20)),
            Some(Duration::from_secs(3))
        );
    }

    #[test]
    fn manual_change_restarts_running_interval() {
        let start = Instant::now();
        let mut clock = Countdown::new(Duration::from_secs(5), start);
        clock.reset_if_running(start + Duration::from_secs(4));
        assert!(!clock.is_due(start + Duration::from_secs(5)));
        assert!(clock.is_due(start + Duration::from_secs(9)));
    }

    #[test]
    fn dropping_supported_files_adds_images_and_ignores_unsupported() {
        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            error: Some("前回のエラー".to_owned()),
            ..Default::default()
        };
        let first = PathBuf::from("photo.JPG");
        let unsupported = PathBuf::from("readme.txt");
        let second = PathBuf::from("diagram.png");
        let third = PathBuf::from("camera.jpeg");
        let fourth = PathBuf::from("scan.tif");
        let fifth = PathBuf::from("archive.TIFF");
        let sixth = PathBuf::from("sticker.webp");
        send_dropped_files(
            &ctx,
            &mut app,
            vec![
                first.clone(),
                unsupported,
                second.clone(),
                first.clone(),
                third.clone(),
                fourth.clone(),
                fifth.clone(),
                sixth.clone(),
            ],
        );

        assert_eq!(app.paths, vec![first, second, third, fourth, fifth, sixth]);
        assert_eq!(app.marked, vec![false; 6]);
        assert!(app.error.is_none());
    }

    #[test]
    fn dropping_only_unsupported_files_sets_error_without_changing_list() {
        let ctx = Context::default();
        let existing = PathBuf::from("existing.png");
        let mut app = ImageFullscreenApp {
            paths: vec![existing.clone()],
            marked: vec![true],
            ..Default::default()
        };
        send_dropped_files(
            &ctx,
            &mut app,
            vec![PathBuf::from("notes.txt"), PathBuf::from("icon.bmp")],
        );

        assert_eq!(app.paths, vec![existing]);
        assert_eq!(app.marked, vec![true]);
        assert!(app.error.is_some());
    }

    #[test]
    fn dropping_folder_collects_sorted_supported_images_from_top_level() {
        struct Fixtures(PathBuf);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "imagefullscreen-drop-test-{}-{stamp}",
            std::process::id()
        ));
        let sub = dir.join("nested");
        std::fs::create_dir_all(&sub).unwrap();
        let fixtures = Fixtures(dir.clone());

        let img_c = fixtures.0.join("c.webp");
        let img_b = fixtures.0.join("b.png");
        let img_a = fixtures.0.join("A.JPG");
        let img_d = fixtures.0.join("d.tif");
        let note = fixtures.0.join("note.txt");
        let nested_img = sub.join("nested.png");
        std::fs::write(&img_c, b"webp").unwrap();
        std::fs::write(&img_b, b"png").unwrap();
        std::fs::write(&img_a, b"jpg").unwrap();
        std::fs::write(&img_d, b"tif").unwrap();
        std::fs::write(&note, b"txt").unwrap();
        std::fs::write(&nested_img, b"png").unwrap();

        let ctx = Context::default();
        let mut app = ImageFullscreenApp::default();
        send_dropped_files(&ctx, &mut app, vec![dir]);

        assert_eq!(app.paths, vec![img_a, img_b, img_c, img_d]);
        assert_eq!(app.marked, vec![false; 4]);
        assert!(app.error.is_none());
    }

    #[test]
    fn dropping_files_during_slideshow_is_ignored() {
        let ctx = Context::default();
        let existing = PathBuf::from("first.jpg");
        let mut app = ImageFullscreenApp {
            paths: vec![existing.clone()],
            marked: vec![false],
            countdown: Some(Countdown::new(Duration::from_secs(60), Instant::now())),
            ..Default::default()
        };
        send_dropped_files(&ctx, &mut app, vec![PathBuf::from("second.png")]);

        assert_eq!(app.paths, vec![existing]);
        assert!(app.error.is_none());
    }

    #[test]
    fn settings_ui_fits_within_viewport_without_overflow() {
        for size in [egui::vec2(860.0, 720.0), egui::vec2(600.0, 540.0)] {
            for with_paths in [false, true] {
                let ctx = Context::default();
                settings::configure_theme(&ctx);
                let mut app = ImageFullscreenApp::default();
                if with_paths {
                    app.add_paths(vec![PathBuf::from("a.webp"), PathBuf::from("b.tif")]);
                }
                let screen_rect = Rect::from_min_size(Pos2::ZERO, size);
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen_rect),
                        events: vec![egui::Event::PointerMoved(screen_rect.center())],
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| app.settings_ui(ui));
                    output.textures_delta.clear();
                    let used = ctx.globally_used_rect();
                    assert!(
                        used.bottom() <= screen_rect.bottom() + 1.0,
                        "settings_ui overflowed vertically at {size:?} (with_paths={with_paths}): used={used:?}, screen={screen_rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn hovering_files_renders_settings_ui_with_overlay() {
        let ctx = Context::default();
        settings::configure_theme(&ctx);
        let mut app = ImageFullscreenApp::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(860.0, 720.0))),
            hovered_files: vec![
                egui::HoveredFile {
                    path: Some(PathBuf::from("a.jpg")),
                    ..Default::default()
                },
                egui::HoveredFile {
                    path: Some(PathBuf::from("b.png")),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.settings_ui(ui));
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn single_image_does_not_reload_on_interval_tick() {
        struct Fixtures(PathBuf);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "imagefullscreen-single-test-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let fixtures = Fixtures(dir);
        let only = fixtures.0.join("only.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]))
            .save(&only)
            .unwrap();

        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            paths: vec![only.clone()],
            marked: vec![false],
            interval_text: "60".to_owned(),
            ..Default::default()
        };
        let mut output = ctx.run_pass(Default::default(), |ctx| app.start_slideshow(ctx));
        output.textures_delta.clear();
        assert!(app.texture.is_some());

        // Remove the source file: a single-image slideshow should not hit disk again.
        std::fs::remove_file(&only).unwrap();
        app.countdown.as_mut().unwrap().deadline = Some(Instant::now() - Duration::from_millis(1));
        let mut output = ctx.run_pass(Default::default(), |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();

        assert!(app.countdown.is_some());
        assert!(app.error.is_none());
        assert_eq!(app.current_index, 0);
    }

    #[test]
    fn prefetch_prepares_wraparound_image_before_switching_to_first() {
        struct Fixtures(PathBuf);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "imagefullscreen-prefetch-test-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let fixtures = Fixtures(dir);
        let first = fixtures.0.join("first.png");
        let second = fixtures.0.join("second.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 10, 10, 255]))
            .save(&first)
            .unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 10, 200, 255]))
            .save(&second)
            .unwrap();

        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            paths: vec![first.clone(), second],
            marked: vec![false, false],
            interval_text: "60".to_owned(),
            ..Default::default()
        };
        let mut output = ctx.run_pass(Default::default(), |ctx| app.start_slideshow(ctx));
        output.textures_delta.clear();

        // Advance to the last image (index 1); this schedules prefetching index 0.
        send_key(&ctx, &mut app, Key::ArrowRight, true, false);
        assert_eq!(app.current_index, 1);

        // Wait until the background prefetch of index 0 finishes and becomes Ready.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(&app.prefetch, PrefetchState::Ready { path, .. } if path == &first) {
            assert!(Instant::now() < deadline, "prefetch did not complete in time");
            std::thread::sleep(Duration::from_millis(5));
            let mut output = ctx.run_pass(Default::default(), |ctx| app.poll_prefetch(ctx));
            output.textures_delta.clear();
        }

        // Delete the file on disk to prove the wraparound uses the prefetched texture without I/O.
        std::fs::remove_file(&first).unwrap();
        app.countdown.as_mut().unwrap().deadline = Some(Instant::now() - Duration::from_millis(1));
        let mut output = ctx.run_pass(Default::default(), |ctx| app.handle_input_and_timer(ctx));
        output.textures_delta.clear();

        assert_eq!(app.current_index, 0);
        assert!(app.countdown.is_some());
        assert!(app.error.is_none());
    }

    #[test]
    fn shuffle_order_contains_all_indices_and_avoids_repeating_across_cycles() {
        let mut rng = SimpleRng::from_seed(42);
        let mut saw_non_sequential = false;
        for last in 0..5 {
            let order = build_play_order(5, true, Some(last), &mut rng);
            assert_eq!(order.len(), 5);
            assert_ne!(order[0], last);
            if order != vec![0, 1, 2, 3, 4] {
                saw_non_sequential = true;
            }
            let mut sorted = order;
            sorted.sort();
            assert_eq!(sorted, vec![0, 1, 2, 3, 4]);
        }
        assert!(saw_non_sequential);
    }

    #[test]
    fn shuffle_slideshow_visits_all_images_and_avoids_boundary_repeat() {
        struct Fixtures(PathBuf);
        impl Drop for Fixtures {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "imagefullscreen-shuffle-test-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let fixtures = Fixtures(dir);
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = fixtures.0.join(format!("img_{i}.png"));
                image::RgbaImage::from_pixel(4, 4, image::Rgba([i as u8 * 60, 100, 150, 255]))
                    .save(&p)
                    .unwrap();
                p
            })
            .collect();

        let ctx = Context::default();
        let mut app = ImageFullscreenApp {
            paths,
            marked: vec![false; 3],
            interval_text: "60".to_owned(),
            shuffle: true,
            ..Default::default()
        };
        let mut output = ctx.run_pass(Default::default(), |ctx| app.start_slideshow(ctx));
        output.textures_delta.clear();

        let mut first_cycle = vec![app.current_index];
        for _ in 0..2 {
            send_key(&ctx, &mut app, Key::ArrowRight, true, false);
            send_key(&ctx, &mut app, Key::ArrowRight, false, false);
            first_cycle.push(app.current_index);
        }
        let last_of_first_cycle = *first_cycle.last().unwrap();
        let prev_of_first_cycle = first_cycle[1];
        let mut sorted = first_cycle;
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2]);

        // Going backward should return to the previous image in the current shuffled order.
        send_key(&ctx, &mut app, Key::ArrowLeft, true, false);
        send_key(&ctx, &mut app, Key::ArrowLeft, false, false);
        assert_eq!(app.current_index, prev_of_first_cycle);

        // Return to the end of the cycle, then cross into the next cycle without repeating.
        send_key(&ctx, &mut app, Key::ArrowRight, true, false);
        send_key(&ctx, &mut app, Key::ArrowRight, false, false);
        assert_eq!(app.current_index, last_of_first_cycle);
        send_key(&ctx, &mut app, Key::ArrowRight, true, false);
        send_key(&ctx, &mut app, Key::ArrowRight, false, false);
        assert_ne!(app.current_index, last_of_first_cycle);
        assert_eq!(app.play_pos, 0);
    }

    #[test]
    fn fitted_rect_handles_zero_dimensions_without_nan() {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0));
        let zero_img = fitted_rect(screen, egui::Vec2::ZERO);
        assert!(zero_img.width().is_finite() && zero_img.height().is_finite());
        assert_eq!(zero_img.size(), egui::Vec2::ZERO);

        let zero_screen = Rect::from_min_size(Pos2::ZERO, egui::Vec2::ZERO);
        let rect = fitted_rect(zero_screen, egui::vec2(400.0, 300.0));
        assert!(rect.width().is_finite() && rect.height().is_finite());
        assert_eq!(rect.size(), egui::Vec2::ZERO);
    }

    #[cfg(windows)]
    #[test]
    fn adding_paths_deduplicates_case_insensitively_on_windows() {
        let mut app = ImageFullscreenApp::default();
        app.add_paths(vec![
            PathBuf::from(r"C:\Photos\Sample.JPG"),
            PathBuf::from(r"c:\photos\sample.jpg"),
        ]);
        assert_eq!(app.paths, vec![PathBuf::from(r"C:\Photos\Sample.JPG")]);
    }
}
