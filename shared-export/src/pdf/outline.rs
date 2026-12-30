use super::*;
use shared_core::{Bookmark, BookmarkTarget, Uuid};
use std::collections::HashSet;
#[derive(Default)]
pub struct Navigation {
    pub units: HashMap<Uuid, (Anchor, Option<Matrix>)>,
    pub blocks: HashMap<(Uuid, Uuid), Anchor>,
    pub headings: Vec<(u64, String, Anchor, Option<Uuid>)>,
    pub warnings: Vec<(usize, Anchor)>,
}
struct Item {
    title: String,
    target: Option<Anchor>,
    parent: usize,
    children: Vec<usize>,
    prev: Option<usize>,
    next: Option<usize>,
    count: usize,
}
fn add(items: &mut Vec<Item>, title: String, target: Option<Anchor>, parent: usize) -> usize {
    let i = items.len();
    let prev = items[parent].children.last().copied();
    if let Some(j) = prev {
        items[j].next = Some(i)
    }
    items[parent].children.push(i);
    items.push(Item {
        title,
        target,
        parent,
        children: vec![],
        prev,
        next: None,
        count: 0,
    });
    i
}
impl Navigation {
    pub fn write(
        self,
        out: &mut Output<impl Write>,
        bookmarks: Vec<Bookmark>,
    ) -> Result<Option<Ref>> {
        let mut items = vec![Item {
            title: String::new(),
            target: None,
            parent: 0,
            children: vec![],
            prev: None,
            next: None,
            count: 0,
        }];
        let mut ids = HashMap::new();
        let mut covered = HashSet::new();
        for b in bookmarks {
            let parent = b.parent.and_then(|id| ids.get(&id).copied()).unwrap_or(0);
            let target = match b.target {
                BookmarkTarget::Group => None,
                BookmarkTarget::Unit(id, p) => {
                    let &(top, m) = self.units.get(&id).ok_or_else(|| fail("unknown unit"))?;
                    Some(match (p, m) {
                        (Some((x, y)), Some(m)) => Anchor(top.0, m.map([x, y])),
                        _ => top,
                    })
                }
                BookmarkTarget::Block(id, block) => {
                    covered.insert(block);
                    Some(
                        *self
                            .blocks
                            .get(&(id, block))
                            .ok_or_else(|| fail("missing block position"))?,
                    )
                }
            };
            ids.insert(b.id, add(&mut items, b.title, target, parent));
        }
        let mut stack = vec![];
        for (level, title, anchor, block) in self.headings {
            while stack.last().is_some_and(|&(l, _)| l >= level) {
                stack.pop();
            }
            if block.is_some_and(|id| covered.contains(&id)) || title.is_empty() {
                continue;
            }
            let parent = stack.last().map_or(0, |&(_, i)| i);
            let i = add(&mut items, title, Some(anchor), parent);
            stack.push((level, i));
        }
        for (n, anchor) in self.warnings {
            add(
                &mut items,
                format!("第 {n} 页部分批注或表单缺少外观，请查看原件"),
                Some(anchor),
                0,
            );
        }
        if items.len() == 1 {
            return Ok(None);
        }
        let refs: Vec<_> = (0..items.len()).map(|_| out.alloc()).collect();
        for i in (0..items.len()).rev() {
            let item = &items[i];
            out.dict(refs[i], |d| {
                if i == 0 {
                    d.pair(Name(b"Type"), Name(b"Outlines"));
                } else {
                    d.pair(Name(b"Title"), TextStr(&item.title))
                        .pair(Name(b"Parent"), refs[item.parent]);
                    if let Some(a) = item.target {
                        a.write(d)
                    }
                    if let Some(j) = item.prev {
                        d.pair(Name(b"Prev"), refs[j]);
                    }
                    if let Some(j) = item.next {
                        d.pair(Name(b"Next"), refs[j]);
                    }
                }
                if let (Some(&first), Some(&last)) = (item.children.first(), item.children.last()) {
                    d.pair(Name(b"First"), refs[first])
                        .pair(Name(b"Last"), refs[last])
                        .pair(Name(b"Count"), item.count as i32);
                }
            })?;
            if i != 0 {
                let parent = item.parent;
                let n = 1 + item.count;
                items[parent].count += n;
            }
        }
        Ok(Some(refs[0]))
    }
}
