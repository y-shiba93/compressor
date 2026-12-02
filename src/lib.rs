//! Shared, synchronous image processing API. Run on a blocking thread in async servers.
use image::{codecs::png::{CompressionType, FilterType, PngEncoder}, DynamicImage, GenericImageView, ImageDecoder, ImageEncoder, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use std::{fmt, io::Cursor};

pub const DEFAULT_TARGET_BYTES: usize = 350 * 1024;
pub const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_IMAGE_DIMENSION: u32 = 32768;
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressorError(pub String);
impl fmt::Display for CompressorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}
impl std::error::Error for CompressorError {}
fn error(message: impl Into<String>) -> CompressorError { CompressorError(message.into()) }
fn codec_error(e: impl fmt::Display) -> CompressorError { error(format!("画像処理に失敗しました: {e}")) }
pub type Result<T> = std::result::Result<T, CompressorError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OptimizeOptions {
    pub target_bytes: usize,
    pub max_width: u32,
    pub min_width: u32,
    pub width_step: u32,
    pub quality_steps: Vec<u8>,
}
impl Default for OptimizeOptions {
    fn default() -> Self { Self { target_bytes: DEFAULT_TARGET_BYTES, max_width: 1600, min_width: 800, width_step: 200, quality_steps: vec![76, 72, 68, 64, 60] } }
}
impl OptimizeOptions {
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [("targetBytes", self.target_bytes as u64), ("maxWidth", self.max_width as u64), ("minWidth", self.min_width as u64), ("widthStep", self.width_step as u64)] {
            if value == 0 { return Err(error(format!("{name}は正の整数で指定してください"))); }
        }
        if self.min_width > self.max_width { return Err(error("minWidthはmaxWidth以下にしてください")); }
        if self.quality_steps.is_empty() { return Err(error("qualityStepsを1件以上指定してください")); }
        if self.quality_steps.iter().any(|q| !(1..=100).contains(q)) { return Err(error("qualityStepsは1〜100の整数で指定してください")); }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConvertOptions {
    pub quality: Option<u8>,
    pub background: String,
}
impl Default for ConvertOptions {
    fn default() -> Self { Self { quality: None, background: "#ffffff".into() } }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReplaceColorOptions {
    pub source_color: String,
    pub target_color: String,
    pub tolerance: u8,
    pub output_format: String,
    pub background: String,
}
impl Default for ReplaceColorOptions {
    fn default() -> Self { Self { source_color: String::new(), target_color: String::new(), tolerance: 0, output_format: "png".into(), background: "#ffffff".into() } }
}

#[derive(Debug, Clone)]
pub struct ImageResult {
    pub buffer: Vec<u8>,
    pub filename: String,
    pub mime_type: String,
    pub original_bytes: usize,
    pub output_bytes: usize,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: String,
    pub optimized: Option<bool>,

    pub quality: Option<u8>,
    pub target_reached: Option<bool>,
    pub matched_pixels: Option<u64>,
}

impl Serialize for ImageResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("filename", &self.filename)?;
        map.serialize_entry("mimeType", &self.mime_type)?;
        map.serialize_entry("originalBytes", &self.original_bytes)?;
        map.serialize_entry("outputBytes", &self.output_bytes)?;
        map.serialize_entry("width", &self.width)?;
        map.serialize_entry("format", &self.format)?;
        if let Some(value) = self.height { map.serialize_entry("height", &value)?; }
        if let Some(value) = self.optimized {
            map.serialize_entry("optimized", &value)?;
            map.serialize_entry("quality", &self.quality)?;
        }
        if let Some(value) = self.target_reached { map.serialize_entry("targetReached", &value)?; }
        if let Some(value) = self.matched_pixels { map.serialize_entry("matchedPixels", &value)?; }
        map.end()
    }
}

