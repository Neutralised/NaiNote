use shared_core::{Uuid, markdown::Block};
use std::collections::HashSet;
// Keep generated anchors out of unreferenced paragraphs and list/table boundaries.
pub(super) struct Links(pub HashSet<String>);
impl Links {
    pub fn anchor(&self, kind: &str, id: Uuid) -> String {
        if self.0.contains(&format!("#{kind}:{id}")) {
            format!(r#"<a id="{kind}:{id}"></a>"#)
        } else {
            String::new()
        }
    }
}
fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            _ => {
                if "\\`*_{}[]#!~$=^|".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
}
pub(super) fn image(alt: &str, path: &str) -> String {
    let mut out = String::from("![");
    escape(&mut out, &alt.replace(['\n', '\r'], " "));
    format!("{out}]({path})")
}
pub(super) fn write(
    source: &mut shared_core::markdown::ExportSource,
    b: &Block,
    anchor: &str,
    asset: Option<&str>,
) -> super::Result<()> {
    if let Some(path) = asset {
        let alt = if b.kind == "inkBlock" {
            "手写推导"
        } else {
            &b.text
        };
        source.push_image(&image(alt, path), anchor);
    } else {
        source.push(b, anchor).map_err(super::error)?;
    }
    Ok(())
}
