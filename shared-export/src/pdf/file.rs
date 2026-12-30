//! Emit one indirect object at a time. Only the xref offsets survive a write.
use super::*;
use flate2::{Compression, write::ZlibEncoder};
use std::io::{BufWriter, Write};
use std::sync::Weak;

pub fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}
pub struct Output<W: Write> {
    writer: BufWriter<W>,
    offsets: Vec<u64>,
    pub layers: Vec<(Ref, bool)>,
    offset: u64,
    alive: Weak<()>,
}
impl<W: Write> Output<W> {
    pub fn new(writer: W, alive: Weak<()>) -> Result<Self> {
        let mut writer = BufWriter::new(writer);
        let header = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n";
        writer.write_all(header)?;
        Ok(Self {
            writer,
            offsets: vec![0],
            layers: vec![],
            offset: header.len() as u64,
            alive,
        })
    }
    pub fn alloc(&mut self) -> Ref {
        let r = Ref::new(self.offsets.len() as i32);
        self.offsets.push(0);
        r
    }
    pub fn put(&mut self, c: Chunk) -> Result<()> {
        if self.alive.strong_count() == 0 {
            return Err(RenderError::Cancelled);
        }
        let mut refs = c.refs();
        let id = refs.next().unwrap();
        assert!(refs.next().is_none());
        let slot = &mut self.offsets[id.get() as usize];
        assert_eq!(*slot, 0);
        *slot = self.offset;
        self.offset += c.len() as u64;
        if self.offset >= 10_000_000_000 {
            return Err(fail("PDF too large"));
        }
        self.writer.write_all(c.as_bytes())?;
        Ok(())
    }
    pub fn dict(&mut self, id: Ref, f: impl FnOnce(&mut Dict)) -> Result<()> {
        let mut c = Chunk::new();
        f(&mut c.indirect(id).dict());
        self.put(c)
    }
    pub fn finish(mut self, root: Ref, title: &str) -> Result<W> {
        let info = self.alloc();
        self.dict(info, |d| {
            d.pair(Name(b"Title"), TextStr(title));
        })?;
        let size = self.offsets.len();
        let w = &mut self.writer;
        writeln!(w, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets.into_iter().skip(1) {
            if offset == 0 {
                return Err(fail("missing PDF object"));
            }
            writeln!(w, "{offset:010} 00000 n ")?;
        }
        writeln!(
            w,
            "trailer\n<< /Size {size} /Root {} 0 R /Info {} 0 R >>\nstartxref\n{}\n%%EOF",
            root.get(),
            info.get(),
            self.offset
        )?;
        w.flush()?;
        Ok(self.writer.into_inner().map_err(|e| e.into_error())?)
    }
}
