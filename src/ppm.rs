//! PPM P6 image generation, loading, and saving.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::proto::MAX_PAYLOAD;

fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn check_dims(w: u32, h: u32) -> io::Result<usize> {
    if w == 0 || h == 0 || w > 2048 || h > 2048 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let bytes = u64::from(w) * u64::from(h) * 3;
    if bytes > MAX_PAYLOAD as u64 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(bytes as usize)
}

fn next_byte(r: &mut impl Read) -> io::Result<Option<u8>> {
    let mut b = [0u8; 1];
    match r.read(&mut b)? {
        0 => Ok(None),
        _ => Ok(Some(b[0])),
    }
}

fn read_uint(r: &mut impl Read) -> io::Result<u32> {
    let mut c = loop {
        let Some(mut b) = next_byte(r)? else {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        };
        if b == b'#' {
            while b != b'\n' {
                let Some(next) = next_byte(r)? else {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                };
                b = next;
            }
        }
        if !is_c_space(b) {
            break b;
        }
    };
    if !c.is_ascii_digit() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let mut v: u32 = 0;
    loop {
        let digit = u32::from(c - b'0');
        v = v
            .checked_mul(10)
            .and_then(|n| n.checked_add(digit))
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        match next_byte(r)? {
            Some(next) if next.is_ascii_digit() => c = next,
            Some(next) if is_c_space(next) => return Ok(v),
            _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
        }
    }
}

pub fn ppm_load(path: &Path) -> io::Result<(u32, u32, Vec<u8>)> {
    let mut r = BufReader::new(File::open(path)?);
    let magic = [next_byte(&mut r)?, next_byte(&mut r)?, next_byte(&mut r)?];
    match magic {
        [Some(b'P'), Some(b'6'), Some(ws)] if is_c_space(ws) => {}
        _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
    }
    let w = read_uint(&mut r)?;
    let h = read_uint(&mut r)?;
    let maxval = read_uint(&mut r)?;
    if maxval != 255 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let bytes = check_dims(w, h)?;
    let mut pixels = vec![0u8; bytes];
    r.read_exact(&mut pixels).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            io::Error::from_raw_os_error(libc::EINVAL)
        } else {
            e
        }
    })?;
    Ok((w, h, pixels))
}

pub fn ppm_save(path: &Path, pixels: &[u8], w: u32, h: u32) -> io::Result<()> {
    let bytes = check_dims(w, h)?;
    if pixels.len() != bytes {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let mut f = BufWriter::new(File::create(path)?);
    write!(f, "P6\n{w} {h}\n255\n")?;
    f.write_all(pixels)?;
    f.flush()
}

pub fn ppm_gen(w: u32, h: u32) -> io::Result<Vec<u8>> {
    let bytes = check_dims(w, h)?;
    let mut pixels = vec![0u8; bytes];
    let w_div = if w > 1 { w - 1 } else { 1 };
    let h_div = if h > 1 { h - 1 } else { 1 };
    for y in 0..h {
        let g = (y * 255 / h_div) as u8;
        let y_grid = (y & 31) < 2;
        for x in 0..w {
            let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
            pixels[off] = (x * 255 / w_div) as u8;
            pixels[off + 1] = g;
            pixels[off + 2] = if y_grid || (x & 31) < 2 { 255 } else { 0 };
        }
    }
    Ok(pixels)
}
