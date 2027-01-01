//! Progressive background image loading for the main window.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{BackgroundExecutor, Context, RenderImage};
use image::metadata::Orientation;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, JpegScale};

use crate::theme;

use super::RinView;

const STAGE_EDGES: [u32; 3] = [64, 256, 1024];
const MAX_BACKGROUND_EDGE: u32 = 3840;
const STAGE_HOLD: Duration = Duration::from_millis(80);
const JPEG_SCALES: [JpegScale; 7] = [
    JpegScale::Eighth,
    JpegScale::Quarter,
    JpegScale::ThreeEighths,
    JpegScale::Half,
    JpegScale::FiveEighths,
    JpegScale::ThreeQuarters,
    JpegScale::SevenEighths,
];

/// One decoded background level delivered from the loader.
pub(super) struct BackgroundStage {
    pub(super) image: Arc<RenderImage>,
    pub(super) accent: Option<theme::BackgroundAccent>,
    pub(super) first: bool,
}

/// Displayed background image and cancellation state for one window.
#[derive(Default)]
pub(super) struct BackgroundState {
    pub(super) current: Option<Arc<RenderImage>>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
}

impl RinView {
    pub(super) fn start_background_load(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        let blur = self.appearance.background_blur;
        self.start_background_load_with(path, blur, false, cx);
    }

    /// Reloads the current background with its new blur while keeping the old image visible.
    pub(super) fn reload_background(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        let blur = self.appearance.background_blur;
        self.start_background_load_with(path, blur, true, cx);
    }

