//! Navigation anchors are the only addition to the editor's text source.
use super::{Block, Error, Result};
use pulldown_cmark::Parser;

impl Block {
    pub fn write_export_source(&self, out: &mut String, anchor: &str) -> Result<()> {
        let mut source = self
            .markdown_source()
            .ok_or(Error::Invalid("source offsets"))?;
        if !anchor.is_empty() {
            // A reference definition must still start at the beginning of a line.
            let definition = source.trim_start().starts_with('[')
                && source.contains("]:")
                && Parser::new(&source)
                    .reference_definitions()
                    .iter()
                    .next()
                    .is_some();
            if self.kind != "textBlock" || self.style["type"] == "rule" || definition {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(anchor);
                out.push_str("\n\n");
            } else {
                let at = if let Some(cell) = self.style["cells"][0][0].as_u64() {
                    // Cell positions exclude source delimiters. Count only those
                    // before the cell so its own inline markup stays intact.
                    let cell = cell as usize;
                    let markup: usize = self
                        .delimiters
                        .iter()
                        .take_while(|(pos, _)| *pos < cell)
                        .map(|(_, token)| token.len())
                        .sum();
                    super::source::byte_offset(&self.text, cell)? + markup
                } else if self.style["type"] == "listItem"
                    || self.style["quoteDepth"].as_u64().unwrap_or_default() > 0
                    || (self.style["type"] == "heading"
                        && self
                            .delimiters
                            .first()
                            .is_some_and(|(at, token)| *at == 0 && token.starts_with('#')))
                {
                    self.delimiters
                        .first()
                        .map_or(0, |(_, prefix)| prefix.len())
                } else {
                    0
                };
                if !source.is_char_boundary(at) {
                    return Err(Error::Invalid("anchor offset"));
                }
                source.insert_str(at, anchor);
            }
        }
        out.push_str(&source);
        out.push('\n');
        Ok(())
    }
}
