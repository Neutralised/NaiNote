//! Safe media header (`imagesize`) and PDF page-tree (`hayro-syntax`) inspection.
//!
//! Shared across clients (offline import checks) and server (`verifying` worker
//! backed by read-only `mmap` over an ephemeral anonymous temporary file).

use std::collections::HashSet;
use std::sync::Arc;

use hayro_syntax::object::dict::keys::{CROP_BOX, KIDS, MEDIA_BOX, PAGES, ROTATE, TYPE, USER_UNIT};
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjectIdentifier};
use hayro_syntax::{LoadPdfError, Pdf, PdfData};
use imagesize::ImageType;

use crate::{
    AssetHash, Error, MAX_IMAGE_BYTES, MAX_PDF_BYTES, MediaType, PdfSource, Result, Rotation,
};

const MAX_IMAGE_DIM: u32 = 32_768;
const MAX_IMAGE_PIXELS: u64 = 100_000_000;
const MAX_PDF_NODES: usize = 200_000;

#[derive(Clone, Debug, PartialEq)]
pub enum VerifiedAssetMeta {
    Pdf {
        page_count: u32,
        pages: Vec<PdfSource>,
    },
    Image {
        media_type: MediaType,
        width: u32,
        height: u32,
    },
}

impl VerifiedAssetMeta {
    pub const fn media_type(&self) -> MediaType {
        match self {
            Self::Pdf { .. } => MediaType::Pdf,
            Self::Image { media_type, .. } => *media_type,
        }
    }

    pub const fn page_count(&self) -> Option<u32> {
        match self {
            Self::Pdf { page_count, .. } => Some(*page_count),
            Self::Image { .. } => None,
        }
    }

    pub const fn dimensions(&self) -> Option<(u32, u32)> {
        match self {
            Self::Image { width, height, .. } => Some((*width, *height)),
            Self::Pdf { .. } => None,
        }
    }
}

/// Inspect a complete in-memory asset slice against its declared media type and size bounds.
pub fn inspect_asset(
    declared: MediaType,
    hash: AssetHash,
    bytes: &[u8],
) -> Result<VerifiedAssetMeta> {
    let size = bytes.len() as u64;
    check_asset_size(declared, size)?;
    match declared {
        MediaType::Pdf => {
            let pages = inspect_pdf(hash, bytes)?;
            let page_count =
                u32::try_from(pages.len()).map_err(|_| Error::Invalid("PDF page count"))?;
            Ok(VerifiedAssetMeta::Pdf { page_count, pages })
        }
        MediaType::Png | MediaType::Jpeg | MediaType::Webp => {
            inspect_declared_image(declared, bytes)
        }
    }
}

/// Zero-copy asset inspection over a shared backing buffer (such as `Arc<memmap2::Mmap>`),
/// passing `Arc<T>` directly into `hayro-syntax`'s `PdfData` without copying PDF bytes onto the heap.
pub fn inspect_asset_shared<T>(
    declared: MediaType,
    hash: AssetHash,
    data: Arc<T>,
) -> Result<VerifiedAssetMeta>
where
    T: AsRef<[u8]> + Send + Sync + 'static,
{
    let size = (*data).as_ref().len() as u64;
    check_asset_size(declared, size)?;
    match declared {
        MediaType::Pdf => {
            let pages = inspect_pdf_data(hash, data)?;
            let page_count =
                u32::try_from(pages.len()).map_err(|_| Error::Invalid("PDF page count"))?;
            Ok(VerifiedAssetMeta::Pdf { page_count, pages })
        }
        MediaType::Png | MediaType::Jpeg | MediaType::Webp => {
            inspect_declared_image(declared, (*data).as_ref())
        }
    }
}

fn check_asset_size(declared: MediaType, size: u64) -> Result<()> {
    if size == 0 {
        return Err(Error::Invalid("empty asset"));
    }
    let limit = declared.max_size_bytes();
    if size > limit {
        return Err(Error::FileTooLarge { size, limit });
    }
    Ok(())
}

fn inspect_declared_image(declared: MediaType, bytes: &[u8]) -> Result<VerifiedAssetMeta> {
    let (actual, width, height) = inspect_image(bytes)?;
    if actual != declared {
        return Err(Error::Invalid("image media type mismatch"));
    }
    Ok(VerifiedAssetMeta::Image {
        media_type: actual,
        width,
        height,
    })
}

