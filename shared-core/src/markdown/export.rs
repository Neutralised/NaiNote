//! Navigation anchors are the only addition to the editor's text source.
use super::{
    Block, Error, Result,
    presentation::{alert_title, footnote_label, plain},
};
use pulldown_cmark::Parser;

impl Block {
    fn first_cell_anchor(&self) -> Option<usize> {
        let mut at = self.style["cells"][0][0].as_u64()? as usize;
        // Cells trim leading whitespace. At a shared boundary source_with_offset
        // inserts before the closing delimiter, so walk back through adjacent spans.
        for span in self.spans.iter().rev() {
            if span.start < at && at <= span.end && span.protects_source() {
                at = span.start;
            }
        }
        Some(at)
    }

    pub fn write_export_source(&self, out: &mut String, anchor: &str) -> Result<()> {
        let cell = if anchor.is_empty() {
            None
        } else {
            self.first_cell_anchor()
        };
        let (mut source, offset) = self
            .source_with_offset(cell)
            .ok_or(Error::Invalid("source offsets"))?;
        if !anchor.is_empty() {
            let quote = self.style["quoteDepth"].as_u64().unwrap_or_default() > 0;
            let definition = plain(self)
                && source.starts_with('[')
                && source.contains("]:")
                && (footnote_label(&source).is_some()
                    || Parser::new(&source)
                        .reference_definitions()
                        .iter()
                        .next()
                        .is_some());
            if self.kind != "textBlock"
                || self.style["type"] == "rule"
                || definition
                || (quote && alert_title(&self.text))
                || source.trim_matches([' ', '\t']).is_empty()
            {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(anchor);
                out.push_str("\n\n");
            } else {
                let prefix = self.style["type"] == "listItem"
                    || quote
                    || (self.style["type"] == "heading"
                        && self
                            .delimiters
                            .first()
                            .is_some_and(|(at, token)| *at == 0 && token.starts_with('#')));
                let at = offset.unwrap_or_else(|| {
                    if prefix {
                        self.delimiters
                            .first()
                            .map_or(0, |(_, prefix)| prefix.len())
                    } else {
                        0
                    }
                });
                if quote && source[at..].trim_matches([' ', '\t']).is_empty() {
                    // Keep the blank quote after the anchor to stop lazy continuation.
                    out.push_str(&source[..at]);
                    out.push_str(anchor);
                    out.push('\n');
                } else {
                    source.insert_str(at, anchor);
                }
            }
        }
        out.push_str(&source);
        out.push('\n');
        Ok(())
    }
}
