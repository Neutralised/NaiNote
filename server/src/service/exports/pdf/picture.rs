use super::*;
use image::{DynamicImage, ImageDecoder, ImageReader, metadata::Orientation};
use std::io::Cursor;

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
    let mask = if decoded.color().has_alpha() {
        let mut alpha = Vec::with_capacity(w as usize * h as usize);
        if let Some(rgba) = decoded.as_rgba8() {
            alpha.extend(rgba.pixels().map(|p| p[3]));
        } else {
            use image::GenericImageView;
            alpha.extend(decoded.pixels().map(|(_, _, p)| p[3]));
        }
        if alpha.iter().all(|&x| x == 255) {
            None
        } else {
            Some(image(out, &file::compress(&alpha)?, size, false, true, None)?.id)
        }
    } else {
        None
    };
    image(
        out,
        &file::compress(&decoded.into_rgb8())?,
        size,
        false,
        false,
        mask,
    )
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