/// Identify a previously verified original by header only. Does not validate image data.
pub fn image_type(bytes: &[u8]) -> Result<MediaType> {
    match imagesize::image_type(bytes) {
        Ok(ImageType::Png) => Ok(MediaType::Png),
        Ok(ImageType::Jpeg) => Ok(MediaType::Jpeg),
        Ok(ImageType::Webp) => Ok(MediaType::Webp),
        _ => Err(Error::Invalid("unsupported image format")),
    }
}

/// Parse and verify PNG, JPEG, or WebP container structure and dimensions from complete file bytes
/// without performing full pixel decompression.
pub fn inspect_image(bytes: &[u8]) -> Result<(MediaType, u32, u32)> {
    let image = inspect_image_data(bytes)?;
    Ok((image.kind, image.width, image.height))
}

pub struct ImageData<'a> {
    pub kind: MediaType,
    pub width: u32,
    pub height: u32,
    pub jpeg: Option<JpegFrame<'a>>,
}

pub struct JpegFrame<'a> {
    pub primary: &'a [u8],
    pub sof: u8,
    pub precision: u8,
    pub components: u8,
}

/// Return primary JPEG frame metadata in the same pass as container verification.
pub fn inspect_image_data(bytes: &[u8]) -> Result<ImageData<'_>> {
    let total_size = bytes.len() as u64;
    if total_size == 0 {
        return Err(Error::Invalid("empty image"));
    }
    if total_size > MAX_IMAGE_BYTES {
        return Err(Error::FileTooLarge {
            size: total_size,
            limit: MAX_IMAGE_BYTES,
        });
    }

    let media_type = image_type(bytes)?;
    let jpeg = match media_type {
        MediaType::Png => {
            verify_png_structure(bytes)?;
            None
        }
        MediaType::Jpeg => Some(verify_jpeg_structure(bytes)?),
        MediaType::Webp => {
            verify_webp_structure(bytes)?;
            None
        }
        MediaType::Pdf => unreachable!(),
    };

    let dims = imagesize::blob_size(bytes).map_err(|_| Error::Invalid("image header"))?;
    let width = u32::try_from(dims.width).map_err(|_| Error::Invalid("image dimensions"))?;
    let height = u32::try_from(dims.height).map_err(|_| Error::Invalid("image dimensions"))?;
    check_dimensions(width, height)?;
    Ok(ImageData {
        kind: media_type,
        width,
        height,
        jpeg,
    })
}

pub(crate) fn check_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_DIM
        || height > MAX_IMAGE_DIM
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(Error::Invalid("image dimensions"));
    }
    Ok(())
}

fn verify_webp_structure(bytes: &[u8]) -> Result<()> {
    let total_size = bytes.len() as u64;
    if bytes.len() < 20 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(Error::Invalid("WebP header"));
    }
    let riff_payload_len = u64::from(u32::from_le_bytes(
        bytes[4..8].try_into().expect("4-byte slice"),
    ));
    if riff_payload_len.checked_add(8) != Some(total_size) {
        return Err(Error::Invalid("WebP RIFF size mismatch"));
    }

    verify_webp_chunks(&bytes[12..], false)
}

// VP8X describes a canvas. Pixels must come from VP8/VP8L, possibly inside
// ANMF frames. Frames cannot contain nested animations.
fn verify_webp_chunks(mut chunks: &[u8], in_frame: bool) -> Result<()> {
    let mut allow_vp8x = !in_frame;
    let mut animated = false;
    let mut saw_animation_header = false;
    let mut saw_image = false;
    while !chunks.is_empty() {
        let (header, body) = chunks
            .split_at_checked(8)
            .ok_or(Error::Invalid("WebP chunk header"))?;
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        let (data, rest) = body
            .split_at_checked(len)
            .ok_or(Error::Invalid("truncated WebP chunk"))?;
        chunks = rest.get(len % 2..).ok_or(Error::Invalid("WebP padding"))?;
        let allow_bitstream = !animated && !saw_image;
        match &header[..4] {
            b"VP8X" if allow_vp8x && len == 10 => animated = data[0] & 2 != 0,
            b"ANIM" if animated && !saw_animation_header && len == 6 => saw_animation_header = true,
            b"ANMF" if saw_animation_header && len > 16 => {
                verify_webp_chunks(&data[16..], true)?;
                saw_image = true;
            }
            b"VP8 "
                if allow_bitstream
                    && len > 10
                    && data[0] & 1 == 0
                    && data[3..6] == [0x9d, 0x01, 0x2a] =>
            {
                saw_image = true
            }
            b"VP8L" if allow_bitstream && len > 5 && data[0] == 0x2f && data[4] & 0xe0 == 0 => {
                saw_image = true
            }
            b"VP8 " | b"VP8L" | b"VP8X" | b"ANIM" | b"ANMF" => {
                return Err(Error::Invalid("WebP image chunk"));
            }
            _ => {} // Optional metadata and unknown chunks are length-delimited.
        }
        allow_vp8x = false;
    }
    if !saw_image {
        return Err(Error::Invalid("WebP missing image bitstream chunk"));
    }
    Ok(())
}

