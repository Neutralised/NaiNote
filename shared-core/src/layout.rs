//! A published chapter uses one immutable PDF asset. Ink is independent of reflow.
use crate::{
    AssetHash, Canvas, Error, NoteDoc, Page, PageKind, PdfSource, Result, Rotation, Uuid, schema,
};
use loro::{Container, LoroDoc, LoroMap, LoroMovableList, ValueOrContainer, loro_value};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub hash: AssetHash,
    pub source_hash: AssetHash,
    pub count: u32,
}

impl Layout {
    pub(crate) fn matches(&self, section: &crate::markdown::Section) -> bool {
        self.source_hash == section.source_hash
    }
}

pub(crate) fn publication(unit: &LoroMap) -> Result<Option<Layout>> {
    let Some(value) = unit.get("layout") else {
        return Ok(None);
    };
    let ValueOrContainer::Value(value) = value else {
        return Err(Error::Invalid("chapter layout"));
    };
    schema::exact_fields(&value, &["hash", "sourceHash", "count"], "chapter layout")?;
    let count = schema::unsigned(&value["count"])?;
    if !(1..=10000).contains(&count) {
        return Err(Error::Invalid("layout page count"));
    }
    Ok(Some(Layout {
        hash: AssetHash::parse(schema::string(&value["hash"])?)?,
        source_hash: AssetHash::parse(schema::string(&value["sourceHash"])?)?,
        count,
    }))
}

pub(crate) fn layers(unit: &LoroMap) -> Result<LoroMovableList> {
    match unit.get("layers") {
        Some(ValueOrContainer::Container(Container::MovableList(list))) => Ok(list),
        _ => Err(Error::Invalid("chapter layers")),
    }
}

// Independent first publications may allocate different UUIDs at the same index.
// Loro supplies the same list order on both peers. Keep every physical ink list
// and address the union by the first layer's UUID, including erase and history.
pub(crate) fn groups(unit: &LoroMap) -> Result<BTreeMap<u32, Vec<LoroMap>>> {
    let mut groups = BTreeMap::<u32, Vec<LoroMap>>::new();
    for layer in schema::maps(&layers(unit)?) {
        let layer = layer?;
        groups
            .entry(schema::unsigned(&layer.get_value()["index"])?)
            .or_default()
            .push(layer);
    }
    Ok(groups)
}

pub(crate) fn publish(
    unit: &LoroMap,
    doc: &LoroDoc,
    hash: AssetHash,
    source: AssetHash,
    count: u32,
) -> Result<()> {
    if !(1..=10000).contains(&count) {
        return Err(Error::Invalid("layout page count"));
    }
    let list = layers(unit)?;
    let existing = groups(unit)?;
    for index in 0..count {
        if existing.contains_key(&index) {
            continue;
        }
        let layer = list.push_container(LoroMap::new())?;
        layer.insert("unitId", Uuid::now_v7().to_string())?;
        layer.insert("index", index)?;
        layer.insert_container("ink", LoroMovableList::new())?;
    }
    // Derived layout and its physical layers must not consume an undo step.
    doc.set_next_commit_origin("layout");
    unit.insert(
        "layout",
        loro_value!({"hash":hash.to_hex(),"sourceHash":source.to_hex(),"count":count}),
    )?;
    Ok(())
}

fn page(group: &[LoroMap], index: u32, layout: &Layout, with_ink: bool) -> Result<Page> {
    let mut strokes = vec![];
    if with_ink {
        for layer in group {
            strokes.extend(schema::block_strokes(layer)?);
        }
    }
    let kind = if index < layout.count {
        PageKind::Pdf(PdfSource::new(
            layout.hash.to_hex(),
            index,
            [0., 0., 595., 842.],
            1.,
            Rotation::Deg0,
        )?)
    } else {
        PageKind::Canvas(Canvas::new(842. / 595.)?)
    };
    Ok(Page {
        unit_id: schema::id(&group[0], "unitId")?,
        kind,
        extra_rotation: Rotation::Deg0,
        creation_undone: false,
        hidden_by: Default::default(),
        strokes,
    })
}

/// Top-level document order. `None` denotes an ordinary page; `Some([])` an
/// unpublished chapter. Keep surplus slots addressable for ink undo/redo. The
/// reader shows a surplus slot only while its live ink has a visible stroke.
#[derive(Debug, PartialEq, Serialize)]
pub struct ReadingUnit {
    pub id: Uuid,
    pub deleted: bool,
    pub sheets: Option<Vec<Uuid>>,
}