    fn start_background_load_with(
        &mut self,
        path: PathBuf,
        blur: f32,
        keep_current: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(cancel) = self.background.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if !keep_current {
            self.background.current = None;
        }
        self.background.generation = self.background.generation.wrapping_add(1);
        let generation = self.background.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.background.cancel = Some(Arc::clone(&cancel));
        let (sender, receiver) = async_channel::unbounded();
        let executor = cx.background_executor().clone();
        executor
            .clone()
            .spawn(async move {
                if let Err(error) = load_stages(path, blur, cancel, executor, sender).await {
                    eprintln!("rin: cannot load background image: {error}");
                }
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(stage) = receiver.recv().await {
                let Ok(keep_going) = this.update(cx, |view, cx| {
                    view.apply_background_stage(generation, stage, cx)
                }) else {
                    break;
                };
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn stop_background_load(&mut self) {
        if let Some(cancel) = self.background.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.background.current = None;
        self.background.generation = self.background.generation.wrapping_add(1);
    }

    fn apply_background_stage(
        &mut self,
        generation: u64,
        stage: BackgroundStage,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if generation != self.background.generation {
            return false;
        }
        self.background.current = Some(stage.image);
        if stage.first && self.appearance.background_accent != stage.accent {
            self.appearance.background_accent = stage.accent;
            self.apply_theme(self.appearance.dark, cx);
        } else {
            cx.notify();
        }
        true
    }
}

async fn load_stages(
    path: PathBuf,
    blur: f32,
    cancel: Arc<AtomicBool>,
    executor: BackgroundExecutor,
    sender: async_channel::Sender<BackgroundStage>,
) -> Result<(), String> {
    let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let format = image::guess_format(&bytes).map_err(|error| error.to_string())?;
    if format == ImageFormat::Jpeg
        && load_jpeg(&bytes, blur, &cancel, &executor, &sender)
            .await
            .is_ok()
    {
        return Ok(());
    }
    load_static(bytes, blur, cancel, executor, sender).await
}

async fn load_jpeg(
    bytes: &[u8],
    blur: f32,
    cancel: &Arc<AtomicBool>,
    executor: &BackgroundExecutor,
    sender: &async_channel::Sender<BackgroundStage>,
) -> Result<(), String> {
    let options = DecoderOptions::new_fast()
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|error| error.to_string())?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| "JPEG dimensions unavailable".to_owned())?;
    let width = u32::try_from(width).map_err(|_| "JPEG width out of range".to_owned())?;
    let height = u32::try_from(height).map_err(|_| "JPEG height out of range".to_owned())?;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let orientation = decoder
        .exif()
        .and_then(|exif| Orientation::from_exif_chunk(exif))
        .unwrap_or(Orientation::NoTransforms);
    let input = decoder.input_colorspace().unwrap_or(ColorSpace::RGB);
    let output = if input == ColorSpace::Luma {
        ColorSpace::Luma
    } else {
        ColorSpace::RGB
    };
    let options = decoder.options().jpeg_set_out_colorspace(output);
    decoder.set_options(options);
    let targets = stage_targets(width, height);
    let count = targets.len();
    let mut cached_frame: Option<DynamicImage> = None;
    let mut decoded_long = 0_u32;
    for (index, edge) in targets.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if cached_frame.is_none() || decoded_long < edge {
            let frame = jpeg_frame(&mut decoder, edge, output, orientation)?;
            decoded_long = frame.width().max(frame.height());
            cached_frame = Some(frame);
        }
        let first = index == 0;
        let last = index + 1 == count;
        let image = cached_frame
            .as_ref()
            .ok_or_else(|| "JPEG frame missing".to_owned())?;
        let accent = if first {
            theme::background_accent(image)
        } else {
            None
        };
        let stage = BackgroundStage {
            image: build_render_image(image, edge, blur),
            accent,
            first,
        };
        if sender.send(stage).await.is_err() {
            return Ok(());
        }
        if !last {
            executor.timer(STAGE_HOLD).await;
        }
    }
    Ok(())
}

fn jpeg_frame(
    decoder: &mut JpegDecoder<ZCursor<&[u8]>>,
    edge: u32,
    output: ColorSpace,
    orientation: Orientation,
) -> Result<DynamicImage, String> {
    let edge_usize = usize::try_from(edge).unwrap_or(usize::MAX);
    let scale = JPEG_SCALES.into_iter().find(|&scale| {
        decoder
            .scaled_dimensions(scale)
            .is_some_and(|(width, height)| width.max(height) >= edge_usize)
    });
    let (width, height, buffer_size) = if let Some(scale) = scale {
        let dims = decoder
            .scaled_dimensions(scale)
            .ok_or_else(|| "JPEG scale unavailable".to_owned())?;
        let size = decoder
            .scaled_output_buffer_size(scale)
            .ok_or_else(|| "JPEG output too large".to_owned())?;
        (dims.0, dims.1, size)
    } else {
        let dims = decoder
            .dimensions()
            .ok_or_else(|| "JPEG dimensions unavailable".to_owned())?;
        let size = decoder
            .output_buffer_size()
            .ok_or_else(|| "JPEG output too large".to_owned())?;
        (dims.0, dims.1, size)
    };
    let mut buffer = vec![0_u8; buffer_size];
    if let Some(scale) = scale {
        decoder
            .decode_scaled_into(scale, &mut buffer)
            .map_err(|error| error.to_string())?;
    } else {
        decoder
            .decode_into(&mut buffer)
            .map_err(|error| error.to_string())?;
    }
    let width = u32::try_from(width).map_err(|_| "JPEG width out of range".to_owned())?;
    let height = u32::try_from(height).map_err(|_| "JPEG height out of range".to_owned())?;
    let mut frame = if output == ColorSpace::Luma {
        let gray = image::GrayImage::from_raw(width, height, buffer)
            .ok_or_else(|| "JPEG buffer size mismatch".to_owned())?;
        DynamicImage::ImageLuma8(gray)
    } else {
        let rgb = image::RgbImage::from_raw(width, height, buffer)
            .ok_or_else(|| "JPEG buffer size mismatch".to_owned())?;
        DynamicImage::ImageRgb8(rgb)
    };
    frame.apply_orientation(orientation);
    Ok(frame)
}

async fn load_static(
    bytes: Vec<u8>,
    blur: f32,
    cancel: Arc<AtomicBool>,
    executor: BackgroundExecutor,
    sender: async_channel::Sender<BackgroundStage>,
) -> Result<(), String> {
    let image = {
        let reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())?;
        let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
        let orientation = decoder.orientation().map_err(|error| error.to_string())?;
        let mut image = DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
        image.apply_orientation(orientation);
        image
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let targets = stage_targets(image.width(), image.height());
    let count = targets.len();
    let accent = theme::background_accent(&image);
    for (index, edge) in targets.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let first = index == 0;
        let last = index + 1 == count;
        let stage = BackgroundStage {
            image: build_render_image(&image, edge, blur),
            accent: if first { accent } else { None },
            first,
        };
        if sender.send(stage).await.is_err() {
            return Ok(());
        }
        if !last {
            executor.timer(STAGE_HOLD).await;
        }
    }
    Ok(())
}