fn verify_png_structure(bytes: &[u8]) -> Result<()> {
    // Signature (8) + IHDR length (4) + "IHDR" (4) + IHDR payload (13) + CRC (4) = 33 bytes
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(Error::Invalid("PNG header"));
    }
    let ihdr_len = u32::from_be_bytes(bytes[8..12].try_into().expect("4-byte slice"));
    if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
        return Err(Error::Invalid("PNG IHDR chunk"));
    }
    let mut cursor = 8usize;
    let mut saw_idat = false;
    let mut saw_iend = false;
    while cursor < bytes.len() {
        if cursor + 12 > bytes.len() {
            return Err(Error::Invalid("truncated PNG chunk"));
        }
        let len =
            u32::from_be_bytes(bytes[cursor..cursor + 4].try_into().expect("4-byte")) as usize;
        let chunk_type = &bytes[cursor + 4..cursor + 8];
        let chunk_end = cursor
            .checked_add(12)
            .and_then(|v| v.checked_add(len))
            .ok_or(Error::Invalid("PNG chunk overflow"))?;
        if chunk_end > bytes.len() {
            return Err(Error::Invalid("truncated PNG chunk"));
        }
        let crc = crc32fast::hash(&bytes[cursor + 4..chunk_end - 4]);
        if crc.to_be_bytes() != bytes[chunk_end - 4..chunk_end] {
            return Err(Error::Invalid("PNG chunk CRC"));
        }
        if chunk_type == b"IDAT" && len > 0 {
            saw_idat = true;
        } else if chunk_type == b"IEND" {
            if len != 0 || chunk_end != bytes.len() {
                return Err(Error::Invalid("PNG IEND chunk"));
            }
            saw_iend = true;
        }
        cursor = chunk_end;
    }
    if !saw_idat || !saw_iend {
        return Err(Error::Invalid("PNG missing image data"));
    }
    Ok(())
}

// Skip length-delimited segments (including EXIF/ICC) and check that every
// start-of-scan marker is followed by entropy data. Progressive JPEG has many scans.
fn verify_jpeg_structure(bytes: &[u8]) -> Result<JpegFrame<'_>> {
    let mut rest = bytes
        .strip_prefix(&[0xff, 0xd8])
        .ok_or(Error::Invalid("JPEG header"))?;
    let mut frame = None;
    let mut saw_scan = false;
    loop {
        if rest.first() != Some(&0xff) {
            return Err(Error::Invalid("JPEG marker"));
        }
        while let Some(tail) = rest.strip_prefix(&[0xff]) {
            rest = tail;
        }
        let (&marker, segment) = rest
            .split_first()
            .ok_or(Error::Invalid("truncated JPEG marker"))?;
        match marker {
            // The primary image ends here. MPF gain maps, Motion Photo video
            // and alignment padding can follow its EOI.
            0xd9 if saw_scan => {
                let (sof, precision, components) = frame.ok_or(Error::Invalid("JPEG frame"))?;
                return Ok(JpegFrame {
                    primary: &bytes[..bytes.len() - segment.len()],
                    sof,
                    precision,
                    components,
                });
            }
            0x00 | 0xd0..=0xd9 => return Err(Error::Invalid("unexpected JPEG marker")),
            0x01 => {
                rest = segment;
                continue;
            }
            _ => {}
        }
        let [hi, lo, ..] = segment else {
            return Err(Error::Invalid("JPEG segment length"));
        };
        let len = u16::from_be_bytes([*hi, *lo]) as usize;
        if len < 2 || len > segment.len() {
            return Err(Error::Invalid("truncated JPEG segment"));
        }
        rest = &segment[len..];
        match marker {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                if len < 11 || len != 8 + 3 * usize::from(segment[7]) {
                    return Err(Error::Invalid("JPEG frame header"));
                }
                frame = Some((marker, segment[2], segment[7]));
            }
            0xda => {
                if frame.is_none() || len < 8 || len != 6 + 2 * usize::from(segment[2]) {
                    return Err(Error::Invalid("JPEG scan header"));
                }
                rest = skip_jpeg_scan(rest)?;
                saw_scan = true;
            }
            _ => {}
        }
    }
}

