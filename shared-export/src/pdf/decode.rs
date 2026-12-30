//! Adjacent streams share graphics state. Limit each intermediate buffer before
//! allocation and account for the actual bytes passed to the page interpreter.
use super::{RenderError::InvalidOriginal, Result, fail};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use hayro_syntax::{
    Filter,
    object::{Dict, Object, Stream},
};
use std::io::{Read, Write};
use weezl::{BitOrder, LzwStatus, decode::Decoder};

const LIMIT: usize = 128 << 20;
fn append(out: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<()> {
    if bytes.len() > limit - out.len() {
        return Err(fail("oversized page content"));
    }
    out.extend_from_slice(bytes);
    Ok(())
}
fn ascii85(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut word = 0u64;
    let mut n = 0;
    let mut input = data
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace() && *b != 0);
    while let Some(byte) = input.next() {
        match byte {
            b'~' if input.next() == Some(b'>') => break,
            b'z' if n == 0 => append(&mut out, &[0; 4], limit)?,
            b'!'..=b'u' => {
                word = word * 85 + u64::from(byte - b'!');
                n += 1;
                if n == 5 {
                    append(
                        &mut out,
                        &u32::try_from(word)
                            .map_err(|_| InvalidOriginal)?
                            .to_be_bytes(),
                        limit,
                    )?;
                    word = 0;
                    n = 0;
                }
            }
            _ => return Err(InvalidOriginal),
        }
    }
    if n == 1 {
        return Err(InvalidOriginal);
    }
    if n > 1 {
        for _ in n..5 {
            word = word * 85 + 84;
        }
        append(
            &mut out,
            &u32::try_from(word)
                .map_err(|_| InvalidOriginal)?
                .to_be_bytes()[..n - 1],
            limit,
        )?;
    }
    Ok(out)
}
fn stage(filter: Filter, mut data: &[u8], params: &Dict, limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match filter {
        Filter::Ascii85Decode => return ascii85(data, limit),
        Filter::AsciiHexDecode => {
            let mut high = None;
            for &b in data
                .iter()
                .take_while(|&&b| b != b'>')
                .filter(|b| !b.is_ascii_whitespace() && **b != 0)
            {
                let digit = (b as char).to_digit(16).ok_or(InvalidOriginal)? as u8;
                match high.take() {
                    Some(h) => append(&mut out, &[h | digit], limit)?,
                    None => high = Some(digit << 4),
                }
            }
            if let Some(h) = high {
                append(&mut out, &[h], limit)?;
            }
        }
        Filter::RunLengthDecode => {
            while let Some((&n, rest)) = data.split_first() {
                match n {
                    128 => break,
                    0..=127 => {
                        let (literal, tail) = rest
                            .split_at_checked(n as usize + 1)
                            .ok_or(InvalidOriginal)?;
                        append(&mut out, literal, limit)?;
                        data = tail;
                    }
                    _ => {
                        let (&byte, tail) = rest.split_first().ok_or(InvalidOriginal)?;
                        append(&mut out, &[byte; 128][..257 - n as usize], limit)?;
                        data = tail;
                    }
                }
            }
        }
        Filter::FlateDecode => {
            ZlibDecoder::new(data)
                .take(limit as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| InvalidOriginal)?;
            if out.len() > limit {
                return Err(fail("oversized page content"));
            }
        }
        Filter::LzwDecode => {
            let mut decoder = if params.get::<u32>(b"EarlyChange") == Some(0) {
                Decoder::new(BitOrder::Msb, 8)
            } else {
                Decoder::with_tiff_size_switch(BitOrder::Msb, 8)
            };
            let mut buf = [0; 8192];
            loop {
                let step = decoder.decode_bytes(data, &mut buf);
                append(&mut out, &buf[..step.consumed_out], limit)?;
                data = &data[step.consumed_in..];
                match step.status {
                    Ok(LzwStatus::Done) => break,
                    Ok(LzwStatus::Ok) => (),
                    _ => return Err(InvalidOriginal),
                }
            }
        }
        _ => return Err(InvalidOriginal),
    }
    Ok(out)
}