impl NoteDoc {
    /// Structural metadata only. Do not decode a chapter's text or stroke paths.
    pub fn reading_order(&self) -> Result<Vec<ReadingUnit>> {
        let mut order = Vec::new();
        for item in schema::maps(&self.replica().raw_doc().get_movable_list("units")) {
            let unit = item?;
            let masks = schema::child_map(&unit, "hiddenBy")?;
            if masks.get("init").is_some() {
                continue;
            }
            let deleted = !masks.is_empty();
            let sheets = if unit.get("layers").is_some() {
                let mut ids = Vec::new();
                if !deleted && publication(&unit)?.is_some() {
                    for group in groups(&unit)?.values() {
                        ids.push(schema::id(&group[0], "unitId")?);
                    }
                }
                Some(ids)
            } else {
                None
            };
            order.push(ReadingUnit {
                id: schema::id(&unit, "unitId")?,
                deleted,
                sheets,
            });
        }
        Ok(order)
    }
}

pub(crate) fn has_published_ink(unit: &LoroMap, layout: &Layout) -> Result<bool> {
    for (index, group) in groups(unit)?.range(..layout.count) {
        if page(group, *index, layout, true)?
            .visible_strokes()
            .next()
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn sheets(unit: &LoroMap, layout: &Layout, with_ink: bool) -> Result<Vec<Page>> {
    groups(unit)?
        .into_iter()
        .map(|(i, g)| page(&g, i, layout, with_ink))
        .collect()
}

type WritingTarget = (Vec<LoroMap>, Option<(u32, Layout)>);

impl NoteDoc {
    /// Chapter sheets have their own order and never enter the courseware page manager.
    pub fn chapter_pages(&self, section: Uuid, with_ink: bool) -> Result<Vec<Page>> {
        let unit = self.unit(section)?;
        let Some(layout) = publication(&unit)? else {
            return Ok(vec![]);
        };
        sheets(&unit, &layout, with_ink)
    }
    /// Decode only the cover ink for an on-screen deleted item. Hidden creation
    /// markers are not deletions, even when another replica also deleted it.
    pub fn deleted_cover(&self, id: Uuid) -> Result<Page> {
        let unit = self.unit(id)?;
        let masks = schema::child_map(&unit, "hiddenBy")?;
        if masks.is_empty() || masks.get("init").is_some() {
            return Err(Error::Invalid("page is not deleted"));
        }
        let Some(layout) = publication(&unit)? else {
            return self.page_view(id);
        };
        let groups = groups(&unit)?;
        let first = groups
            .get(&0)
            .ok_or(Error::Invalid("missing first layer"))?;
        page(first, 0, &layout, true)
    }
    /// Clearing a surplus sheet is one undoable erasure. Concurrent new strokes survive.
    pub fn clear_overflow(&mut self, id: Uuid) -> Result<Vec<crate::InkUpdate>> {
        let (group, layout) = self.writing_target(id, true)?;
        let (index, layout) = layout.ok_or(Error::Invalid("expected chapter sheet"))?;
        if index < layout.count {
            return Err(Error::Invalid("expected surplus sheet"));
        }
        let sheet = page(&group, index, &layout, true)?;
        let ids: Vec<_> = sheet.visible_strokes().map(|s| s.object_id).collect();
        self.erase_strokes(id, &ids)?;
        Ok(ids
            .into_iter()
            .map(|object_id| crate::InkUpdate {
                unit_id: id,
                object_id,
                visible: vec![],
            })
            .collect())
    }
    pub(crate) fn writing_layers(&self, id: Uuid, visible: bool) -> Result<Vec<LoroMap>> {
        Ok(self.writing_target(id, visible)?.0)
    }
    fn writing_target(&self, id: Uuid, visible: bool) -> Result<WritingTarget> {
        let units = self.replica().raw_doc().get_movable_list("units");
        for unit in schema::maps(&units) {
            let unit = unit?;
            if schema::id(&unit, "unitId")? == id {
                if unit.get("layers").is_some() {
                    return Err(Error::Invalid("expected a page"));
                }
                if visible && !schema::child_map(&unit, "hiddenBy")?.is_empty() {
                    return Err(Error::HiddenPage(id));
                }
                return Ok((vec![unit], None));
            }
        }
        for unit in schema::maps(&units) {
            let unit = unit?;
            let Some(layout) = publication(&unit)? else {
                continue;
            };
            for (index, group) in groups(&unit)? {
                if schema::id(&group[0], "unitId")? == id {
                    if visible && !schema::child_map(&unit, "hiddenBy")?.is_empty() {
                        return Err(Error::HiddenPage(id));
                    }
                    return Ok((group, Some((index, layout))));
                }
            }
        }
        Err(Error::PageNotFound(id))
    }
    pub(crate) fn writing_page(&self, id: Uuid, visible: bool) -> Result<Page> {
        let (group, layout) = self.writing_target(id, visible)?;
        match layout {
            Some((index, layout)) => page(&group, index, &layout, true),
            None => schema::page_for_ink(&group[0]),
        }
    }
}