fn skip_jpeg_scan(mut bytes: &[u8]) -> Result<&[u8]> {
    let mut has_data = false;
    while let Some(offset) = bytes.iter().position(|&b| b == 0xff) {
        has_data |= offset > 0;
        bytes = &bytes[offset..];
        match bytes.get(1) {
            Some(0x00) => has_data = true, // Escaped literal 0xff.
            Some(0xd0..=0xd7) => {}        // Restart marker.
            Some(0xff) => {
                bytes = &bytes[1..];
                continue;
            }
            _ if has_data => return Ok(bytes),
            _ => break,
        }
        bytes = &bytes[2..];
    }
    Err(Error::Invalid("empty or truncated JPEG scan"))
}

/// Inspect a PDF byte slice and return verified `PdfSource` page descriptors.
pub fn inspect_pdf(hash: AssetHash, bytes: &[u8]) -> Result<Vec<PdfSource>> {
    inspect_pdf_data(hash, bytes.to_vec())
}

/// Inspect a PDF container (`Vec<u8>` or zero-copy `Arc<Mmap>`) using `hayro-syntax`,
/// enforcing NaiNote's strict page geometry rules (no silent A4 fallback on missing or
/// zero-area `MediaBox`/`CropBox`, strict `0/90/180/270` `Rotate`, positive `UserUnit`,
/// cycle-free `/Pages` tree, and rejection of password-locked encrypted PDFs).
pub fn inspect_pdf_data(hash: AssetHash, data: impl Into<PdfData>) -> Result<Vec<PdfSource>> {
    let pdf = open_pdf(data.into())?;
    let xref = pdf.xref();
    let root_id = xref.root_id();
    let catalog = xref
        .get::<Dict<'_>>(root_id)
        .ok_or(Error::Invalid("PDF missing /Catalog"))?;
    if let Some(cat_type) = catalog.get::<Name<'_>>(TYPE)
        && cat_type.as_str() != "Catalog"
    {
        return Err(Error::Invalid("PDF /Root is not /Catalog"));
    }

    let pages_ref = catalog
        .get_ref(PAGES)
        .ok_or(Error::Invalid("PDF missing /Pages"))?;
    let pages_id: ObjectIdentifier = pages_ref.into();
    let pages_root = xref
        .get::<Dict<'_>>(pages_id)
        .ok_or(Error::Invalid("PDF /Pages not found"))?;

    let mut visited = HashSet::new();
    visited.insert(pages_id);

    let mut out = Vec::new();
    let hash_hex = hash.to_hex();
    walk_pages_node(
        xref,
        &pages_root,
        InheritedPageAttrs::default(),
        &mut visited,
        &hash_hex,
        &mut out,
    )?;

    if out.is_empty() {
        return Err(Error::Invalid("PDF has no pages"));
    }
    Ok(out)
}

#[derive(Clone, Copy, Default)]
struct InheritedPageAttrs {
    media_box: Option<[f64; 4]>,
    crop_box: Option<[f64; 4]>,
    rotate: Option<Rotation>,
}

fn walk_pages_node<'a>(
    xref: &'a hayro_syntax::xref::XRef,
    dict: &Dict<'a>,
    parent_attrs: InheritedPageAttrs,
    visited: &mut HashSet<ObjectIdentifier>,
    hash_hex: &str,
    out: &mut Vec<PdfSource>,
) -> Result<()> {
    if visited.len() > MAX_PDF_NODES {
        return Err(Error::Invalid("PDF page tree exceeds node limit"));
    }

    let attrs = InheritedPageAttrs {
        media_box: match parse_optional_box(dict, MEDIA_BOX)? {
            Some(b) => Some(b),
            None => parent_attrs.media_box,
        },
        crop_box: match parse_optional_box(dict, CROP_BOX)? {
            Some(b) => Some(b),
            None => parent_attrs.crop_box,
        },
        rotate: match parse_optional_rotation(dict)? {
            Some(r) => Some(r),
            None => parent_attrs.rotate,
        },
    };

    let node_type = dict
        .get::<Name<'_>>(TYPE)
        .ok_or(Error::Invalid("PDF page tree node missing /Type"))?;

    match node_type.as_str() {
        "Pages" => {
            let kids = dict
                .get::<Array<'_>>(KIDS)
                .ok_or(Error::Invalid("PDF /Pages missing /Kids"))?;
            for kid in kids.raw_iter() {
                let child_dict = match kid {
                    MaybeRef::Ref(r) => {
                        let child_id: ObjectIdentifier = r.into();
                        if !visited.insert(child_id) {
                            return Err(Error::Invalid("PDF page tree cycle"));
                        }
                        xref.get::<Dict<'_>>(child_id)
                            .ok_or(Error::Invalid("PDF missing child page object"))?
                    }
                    MaybeRef::NotRef(obj) => obj
                        .into_dict()
                        .ok_or(Error::Invalid("PDF /Kids entry is not a dictionary"))?,
                };
                walk_pages_node(xref, &child_dict, attrs, visited, hash_hex, out)?;
            }
            Ok(())
        }
        "Page" => {
            if dict.contains_key(KIDS) {
                return Err(Error::Invalid("PDF leaf /Page cannot have /Kids"));
            }
            let media_box = attrs
                .media_box
                .ok_or(Error::Invalid("PDF /Page missing MediaBox"))?;
            let view_box = match attrs.crop_box {
                Some(crop) => intersect_boxes(media_box, crop)?,
                None => media_box,
            };
            let user_unit = parse_optional_user_unit(dict)?.unwrap_or(1.0);
            let rotation = attrs.rotate.unwrap_or(Rotation::Deg0);
            let page_index =
                u32::try_from(out.len()).map_err(|_| Error::Invalid("PDF page index"))?;
            out.push(PdfSource::new(
                hash_hex.to_owned(),
                page_index,
                view_box,
                user_unit,
                rotation,
            )?);
            Ok(())
        }
        _ => Err(Error::Invalid("PDF unexpected page tree /Type")),
    }
}