pub fn sanitize_filename(filename: &str) -> Result<String> {
    let safe: String = filename.chars().map(|c| if c == '/' || c == '\\' || c <= '\u{1f}' || c == '\u{7f}' { '-' } else { c }).collect();
    if safe.is_empty() || safe == "." || safe == ".." { return Err(error("有効なファイル名を指定してください")); }
    Ok(safe)
}
fn basename(filename: &str) -> &str {
    filename.rsplit(['/', '\\']).next().unwrap_or(filename)
}
fn extension(filename: &str) -> &str {
    let name = basename(filename);
    // Node path.extname treats dotfiles and ".." as extensionless, but
    // "..name" and trailing dots do have extensions (".name" and ".").
    match name.rfind('.') {
        Some(i) if i > 0 && name != ".." => &name[i..],
        _ => "",
    }
}
fn stem(filename: &str) -> &str { &filename[..filename.len() - extension(filename).len()] }
pub fn get_mime_type(filename: &str) -> &'static str {
    match extension(filename).to_ascii_lowercase().as_str() {
        ".jpg" | ".jpeg" => "image/jpeg", ".png" => "image/png", ".webp" => "image/webp", ".gif" => "image/gif", ".svg" => "image/svg+xml", _ => "application/octet-stream",
    }
}
fn check_input(input: &[u8]) -> Result<()> {
    if input.is_empty() { return Err(error("空の画像は処理できません")); }
    if input.len() > MAX_INPUT_BYTES { return Err(error("画像の入力サイズ上限（64 MiB）を超えています")); }
    Ok(())
}
fn raster_filename(input: &[u8], filename: &str, operation: &str) -> Result<String> {
    check_input(input)?;
    let safe = sanitize_filename(filename)?;
    let ext = extension(&safe).to_ascii_lowercase();
    if !matches!(ext.as_str(), ".jpg" | ".jpeg" | ".png" | ".webp") {
        return Err(error(format!("{operation}に未対応の画像形式です: {}", if ext.is_empty() { "(拡張子なし)" } else { &ext })));
    }
    Ok(safe)
}
fn decode(input: &[u8]) -> Result<(DynamicImage, u32, String)> {
    let mut reader = ImageReader::new(Cursor::new(input)).with_guessed_format().map_err(codec_error)?;
    let format = reader.format().ok_or_else(|| error("画像形式を判別できません"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(codec_error)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS { return Err(error("画像の画素数上限（4000万画素）を超えています")); }
    let orientation = decoder.orientation().map_err(codec_error)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(codec_error)?;
    image.apply_orientation(orientation);
    Ok((image, width, format.extensions_str()[0].to_string()))
}
fn normalize_format(format: &str) -> Result<&'static str> {
    match format.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Ok("jpeg"), "png" => Ok("png"), "webp" => Ok("webp"),
        _ => Err(error("outputFormatはjpeg、png、webpのいずれかを指定してください")),
    }
}
fn parse_hex_color(value: &str, name: &str) -> Result<[u8; 3]> {
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 || !value.bytes().all(|b| b.is_ascii_hexdigit()) { return Err(error(format!("{name}は#RRGGBB形式で指定してください"))); }
    let n = u32::from_str_radix(value, 16).map_err(codec_error)?;
    Ok([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}
fn encode(image: &DynamicImage, format: &str, quality: u8, background: Option<&str>) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    match format {
        "png" => {
            let rgba = image.to_rgba8();
            let mut buffer = Vec::new();
            PngEncoder::new_with_quality(&mut buffer, CompressionType::Best, FilterType::Adaptive)
                .write_image(rgba.as_raw(), width, height, image::ExtendedColorType::Rgba8).map_err(codec_error)?;
            Ok(buffer)
        }
        "webp" => {
            let rgba = image.to_rgba8();
            let encoder = webp::Encoder::from_rgba(rgba.as_raw(), width, height);
            let mut config = webp::WebPConfig::new().map_err(|_| error("WebP設定を初期化できません"))?;
            config.quality = f32::from(quality);
            config.method = 6;
            encoder.encode_advanced(&config).map(|data| data.to_vec()).map_err(|e| error(format!("WebPエンコードに失敗しました: {e:?}")))
        }
        "jpeg" => {
            let rgba = image.to_rgba8();
            let bg = match background { Some(value) => parse_hex_color(value, "background")?, None => [0, 0, 0] };
            let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
            for p in rgba.pixels() {
                for c in 0..3 {
                    rgb.push(if background.is_none() { p[c] } else {
                        ((u32::from(p[c]) * u32::from(p[3]) + u32::from(bg[c]) * (255 - u32::from(p[3])) + 127) / 255) as u8
                    });
                }
            }
            let mut compressor = mozjpeg::Compress::new(mozjpeg::ColorSpace::JCS_RGB);
            compressor.set_size(width as usize, height as usize);
            compressor.set_quality(f32::from(quality));
            compressor.set_progressive_mode();
            let mut compressor = compressor.start_compress(Vec::new()).map_err(codec_error)?;
            compressor.write_scanlines(&rgb).map_err(codec_error)?;
            compressor.finish().map_err(codec_error)
        }
        _ => Err(error("未対応の出力形式です")),
    }
}
fn result(buffer: Vec<u8>, filename: String, original_bytes: usize, width: Option<u32>, height: Option<u32>, format: String) -> ImageResult {
    ImageResult { mime_type: get_mime_type(&filename).into(), output_bytes: buffer.len(), buffer, filename, original_bytes, width, height, format, optimized: None, quality: None, target_reached: None, matched_pixels: None }
}

pub fn convert_image(input: &[u8], filename: &str, output_format: &str, options: &ConvertOptions) -> Result<ImageResult> {
    let safe = raster_filename(input, filename, "変換")?;
    let format = normalize_format(output_format)?;
    let quality = options.quality.unwrap_or(if format == "jpeg" { 90 } else { 85 });
    if !(1..=100).contains(&quality) { return Err(error("qualityは1〜100の整数で指定してください")); }
    let (image, _, _) = decode(input)?;
    let buffer = encode(&image, format, quality, Some(&options.background))?;
    let filename = format!("{}.{ext}", stem(&safe), ext = if format == "jpeg" { "jpg" } else { format });
    Ok(result(buffer, filename, input.len(), Some(image.width()), Some(image.height()), format.into()))
}

pub fn replace_image_color(input: &[u8], filename: &str, options: &ReplaceColorOptions) -> Result<ImageResult> {
    let safe = raster_filename(input, filename, "カラー変更")?;
    let source = parse_hex_color(&options.source_color, "sourceColor")?;
    let target = parse_hex_color(&options.target_color, "targetColor")?;
    if options.tolerance > 100 { return Err(error("toleranceは0〜100の整数で指定してください")); }
    let format = normalize_format(&options.output_format)?;
    let (image, _, _) = decode(input)?;
    let mut rgba = image.to_rgba8();
    let mut matched = 0;
    for pixel in rgba.pixels_mut() {
        let distance: i32 = (0..3).map(|c| (i32::from(pixel[c]) - i32::from(source[c])).pow(2)).sum();
        if distance <= i32::from(options.tolerance).pow(2) {
            pixel.0[..3].copy_from_slice(&target);
            matched += 1;
        }
    }
    let image = DynamicImage::ImageRgba8(rgba);
    let buffer = encode(&image, format, 90, Some(&options.background))?;
    let filename = format!("{}.color.{ext}", stem(&safe), ext = if format == "jpeg" { "jpg" } else { format });
    let mut result = result(buffer, filename, input.len(), Some(image.width()), Some(image.height()), format.into());
    result.matched_pixels = Some(matched);
    Ok(result)
}

pub fn build_candidate_widths(original_width: u32, options: &OptimizeOptions) -> Result<Vec<u32>> {
    options.validate()?;
    let start = if original_width == 0 { options.max_width } else { original_width.min(options.max_width) };
    let minimum = start.min(options.min_width);
    let mut widths = vec![start];
    let mut width = start;
    while width.saturating_sub(minimum) >= options.width_step {
        width -= options.width_step;
        widths.push(width);
    }
    if widths.last() != Some(&minimum) { widths.push(minimum); }
    Ok(widths)
}

pub fn optimize_image(input: &[u8], filename: &str, options: &OptimizeOptions) -> Result<ImageResult> {
    check_input(input)?;
    let safe = sanitize_filename(filename)?;
    let ext = extension(&safe).to_ascii_lowercase();
    if matches!(ext.as_str(), ".gif" | ".svg") {
        let mut result = result(input.to_vec(), safe, input.len(), None, None, ext[1..].into());
        result.optimized = Some(false);
        result.target_reached = Some(input.len() <= options.target_bytes);
        return Ok(result);
    }
    raster_filename(input, &safe, "最適化")?;
    options.validate()?;
    let (image, original_width, original_format) = decode(input)?;
    let format = if matches!(ext.as_str(), ".jpg" | ".jpeg") { "jpeg" } else { "webp" };
    let mut best: Option<(Vec<u8>, u32, u8)> = None;
    'widths: for width in build_candidate_widths(image.width(), options)? {
        let actual_width = width.min(image.width());
        let resized = if actual_width < image.width() {
            let height = ((u64::from(image.height()) * u64::from(actual_width) + u64::from(image.width()) / 2) / u64::from(image.width())).max(1) as u32;
            image.resize_exact(actual_width, height, image::imageops::FilterType::Lanczos3)
        } else { image.clone() };
        for &quality in &options.quality_steps {
            let buffer = encode(&resized, format, quality, None)?;
            let reached = buffer.len() <= options.target_bytes;
            if reached || best.as_ref().map_or(true, |b| buffer.len() < b.0.len()) { best = Some((buffer, actual_width, quality)); }
            if reached { break 'widths; }
        }
    }
    if let Some((buffer, width, quality)) = best {
        if buffer.len() < input.len() {
            let filename = format!("{}.{ext}", stem(&safe), ext = if format == "jpeg" { "jpg" } else { "webp" });
            let mut result = result(buffer, filename, input.len(), Some(width), None, format.into());
            result.optimized = Some(true);
            result.quality = Some(quality);
            result.target_reached = Some(result.output_bytes <= options.target_bytes);
            return Ok(result);
        }
    }
    let original_format = if original_format == "jpg" { "jpeg".into() } else { original_format };
    let mut result = result(input.to_vec(), safe, input.len(), Some(original_width), None, original_format);
    result.optimized = Some(false);
    result.target_reached = Some(input.len() <= options.target_bytes);
    Ok(result)
}

pub fn prepare_wordpress_upload(input: &[u8], source_filename: &str, upload_filename: Option<&str>, options: &OptimizeOptions) -> Result<ImageResult> {
    let source = sanitize_filename(basename(source_filename))?;
    let requested_input = upload_filename.unwrap_or(source_filename);
    let requested = sanitize_filename(requested_input)?;
    // Inspect the original basename: replacing path separators can otherwise
    // turn parent-directory dots into an apparent extension.
    let filename = if extension(requested_input).is_empty() { format!("{requested}{}", extension(&source)) } else { requested };
    optimize_image(input, &filename, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([20, 40, 60, 128])));
        let mut buffer = Cursor::new(Vec::new());
        image.write_to(&mut buffer, ImageFormat::Png).unwrap();
        buffer.into_inner()
    }

    #[test]
    fn defaults_and_partial_json_options() {
        let options: OptimizeOptions = serde_json::from_str(r#"{"maxWidth":1200}"#).unwrap();
        assert_eq!(options.max_width, 1200);
        assert_eq!(options.target_bytes, 358400);
        assert_eq!(options.quality_steps, [76, 72, 68, 64, 60]);
        assert_eq!(ConvertOptions::default().background, "#ffffff");
        assert_eq!(ReplaceColorOptions::default().output_format, "png");
        assert!(serde_json::from_str::<OptimizeOptions>(r#"{"widthStep":-1}"#).is_err());
        assert!(serde_json::from_str::<ConvertOptions>(r#"{"quality":1.5}"#).is_err());
    }

    #[test]
    fn widths_include_endpoint_and_never_enlarge() {
        let options = OptimizeOptions::default();
        assert_eq!(build_candidate_widths(2400, &options).unwrap(), [1600, 1400, 1200, 1000, 800]);
        assert_eq!(build_candidate_widths(1250, &options).unwrap(), [1250, 1050, 850, 800]);
        assert_eq!(build_candidate_widths(20, &options).unwrap(), [20]);
        assert_eq!(build_candidate_widths(800, &options).unwrap(), [800]);
    }

    #[test]
    fn invalid_optimization_options() {
        let mut options = OptimizeOptions::default();
        options.width_step = 0;
        assert!(options.validate().unwrap_err().to_string().contains("widthStep"));
        options = OptimizeOptions::default();
        options.min_width = 1700;
        assert!(options.validate().is_err());
        options = OptimizeOptions::default();
        options.quality_steps.clear();
        assert!(options.validate().is_err());
        options.quality_steps = vec![0, 101];
        assert!(options.validate().is_err());
        options = OptimizeOptions::default();
        options.target_bytes = 0;
        assert!(options.validate().is_err());
    }

    #[test]
    fn node_style_extensions() {
        for (name, expected) in [
            ("photo.jpg", ".jpg"), (".profile", ""), ("..", ""),
            (".", ""), ("..photo", ".photo"), ("...", "."),
            ("photo.", "."), (".photo.png", ".png"),
            ("../station/photo", ""), ("folder.name/photo", ""),
            ("..-station-photo", ".-station-photo"),
            ("folder.name\\photo.PNG", ".PNG"),
        ] {
            assert_eq!(extension(name), expected, "{name}");
        }
    }

    #[test]
    fn wordpress_path_dots_do_not_become_extensions() {
        let input = png(5, 4);
        for name in ["../station/photo", "folder.name/photo", "..\\station\\photo", "folder/.photo"] {
            let result = prepare_wordpress_upload(&input, "../source.png", Some(name), &Default::default()).unwrap();
            assert!(result.filename.ends_with(".png") || result.filename.ends_with(".webp"));
            assert!(!result.filename.contains('/'));
            assert!(!result.filename.contains('\\'));
        }
        assert!(prepare_wordpress_upload(&input, "source.png", Some("photo.bmp"), &Default::default()).is_err());
    }

    #[test]
    fn quality_null_is_specific_to_optimization_metadata() {
        let copied = optimize_image(b"svg", "icon.svg", &Default::default()).unwrap();
        let json = serde_json::to_value(copied).unwrap();
        assert_eq!(json.get("quality"), Some(&serde_json::Value::Null));
        let converted = convert_image(&png(2, 2), "a.png", "png", &Default::default()).unwrap();
        let json = serde_json::to_value(converted).unwrap();
        assert!(json.get("quality").is_none());
        assert!(json.get("buffer").is_none());
    }

    #[test]
    fn filenames_and_mime() {
        assert_eq!(sanitize_filename("../station\\photo\0.jpg").unwrap(), "..-station-photo-.jpg");
        for name in ["", ".", ".."] { assert!(sanitize_filename(name).is_err()); }
        assert_eq!(get_mime_type("PHOTO.JPEG"), "image/jpeg");
        assert_eq!(get_mime_type("map.webp"), "image/webp");
        assert_eq!(get_mime_type(".png"), "application/octet-stream");
        assert_eq!(get_mime_type("unknown"), "application/octet-stream");
    }

    #[test]
    fn gif_svg_are_byte_for_byte_copies() {
        for name in ["icon.svg", "animation.GIF"] {
            let input = b"opaque bytes, deliberately not decoded";
            let result = optimize_image(input, name, &OptimizeOptions::default()).unwrap();
            assert_eq!(result.buffer, input);
            assert_eq!(result.optimized, Some(false));
            assert_eq!(result.width, None);
            assert_eq!(result.target_reached, Some(true));
        }
    }

    #[test]
    fn conversion_roundtrip_and_progressive_jpeg() {
        let input = png(120, 80);
        let jpeg = convert_image(&input, "sample.png", "JPG", &ConvertOptions::default()).unwrap();
        assert_eq!(jpeg.filename, "sample.jpg");
        assert_eq!(jpeg.mime_type, "image/jpeg");
        // SOF2 marks progressive DCT JPEG.
        assert!(jpeg.buffer.windows(2).any(|b| b == [0xff, 0xc2]));
        let decoded = image::load_from_memory(&jpeg.buffer).unwrap();
        let pixel = decoded.to_rgb8().get_pixel(0, 0).0;
        for (actual, expected) in pixel.into_iter().zip([137i16, 147, 157]) {
            assert!((i16::from(actual) - expected).abs() <= 5);
        }
        let webp = convert_image(&jpeg.buffer, &jpeg.filename, "webp", &ConvertOptions::default()).unwrap();
        assert_eq!(webp.filename, "sample.webp");
        let converted = convert_image(&webp.buffer, &webp.filename, "png", &ConvertOptions::default()).unwrap();
        assert_eq!((converted.width, converted.height), (Some(120), Some(80)));
        assert_eq!(image::guess_format(&converted.buffer).unwrap(), ImageFormat::Png);
    }

    #[test]
    fn png_preserves_alpha() {
        let converted = convert_image(&png(3, 2), "透明.png", "png", &ConvertOptions::default()).unwrap();
        let image = image::load_from_memory(&converted.buffer).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [20, 40, 60, 128]);
    }

    #[test]
    fn color_replacement_uses_euclidean_distance_and_preserves_alpha() {
        let image = RgbaImage::from_raw(3, 1, vec![200, 50, 40, 128, 205, 54, 42, 0, 20, 40, 200, 255]).unwrap();
        let mut input = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image).write_to(&mut input, ImageFormat::Png).unwrap();
        let options = ReplaceColorOptions { source_color: "#C83228".into(), target_color: "10A060".into(), tolerance: 10, ..Default::default() };
        let result = replace_image_color(input.get_ref(), "colors.png", &options).unwrap();
        assert_eq!(result.filename, "colors.color.png");
        assert_eq!(result.matched_pixels, Some(2));
        let pixels = image::load_from_memory(&result.buffer).unwrap().to_rgba8();
        assert_eq!(pixels.into_raw(), [16, 160, 96, 128, 16, 160, 96, 0, 20, 40, 200, 255]);
    }

    #[test]
    fn color_and_conversion_validation() {
        let input = png(1, 1);
        assert!(convert_image(&input, "sample.gif", "png", &Default::default()).unwrap_err().to_string().contains("変換に未対応"));
        assert!(convert_image(&input, "sample.png", "gif", &Default::default()).unwrap_err().to_string().contains("outputFormat"));
        assert!(convert_image(&input, "sample.png", "png", &ConvertOptions { quality: Some(0), ..Default::default() }).is_err());
        let mut options = ReplaceColorOptions { source_color: "red".into(), target_color: "#000000".into(), ..Default::default() };
        assert!(replace_image_color(&input, "sample.png", &options).unwrap_err().to_string().contains("#RRGGBB"));
        options.source_color = "#ffffff".into();
        options.tolerance = 101;
        assert!(replace_image_color(&input, "sample.png", &options).unwrap_err().to_string().contains("0〜100"));
    }

    #[test]
    fn invalid_and_empty_images_are_errors() {
        assert!(optimize_image(b"", "empty.svg", &Default::default()).is_err());
        assert!(optimize_image(b"bad", "file.bmp", &Default::default()).unwrap_err().to_string().contains("未対応"));
        assert!(convert_image(b"bad", "file.png", "png", &Default::default()).is_err());
        assert!(parse_hex_color("#日本", "color").is_err());
    }

    #[test]
    fn optimization_reduces_large_jpeg_and_png() {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2400, 1800, image::Rgb([198, 91, 61])));
        let input = encode(&image, "jpeg", 100, None).unwrap();
        let result = optimize_image(&input, "photo.JPG", &Default::default()).unwrap();
        assert_eq!(result.filename, "photo.jpg");
        assert_eq!(result.optimized, Some(true));
        assert!(result.output_bytes < input.len());
        assert_eq!(image::load_from_memory(&result.buffer).unwrap().width(), 1600);
        let result = optimize_image(&png(1200, 800), "map.png", &Default::default()).unwrap();
        assert_eq!(result.filename, "map.webp");
        assert_eq!(image::guess_format(&result.buffer).unwrap(), ImageFormat::WebP);
    }

    #[test]
    fn larger_candidates_keep_original_and_target_failure_is_reported() {
        // Padding is legal for PNG and ensures the original is larger than candidates.
        let mut input = png(100, 50);
        input.extend(vec![0; 50000]);
        let options = OptimizeOptions { target_bytes: 1, max_width: 80, min_width: 20, width_step: 30, ..Default::default() };
        let result = optimize_image(&input, "test.png", &options).unwrap();
        assert_eq!(result.optimized, Some(true));
        assert_eq!(result.target_reached, Some(false));
        let tiny = png(1, 1);
        let original = optimize_image(&tiny, "tiny.jpg", &Default::default()).unwrap();
        assert_eq!(original.buffer, tiny);
        assert_eq!(original.filename, "tiny.jpg");
        assert_eq!(original.optimized, Some(false));
    }

    #[test]
    fn wordpress_names_and_metadata_serialization() {
        let input = png(5, 4);
        let result = prepare_wordpress_upload(&input, "source.png", Some("../station/photo"), &Default::default()).unwrap();
        assert!(!result.filename.contains('/'));
        assert!(!result.filename.contains('\\'));
        assert!(result.filename.starts_with("..-station-photo."));
        let json = serde_json::to_value(&result).unwrap();
        assert!(json.get("buffer").is_none());
        assert_eq!(json["outputBytes"], result.buffer.len());
        assert!(json.get("mimeType").is_some());
        assert!(json.get("original_bytes").is_none());
    }

    #[test]
    fn oversized_headers_are_rejected_before_pixel_allocation() {
        // A valid PNG header with a huge width; CRC is recalculated without dependencies.
        let mut input = png(1, 1);
        input[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        let mut crc = 0xffff_ffffu32;
        for &b in &input[12..29] {
            crc ^= u32::from(b);
            for _ in 0..8 { crc = (crc >> 1) ^ (0xedb8_8320u32 & (0u32.wrapping_sub(crc & 1))); }
        }
        input[29..33].copy_from_slice(&(!crc).to_be_bytes());
        assert!(convert_image(&input, "huge.png", "png", &Default::default()).is_err());
    }

    #[test]
    fn optimization_uses_oriented_width_and_reports_encoded_width() {
        // Cover both a rotation that narrows the image (no enlargement) and
        // one that widens it (resize from the oriented width, not stored width).
        for (stored_width, stored_height, expected_width, expected_height) in [
            (120, 80, 80, 120),
            (80, 120, 100, 67),
        ] {
            let source = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                stored_width, stored_height, image::Rgb([80, 100, 120]),
            ));
            let jpeg = encode(&source, "jpeg", 100, None).unwrap();
            let exif: &[u8] = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
            let mut input = vec![0xff, 0xd8, 0xff, 0xe1];
            input.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
            input.extend_from_slice(exif);
            input.extend_from_slice(&jpeg[2..]);
            // Legal trailing padding makes the smaller-candidate decision deterministic.
            input.extend_from_slice(&[0; 10000]);
            let options = OptimizeOptions {
                max_width: 100, min_width: 50, width_step: 25,
                ..Default::default()
            };
            let optimized = optimize_image(&input, "rotated.jpg", &options).unwrap();
            assert_eq!(optimized.optimized, Some(true));
            let decoded = image::load_from_memory(&optimized.buffer).unwrap();
            assert_eq!(decoded.dimensions(), (expected_width, expected_height));
            assert_eq!(optimized.width, Some(decoded.width()));
            assert_eq!(optimized.target_reached, Some(true));
        }
    }

    #[test]
    fn exif_orientation_is_applied() {
        let source = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(12, 8, image::Rgb([80, 100, 120])));
        let jpeg = encode(&source, "jpeg", 90, None).unwrap();
        // APP1 Exif, little-endian TIFF, IFD0 orientation = 6 (90 degrees clockwise).
        let exif: &[u8] = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut input = vec![0xff, 0xd8, 0xff, 0xe1];
        input.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        input.extend_from_slice(exif);
        input.extend_from_slice(&jpeg[2..]);
        let converted = convert_image(&input, "rotated.jpg", "png", &Default::default()).unwrap();
        assert_eq!((converted.width, converted.height), (Some(8), Some(12)));
    }
}
