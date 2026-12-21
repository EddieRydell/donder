use super::Error;
use ab_glyph::{Font as _, FontRef, ScaleFont, point};
use donder_model::prepared::{Font, Glyph, Image};
use donder_values::Number;
use image::{
    AnimationDecoder, DynamicImage, ImageFormat,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
};
use std::io::Cursor;

pub(super) fn font(bytes: &[u8], height: u32, chars: &str) -> Result<Font, Error> {
    if !(1..=256).contains(&height) {
        return Err(Error::Settings("font line height"));
    }
    let font = FontRef::try_from_slice(bytes).map_err(|e| Error::Conversion(e.to_string()))?;
    let scaled = font.as_scaled(height as f32);
    let mut result = Font {
        height: height as u16,
        ..Default::default()
    };
    for c in chars.chars() {
        let mut shape = scaled.scaled_glyph(c);
        if shape.id.0 == 0 {
            continue;
        }
        let advance = scaled.h_advance(shape.id);
        if !advance.is_finite() || advance < 0. {
            return Err(Error::Conversion("invalid glyph metrics".into()));
        }
        let mut glyph = Glyph {
            advance: Number::new(advance),
            left: 0,
            width: 0,
            coverage: Vec::new(),
        };
        shape.position = point(0., scaled.ascent());
        if let Some(outline) = font.outline_glyph(shape) {
            let rect = outline.px_bounds();
            let width = rect.width() as u32;
            glyph.width = width
                .try_into()
                .map_err(|_| Error::Conversion("glyph too wide".into()))?;
            glyph.left = rect.min.x as i32;
            glyph.coverage.resize((width * height) as usize, 0);
            outline.draw(|x, y, value| {
                let row = rect.min.y as i32 + y as i32;
                if (0..height as i32).contains(&row) && x < width {
                    let idx = (height - 1 - row as u32) * width + x;
                    glyph.coverage[idx as usize] = (255. * value).round() as u8;
                }
            });
        }
        result.glyphs.insert(c, glyph);
    }
    Ok(result)
}

// Composite first so colors hidden under transparency cannot bleed through
// the downsampling filter. The player indexes the bottom row first.
fn add_frame(out: &mut Image, size: u32, source: DynamicImage) -> Result<(), Error> {
    let rgba = source.into_rgba8();
    let rgb = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        image::Rgb([r, g, b].map(|c| ((c as u16 * a as u16 + 127) / 255) as u8))
    });
    let frame = if rgb.width().max(rgb.height()) <= size {
        rgb
    } else {
        DynamicImage::ImageRgb8(rgb)
            .resize(size, size, image::imageops::FilterType::Triangle)
            .into_rgb8()
    };
    let w = frame.width() as u16;
    let h = frame.height() as u16;
    if w == 0 || h == 0 || (!out.frames.is_empty() && (out.width, out.height) != (w, h)) {
        return Err(Error::Conversion("invalid image dimensions".into()));
    }
    out.width = w;
    out.height = h;
    out.frames.push(
        (0..h)
            .rev()
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| frame.get_pixel(x as u32, y as u32).0)
            .collect(),
    );
    Ok(())
}

fn animation<'a>(decoder: impl AnimationDecoder<'a>, size: u32) -> Result<Image, Error> {
    let mut image = Image {
        width: 0,
        height: 0,
        frames: Vec::new(),
        rate: Number::ZERO,
    };
    let mut delays = Vec::new();
    for frame in decoder.into_frames() {
        let frame = frame?;
        let (num, den) = frame.delay().numer_denom_ms();
        delays.push((num as f64 / den as f64).max(20.));
        add_frame(
            &mut image,
            size,
            DynamicImage::ImageRgba8(frame.into_buffer()),
        )?;
    }
    if image.frames.is_empty() {
        return Err(Error::Conversion("animation without frames".into()));
    }
    if image.frames.len() == 1 {
        return Ok(image);
    }
    // Find the largest common frame period. Round cumulative boundaries
    // when a source cannot be represented exactly at 50 fps.
    let gcd = |mut a: u64, mut b: u64| {
        while b != 0 {
            (a, b) = (b, a % b)
        }
        a
    };
    let micros = delays
        .iter()
        .map(|ms| (ms * 1000.).round() as u64)
        .fold(0, gcd)
        .max(20_000);
    let mut total = 0.;
    for (frame, delay) in std::mem::take(&mut image.frames).into_iter().zip(delays) {
        total += delay;
        let end = (total * 1000. / micros as f64).round() as usize;
        image.frames.resize(end, frame);
    }
    image.rate = Number::new((1000. * image.frames.len() as f64 / total).min(50.) as f32);
    Ok(image)
}

pub(super) fn image(bytes: &[u8], size: u32) -> Result<Image, Error> {
    if !(1..=256).contains(&size) {
        return Err(Error::Settings("image size"));
    }
    let source = Cursor::new(bytes);
    let format = image::guess_format(bytes)?;
    let still = match format {
        ImageFormat::Gif => return animation(GifDecoder::new(source)?, size),
        ImageFormat::Png => {
            let decoder = PngDecoder::new(source)?;
            if decoder.is_apng()? {
                return animation(decoder.apng()?, size);
            }
            DynamicImage::from_decoder(decoder)?
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(source)?;
            if decoder.has_animation() {
                return animation(decoder, size);
            }
            DynamicImage::from_decoder(decoder)?
        }
        _ => image::load_from_memory_with_format(bytes, format)?,
    };
    let mut image = Image {
        width: 0,
        height: 0,
        frames: Vec::new(),
        rate: Number::ZERO,
    };
    add_frame(&mut image, size, still)?;
    Ok(image)
}
