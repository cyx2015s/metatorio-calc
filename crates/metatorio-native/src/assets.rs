//! A cache belongs to one document revision or Factorio catalog. A worker
//! can finish after a switch but cannot fill the next revision's cache.
use egui::{ColorImage, TextureHandle, Ui};
use metatorio_games::AssetKey;
use metatorio_workspace::DocumentHost;
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
};
use tokio::runtime::Handle;

pub(crate) struct Icons {
    host: Arc<DocumentHost>,
    workers: Handle,
    game: String,
    scope: String,
    entries: HashMap<AssetKey, (u64, Option<TextureHandle>)>,
    pending: usize,
    tx: mpsc::Sender<(AssetKey, Option<ColorImage>)>,
    rx: mpsc::Receiver<(AssetKey, Option<ColorImage>)>,
}

impl Icons {
    pub fn new(host: &Arc<DocumentHost>, workers: &Handle, game: &str, scope: &str) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            host: host.clone(),
            workers: workers.clone(),
            game: game.into(),
            scope: scope.into(),
            entries: HashMap::new(),
            pending: 0,
            tx,
            rx,
        }
    }

    #[cfg(feature = "workspace")]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub fn show(&mut self, ui: &mut Ui, key: &AssetKey) {
        let size = egui::Vec2::splat(ui.spacing().icon_width);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        self.paint(ui, rect, key);
    }

    pub fn paint(&mut self, ui: &Ui, rect: egui::Rect, key: &AssetKey) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        let pass = ui.ctx().cumulative_pass_nr();
        for (key, image) in self.rx.try_iter() {
            self.pending -= 1;
            if let Some(image) = image {
                let texture =
                    ui.ctx()
                        .load_texture("game asset", image, egui::TextureOptions::LINEAR);
                self.entries.insert(key, (pass, Some(texture)));
            }
        }
        if let Some((used, icon)) = self.entries.get_mut(key) {
            *used = pass;
            if let Some(icon) = icon {
                let size = icon.size_vec2();
                let scaled = size * (rect.size() / size).min_elem();
                egui::Image::new((icon.id(), scaled))
                    .paint_at(ui, egui::Rect::from_center_size(rect.center(), scaled));
            }
            return;
        }
        // Flinging through a long picker must not enqueue its whole catalog.
        if self.pending >= 8 {
            return;
        }
        let (host, tx, ctx) = (self.host.clone(), self.tx.clone(), ui.ctx().clone());
        let (game, scope, key) = (self.game.clone(), self.scope.clone(), key.clone());
        // Keep visible and recently used textures, not every item the
        // user has ever scrolled past in a long-running installation.
        if self.entries.len() >= 256 && self.pending == 0 {
            self.entries
                .retain(|_, (used, _)| pass.saturating_sub(*used) <= 1);
        }
        self.entries.insert(key.clone(), (pass, None));
        self.pending += 1;
        self.workers.spawn_blocking(move || {
            let image = host
                .asset(&game, &scope, &key)
                .ok()
                .flatten()
                .and_then(decode);
            if tx.send((key, image)).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

fn decode(bytes: Vec<u8>) -> Option<ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if !(1..=1024).contains(&info.width) || !(1..=1024).contains(&info.height) {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let size = [frame.width as usize, frame.height as usize];
    let data = &pixels[..frame.buffer_size()];
    Some(match frame.color_type {
        png::ColorType::Rgba => ColorImage::from_rgba_unmultiplied(size, data),
        png::ColorType::Rgb => ColorImage::from_rgb(size, data),
        png::ColorType::Grayscale => ColorImage::from_gray(size, data),
        png::ColorType::GrayscaleAlpha => {
            let rgba: Vec<_> = data
                .chunks_exact(2)
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect();
            ColorImage::from_rgba_unmultiplied(size, &rgba)
        }
        png::ColorType::Indexed => return None,
    })
}
