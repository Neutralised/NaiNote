use super::*;
use flate2::{Compression, write::ZlibEncoder};
use image::{DynamicImage, ImageDecoder, ImageReader, metadata::Orientation};
use std::io::{Cursor, Write};

#[derive(Clone, Copy)]
pub struct Picture {
    pub id: Ref,
    pub size: [u32; 2],
}
pub fn embed(out: &mut Output, bytes: &[u8]) -> Result<Picture> {
    let (kind, w, h) = shared_core::inspect_image(bytes).map_err(fail)?;
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()
        .map_err(fail)?;
    let orientation = decoder.orientation().map_err(fail)?;
    if decoder.dimensions() != (w, h) {
        return Err(RenderError::InvalidOriginal);
    }
    if kind == shared_core::MediaType::Jpeg
        && orientation == Orientation::NoTransforms
        && decoder.original_color_type() == image::ExtendedColorType::Rgb8
    {
        return image(out, bytes, [w, h], true, false, None);
    }
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(fail)?;
    decoded.apply_orientation(orientation);
    let size = [decoded.width(), decoded.height()];
    let (rgb, alpha) = channels(decoded)?;
    let mask = alpha
        .map(|data| image(out, &data, size, false, true, None).map(|p| p.id))
        .transpose()?;
    image(out, &rgb, size, false, false, mask)
}

// Compress a row at a time so a large RGBA original never needs a second
// full-size RGB image and a separate uncompressed alpha plane.
fn channels(decoded: DynamicImage) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    use image::GenericImageView;
    if let Some(rgb) = decoded.as_rgb8() {
        return Ok((file::compress(rgb.as_raw())?, None));
    }
    let mut rgb = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut mask = decoded
        .color()
        .has_alpha()
        .then(|| ZlibEncoder::new(Vec::new(), Compression::fast()));
    let mut transparent = false;
    let width = decoded.width() as usize;
    let mut color = Vec::with_capacity(width * 3);
    let mut alpha = Vec::with_capacity(width);
    for y in 0..decoded.height() {
        color.clear();
        alpha.clear();
        let mut append = |[r, g, b, a]: [u8; 4]| {
            color.extend_from_slice(&[r, g, b]);
            alpha.push(a);
            transparent |= a != 255;
        };
        if let Some(rgba) = decoded.as_rgba8() {
            let start = y as usize * width * 4;
            for &pixel in rgba.as_raw()[start..start + width * 4].as_chunks::<4>().0 {
                append(pixel)
            }
        } else {
            for x in 0..decoded.width() {
                append(decoded.get_pixel(x, y).0)
            }
        }
        rgb.write_all(&color)?;
        if let Some(mask) = &mut mask {
            mask.write_all(&alpha)?;
        }
    }
    let mask = if transparent {
        mask.map(ZlibEncoder::finish).transpose()?
    } else {
        None
    };
    Ok((rgb.finish()?, mask))
}
fn image(
    out: &mut Output,
    bytes: &[u8],
    size: [u32; 2],
    jpeg: bool,
    gray: bool,
    mask: Option<Ref>,
) -> Result<Picture> {
    let id = out.alloc();
    let mut c = Chunk::new();
    {
        let mut d = c.stream(id, bytes);
        d.pair(Name(b"Type"), Name(b"XObject"))
            .pair(Name(b"Subtype"), Name(b"Image"))
            .pair(Name(b"Width"), size[0] as i32)
            .pair(Name(b"Height"), size[1] as i32)
            .pair(Name(b"BitsPerComponent"), 8)
            .pair(
                Name(b"ColorSpace"),
                Name(if gray { b"DeviceGray" } else { b"DeviceRGB" }),
            )
            .pair(
                Name(b"Filter"),
                Name(if jpeg { b"DCTDecode" } else { b"FlateDecode" }),
            );
        if let Some(mask) = mask {
            d.pair(Name(b"SMask"), mask);
        }
    }
    out.put(c)?;
    Ok(Picture { id, size })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    fn unpack(bytes: Vec<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        ZlibDecoder::new(bytes.as_slice())
            .read_to_end(&mut data)
            .unwrap();
        data
    }

    #[test]
    fn image_planes_preserve_row_order_and_skip_opaque_masks() {
        let mut pixels = image::RgbaImage::from_raw(1, 2, vec![1, 2, 3, 255, 4, 5, 6, 70]).unwrap();
        let (color, alpha) = channels(DynamicImage::ImageRgba8(pixels.clone())).unwrap();
        assert_eq!(unpack(color), [1, 2, 3, 4, 5, 6]);
        assert_eq!(unpack(alpha.unwrap()), [255, 70]);
        pixels.get_pixel_mut(0, 1)[3] = 255;
        assert!(
            channels(DynamicImage::ImageRgba8(pixels))
                .unwrap()
                .1
                .is_none()
        );
    }
}