fn build_render_image(image: &DynamicImage, edge: u32, blur: f32) -> Arc<RenderImage> {
    let edge = blur_sample_edge(edge, blur);
    let (width, height) = fitted_dimensions(image.width(), image.height(), edge);
    let mut rgba = if width == image.width() && height == image.height() {
        image.to_rgba8()
    } else {
        image.thumbnail_exact(width, height).to_rgba8()
    };
    let sigma = blur_sigma(width.max(height), blur);
    if sigma > 0. {
        rgba = image::imageops::fast_blur(&rgba, sigma);
    }
    for pixel in rgba.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        pixel.0 = [b, g, r, a];
    }
    Arc::new(RenderImage::new(vec![Frame::new(rgba)]))
}

fn blur_sample_edge(edge: u32, blur: f32) -> u32 {
    if blur <= 0. {
        return edge.max(1);
    }
    let factor = blur.mul_add(3., 1.);
    // The sampled edge stays inside the blur phase range before conversion.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let reduced = (edge as f32 / factor).round() as u32;
    let max_edge = edge.max(1);
    reduced.clamp(max_edge.clamp(1, 16), max_edge)
}

fn blur_sigma(longest: u32, blur: f32) -> f32 {
    if blur <= 0. {
        return 0.;
    }
    let longest = f32::from(u16::try_from(longest).unwrap_or(u16::MAX));
    longest * blur * 0.04
}

fn stage_targets(width: u32, height: u32) -> Vec<u32> {
    let longest = width.max(height).clamp(1, MAX_BACKGROUND_EDGE);
    let mut targets: Vec<u32> = STAGE_EDGES
        .into_iter()
        .filter(|&edge| edge.saturating_mul(2) <= longest)
        .collect();
    targets.push(longest);
    targets
}

fn fitted_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest == 0 {
        return (1, 1);
    }
    if longest <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = |side: u32| -> u32 {
        let value =
            (u64::from(side) * u64::from(max_edge) + u64::from(longest) / 2) / u64::from(longest);
        u32::try_from(value.max(1)).unwrap_or(1)
    };
    (scale(width), scale(height))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::metadata::Orientation;
    use image::{DynamicImage, ImageFormat};
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    use super::{blur_sample_edge, blur_sigma, fitted_dimensions, jpeg_frame, stage_targets};

    #[test]
    fn stage_targets_grow_from_blurred_to_capped_final() {
        assert_eq!(stage_targets(8000, 6000), vec![64, 256, 1024, 3840]);
        assert_eq!(stage_targets(4000, 3000), vec![64, 256, 1024, 3840]);
        assert_eq!(stage_targets(200, 100), vec![64, 200]);
        assert_eq!(stage_targets(64, 64), vec![64]);
    }

    #[test]
    fn blur_lowers_sampling_resolution() {
        assert_eq!(blur_sample_edge(1024, 0.), 1024);
        assert_eq!(blur_sample_edge(1024, 1.), 256);
        assert_eq!(blur_sample_edge(64, 1.), 16);
        assert_eq!(blur_sigma(256, 0.), 0.);
        assert!(blur_sigma(256, 1.) > 0.);
    }

    #[test]
    fn jpeg_stages_decode_scaled_then_full() {
        let source = image::RgbImage::from_fn(400, 300, |x, y| {
            image::Rgb([
                u8::try_from((x + y) % 256).unwrap_or(0),
                u8::try_from(x % 256).unwrap_or(0),
                u8::try_from(y % 256).unwrap_or(0),
            ])
        });
        let mut bytes = Vec::new();
        DynamicImage::ImageRgb8(source)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Jpeg)
            .expect("encodes JPEG");
        let options = DecoderOptions::new_fast()
            .set_max_width(usize::MAX)
            .set_max_height(usize::MAX);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes.as_slice()), options);
        decoder.decode_headers().expect("reads JPEG headers");
        let options = decoder.options().jpeg_set_out_colorspace(ColorSpace::RGB);
        decoder.set_options(options);
        let scaled = jpeg_frame(&mut decoder, 64, ColorSpace::RGB, Orientation::NoTransforms)
            .expect("decodes scaled JPEG");
        assert!(scaled.width().max(scaled.height()) >= 64);
        assert!(scaled.width().max(scaled.height()) < 400);
        let full = jpeg_frame(
            &mut decoder,
            400,
            ColorSpace::RGB,
            Orientation::NoTransforms,
        )
        .expect("decodes full JPEG");
        assert_eq!((full.width(), full.height()), (400, 300));
    }

    #[test]
    fn fitted_dimensions_preserve_aspect_ratio() {
        assert_eq!(fitted_dimensions(8000, 6000, 64), (64, 48));
        assert_eq!(fitted_dimensions(1920, 1080, 3840), (1920, 1080));
        assert_eq!(fitted_dimensions(1000, 500, 256), (256, 128));
    }
}
