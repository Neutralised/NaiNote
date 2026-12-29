use shared_core::{Uuid, markdown::Block};
use std::collections::HashSet;
// Keep generated anchors out of unreferenced paragraphs and list/table boundaries.
pub(super) struct Links(pub HashSet<String>);
impl Links {
    pub fn missing(&self, target: &serde_json::Value) -> bool {
        target
            .as_str()
            .is_some_and(|s| s.starts_with('#') && !self.0.contains(s))
    }
    pub fn anchor(&self, kind: &str, id: Uuid) -> String {
        if self.0.contains(&format!("#{kind}:{id}")) {
            format!(r#"<a id="{kind}-{id}"></a>"#)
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
impl Links {
    pub fn write(
        &self,
        out: &mut String,
        b: Block,
        anchor: String,
        asset: Option<&str>,
    ) -> super::Result<()> {
        if let Some(path) = asset {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&anchor);
            let alt = if b.kind == "inkBlock" {
                "手写推导"
            } else {
                &b.text
            };
            out.push_str(&image(alt, path));
            out.push_str("\n\n");
        } else {
            b.write_export_source(out, &self.0, &anchor)
                .map_err(super::error)?;
        }
        Ok(())
    }
}
