//! Flatten saved normal appearances before rasterizing. PDFium must not add
//! annotations or synthesize a second copy of a form field on top of this page.
use super::{Result, error};
use crate::service::exports::RenderError;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use memmap2::Mmap;
use parking_lot::{Mutex, MutexGuard};
use pdfium_render::prelude::*;
use shared_core::Page;
use shared_core::appearance::{Placement, page_appearances};
use shared_export::PageGroups;
use std::{
    collections::HashSet,
    io::{BufWriter, Seek},
    sync::{Arc, OnceLock, Weak},
};

fn optional_dict<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> lopdf::Result<Option<&'a Dictionary>> {
    let Ok(raw) = dict.get(key) else {
        return Ok(None);
    };
    match doc.dereference(raw)?.1 {
        Object::Null => Ok(None),
        value => value.as_dict().map(Some),
    }
}
fn resources(doc: &Document, mut id: ObjectId) -> lopdf::Result<Dictionary> {
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(id) {
            return Err(lopdf::Error::ReferenceCycle(id));
        }
        let page = doc.get_dictionary(id)?;
        if let Some(res) = optional_dict(doc, page, b"Resources")? {
            return Ok(res.clone());
        }
        let Ok(parent) = page.get(b"Parent") else {
            return Ok(Dictionary::new());
        };
        id = parent.as_reference()?;
    }
}
fn flatten(doc: &mut Document, id: ObjectId, paints: &[Placement]) -> lopdf::Result<()> {
    let mut res = resources(doc, id)?;
    if paints.is_empty() {
        doc.get_object_mut(id)?.as_dict_mut()?.set("Resources", res);
        return Ok(());
    }
    let mut xobjects = optional_dict(doc, &res, b"XObject")?
        .cloned()
        .unwrap_or_default();
    let mut commands = String::from("\nQ\n");
    let mut n = 0;
    for Placement {
        id: form,
        transform: [a, _, _, d, e, f],
    } in paints
    {
        while xobjects.has(format!("NaiNote{n}").as_bytes()) {
            n += 1;
        }
        let object: ObjectId = (form.obj_number, form.gen_number.try_into()?);
        xobjects.set(format!("NaiNote{n}"), object);
        commands.push_str(&format!("q {a} 0 0 {d} {e} {f} cm /NaiNote{n} Do Q\n"));
        n += 1;
    }
    res.set("XObject", xobjects);
    let mut contents = doc.get_page_contents(id);
    contents.insert(
        0,
        doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec())),
    );
    contents.push(doc.add_object(Stream::new(Dictionary::new(), commands.into_bytes())));
    let page = doc.get_object_mut(id)?.as_dict_mut()?;
    page.set(
        "Contents",
        contents
            .into_iter()
            .map(Object::Reference)
            .collect::<Vec<_>>(),
    );
    page.set("Resources", res);
    doc.get_object_mut(id)?.as_dict_mut()?.remove(b"Annots");
    Ok(())
}

// PDFium's native state is process-wide. Serialize all native calls, including
// document destruction, even if a previous worker is still unwinding.
static PDFIUM: OnceLock<Pdfium> = OnceLock::new();
static NATIVE: Mutex<()> = Mutex::new(());
// One source page and final rotation share pixels, never strokes. Only the
// current group's bitmap needs to be resident, even for non-adjacent copies.
pub(super) fn render(
    bytes: Arc<Mmap>,
    pages: &PageGroups,
    lease: Weak<()>,
    mut emit: impl FnMut(&Page, &[u8], bool) -> Result<()>,
) -> Result<()> {
    if lease.upgrade().is_none() {
        return Err(error("export cancelled"));
    }
    let indices = pages.keys().map(|&(index, _)| index);
    let appearances = page_appearances(bytes.clone(), indices).map_err(error)?;
    // Keep the original mapping when no page or layer needs rewriting.
    let flattened =
        if !appearances.rewrite_pages.is_empty() || !appearances.conflicting_views.is_empty() {
            let mut doc = Document::load_mem(&bytes).map_err(error)?;
            // Keep the catalog state authoritative for page graphics as well as annotations.
            for layer in appearances.conflicting_views {
                let id = (
                    layer.obj_number,
                    layer.gen_number.try_into().map_err(error)?,
                );
                doc.get_dictionary_mut(id).map_err(error)?.remove(b"Usage");
            }
            if !appearances.rewrite_pages.is_empty() {
                let ids = doc.get_pages();
                for index in appearances.rewrite_pages {
                    let id = *ids.get(&(index + 1)).ok_or(RenderError::InvalidOriginal)?;
                    flatten(&mut doc, id, &appearances.pages[&index].paints).map_err(error)?;
                }
            }
            let mut file = tempfile::tempfile()?;
            let mut writer = BufWriter::new(&mut file);
            doc.save_to(&mut writer)?;
            writer.rewind()?;
            drop(writer);
            Some(file)
        } else {
            None
        };
    let mut guard = NATIVE.lock();
    let pdfium = if let Some(pdfium) = PDFIUM.get() {
        pdfium
    } else {
        let bindings = match std::env::var_os("PDFIUM_LIBRARY_PATH") {
            Some(path) => Pdfium::bind_to_library(path),
            None => Pdfium::bind_to_system_library(),
        }
        .map_err(error)?;
        PDFIUM.get_or_init(|| Pdfium::new(bindings))
    };
    let pdf = match flattened {
        Some(file) => pdfium.load_pdf_from_reader(file, None),
        None => pdfium.load_pdf_from_byte_slice(&bytes, None),
    }
    .map_err(error)?;
    for (&(index, rotation), copies) in pages {
        if lease.upgrade().is_none() {
            return Err(error("export cancelled"));
        }
        let mut original = pdf
            .pages()
            .get(index.try_into().map_err(error)?)
            .map_err(error)?;
        use PdfPageRenderRotation::*;
        original.set_rotation(match rotation {
            90 => Degrees90,
            180 => Degrees180,
            270 => Degrees270,
            _ => None,
        });
        let longest = original.width().value.max(original.height().value);
        if !longest.is_finite() || longest <= 0. {
            return Err(RenderError::InvalidOriginal);
        }
        let config = PdfRenderConfig::new()
            .scale_page_by_factor(2000. / longest)
            .render_annotations(false)
            .render_form_data(false);
        let bitmap = original.render_with_config(&config).map_err(error)?;
        let (width, height) = (bitmap.width() as u32, bitmap.height() as u32);
        let rgba = bitmap.as_rgba_bytes();
        drop(bitmap);
        drop(original);
        MutexGuard::unlocked(&mut guard, || {
            let mut png = vec![];
            let mut encoder = png::Encoder::new(&mut png, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            encoder
                .write_header()
                .map_err(error)?
                .write_image_data(&rgba)
                .map_err(error)?;
            drop(rgba);
            for page in copies {
                if lease.upgrade().is_none() {
                    return Err(error("export cancelled"));
                }
                emit(page, &png, appearances.pages[&index].missing)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}