// Undo row differencing in the bounded stage buffer. PNG rows start with a
// filter byte, so the reconstructed rows can be packed forward in place.
fn unfilter(data: &mut Vec<u8>, predictor: u32, args: &Dict) -> Result<()> {
    let columns = args.get::<u32>(b"Columns").unwrap_or(1) as usize;
    let colors = args.get::<u32>(b"Colors").unwrap_or(1) as usize;
    let bits = args.get::<u32>(b"BitsPerComponent").unwrap_or(8) as usize;
    if !matches!(bits, 1 | 2 | 4 | 8 | 16) || columns == 0 || colors == 0 {
        return Err(InvalidOriginal);
    }
    let stride = colors.checked_mul(bits).ok_or(InvalidOriginal)?;
    let width = columns
        .checked_mul(stride)
        .ok_or(InvalidOriginal)?
        .div_ceil(8);
    if predictor == 2 {
        if !data.len().is_multiple_of(width) {
            return Err(InvalidOriginal);
        }
        for row in data.chunks_exact_mut(width) {
            for i in colors..columns * colors {
                let pos = i * bits / 8;
                let prev = (i - colors) * bits / 8;
                if bits == 16 {
                    let value = |j| u16::from_be_bytes([row[j], row[j + 1]]);
                    let sum = value(pos).wrapping_add(value(prev));
                    row[pos..pos + 2].copy_from_slice(&sum.to_be_bytes());
                } else {
                    let shift = |j: usize| 8 - bits - j * bits % 8;
                    let mask = (255u8 >> (8 - bits)) << shift(i);
                    let delta = (row[prev] >> shift(i - colors)) << shift(i);
                    row[pos] = (row[pos] & !mask) | (row[pos].wrapping_add(delta) & mask);
                }
            }
        }
        return Ok(());
    }
    if !(10..=15).contains(&predictor) || !data.len().is_multiple_of(width + 1) {
        return Err(InvalidOriginal);
    }
    let pixel = stride.div_ceil(8);
    let mut dst = 0;
    for src in (0..data.len()).step_by(width + 1) {
        let mode = data[src];
        for col in 0..width {
            let left = if col >= pixel { data[dst - pixel] } else { 0 };
            let up = if dst >= width { data[dst - width] } else { 0 };
            let add = match mode {
                0 => 0,
                1 => left,
                2 => up,
                3 => left.midpoint(up),
                4 => {
                    let corner = if dst >= width && col >= pixel {
                        data[dst - width - pixel]
                    } else {
                        0
                    };
                    let p = left as i16 + up as i16 - corner as i16;
                    [left, up, corner]
                        .into_iter()
                        .min_by_key(|&v| p.abs_diff(v as i16))
                        .unwrap()
                }
                _ => return Err(InvalidOriginal),
            };
            data[dst] = data[src + 1 + col].wrapping_add(add);
            dst += 1;
        }
    }
    data.truncate(dst);
    Ok(())
}

pub fn combine(streams: &[Stream]) -> Result<Vec<u8>> {
    let mut left = LIMIT;
    let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
    for (index, s) in streams.iter().enumerate() {
        if index > 0 {
            left = left
                .checked_sub(1)
                .ok_or_else(|| fail("oversized page content"))?;
            zip.write_all(b" ")?;
        }
        let mut data = s.raw_data();
        let params = s
            .dict()
            .get::<Object>(b"DecodeParms")
            .filter(|v| !matches!(v, Object::Null(_)))
            .or_else(|| s.dict().get::<Object>(b"DP"));
        let mut array = match &params {
            Some(Object::Array(a)) => Some(a.iter::<Object>()),
            _ => None,
        };
        let filters = s.filters();
        for (i, &filter) in filters.iter().enumerate() {
            let args = match &params {
                Some(Object::Dict(d)) => d.clone(),
                _ => array
                    .as_mut()
                    .and_then(Iterator::next)
                    .and_then(Object::into_dict)
                    .unwrap_or_default(),
            };
            if filter == Filter::Crypt {
                continue;
            } // raw_data already applied it.
            let last = i + 1 == filters.len();
            let predictor = args.get::<u32>(b"Predictor").unwrap_or(1);
            if last && filter == Filter::FlateDecode && predictor == 1 {
                let mut reader = ZlibDecoder::new(&data[..]).take(left as u64 + 1);
                let count = std::io::copy(&mut reader, &mut zip).map_err(|_| InvalidOriginal)?;
                left = left
                    .checked_sub(count as usize)
                    .ok_or_else(|| fail("oversized page content"))?;
                data = std::borrow::Cow::Borrowed(&[]);
                break;
            }
            let mut bytes = stage(
                filter,
                &data,
                &args,
                if last && predictor == 1 { left } else { LIMIT },
            )?;
            if predictor != 1 {
                unfilter(&mut bytes, predictor, &args)?;
            }
            data = bytes.into();
        }
        left = left
            .checked_sub(data.len())
            .ok_or_else(|| fail("oversized page content"))?;
        zip.write_all(&data)?;
    }
    Ok(zip.finish()?)
}