fn parse_optional_box(dict: &Dict<'_>, key: &[u8]) -> Result<Option<[f64; 4]>> {
    if !dict.contains_key(key) {
        return Ok(None);
    }
    let arr = dict
        .get::<Array<'_>>(key)
        .ok_or(Error::Invalid("PDF box is not an array"))?;
    let coords: Vec<f64> = arr.iter::<f64>().collect();
    if coords.len() != 4 || arr.raw_iter().count() != 4 || !coords.iter().all(|v| v.is_finite()) {
        return Err(Error::Invalid("PDF box coordinates"));
    }
    let x0 = coords[0].min(coords[2]);
    let y0 = coords[1].min(coords[3]);
    let x1 = coords[0].max(coords[2]);
    let y1 = coords[1].max(coords[3]);
    if !(x1 > x0 && y1 > y0) {
        return Err(Error::Invalid("PDF box has zero area"));
    }
    Ok(Some([x0, y0, x1, y1]))
}

fn intersect_boxes(a: [f64; 4], b: [f64; 4]) -> Result<[f64; 4]> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]);
    let y1 = a[3].min(b[3]);
    if !(x1 > x0 && y1 > y0) {
        return Err(Error::Invalid("PDF MediaBox and CropBox do not intersect"));
    }
    Ok([x0, y0, x1, y1])
}

fn parse_optional_rotation(dict: &Dict<'_>) -> Result<Option<Rotation>> {
    if !dict.contains_key(ROTATE) {
        return Ok(None);
    }
    let raw = dict
        .get::<i32>(ROTATE)
        .ok_or(Error::Invalid("PDF /Rotate must be integer"))?;
    let rot = match raw.rem_euclid(360) {
        0 => Rotation::Deg0,
        90 => Rotation::Deg90,
        180 => Rotation::Deg180,
        270 => Rotation::Deg270,
        _ => return Err(Error::Invalid("PDF /Rotate must be multiple of 90")),
    };
    Ok(Some(rot))
}

fn parse_optional_user_unit(dict: &Dict<'_>) -> Result<Option<f64>> {
    if !dict.contains_key(USER_UNIT) {
        return Ok(None);
    }
    let unit = dict
        .get::<f64>(USER_UNIT)
        .ok_or(Error::Invalid("PDF /UserUnit must be numeric"))?;
    if !unit.is_finite() || unit <= 0.0 {
        return Err(Error::Invalid("PDF /UserUnit must be positive"));
    }
    Ok(Some(unit))
}

pub(crate) fn open_pdf(pdf_data: PdfData) -> Result<Pdf> {
    let total_size = pdf_data.as_ref().len() as u64;
    if total_size == 0 {
        return Err(Error::Invalid("empty PDF"));
    }
    if total_size > MAX_PDF_BYTES {
        return Err(Error::FileTooLarge {
            size: total_size,
            limit: MAX_PDF_BYTES,
        });
    }

    Pdf::new(pdf_data).map_err(|err| match err {
        LoadPdfError::Decryption(_) => Error::Invalid("encrypted PDF"),
        LoadPdfError::Invalid => Error::Invalid("PDF syntax"),
    })
}
