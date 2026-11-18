//! RGB8 filters with replicated borders and separate input/output buffers.
#[derive(Clone, Copy, Debug)]
pub enum Filter {
    Gray,
    Blur,
    Edge,
}

fn luma(pixel: &[u8]) -> f64 {
    0.299 * pixel[0] as f64 + 0.587 * pixel[1] as f64 + 0.114 * pixel[2] as f64
}

pub fn apply(
    filter: Filter,
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
) -> Result<(), &'static str> {
    run(filter, src, dst, width, height, false)
}

pub fn controlled(
    filter: Filter,
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
) -> Result<(), &'static str> {
    run(filter, src, dst, width, height, true)
}

fn run(
    filter: Filter,
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    matched: bool,
) -> Result<(), &'static str> {
    let len = width.checked_mul(height).and_then(|n| n.checked_mul(3));
    if src.is_empty() || len != Some(src.len()) || dst.len() != src.len() {
        return Err("invalid RGB dimensions or buffer length");
    }
    if matched && (width > 2048 || height > 2048) {
        return Err("unsupported dimensions");
    }
    if let Filter::Gray = filter {
        for (input, output) in src
            .as_chunks::<3>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<3>().0.iter_mut())
        {
            output.fill((luma(input) + 0.5) as u8);
        }
        return Ok(());
    }
    if matched {
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0u32; 3];
                let (mut gx, mut gy) = (0., 0.);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let col = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                        let row = (y as i32 + dy).clamp(0, height as i32 - 1) as usize;
                        let start = (row * width + col) * 3;
                        let pixel = &src[start..start + 3];
                        if let Filter::Blur = filter {
                            for i in 0..3 {
                                sum[i] += pixel[i] as u32;
                            }
                        } else {
                            let k = ((dy + 1) * 3 + dx + 1) as usize;
                            let value = luma(pixel);
                            gx += X[k] * value;
                            gy += Y[k] * value;
                        }
                    }
                }
                let start = (y * width + x) * 3;
                let output = &mut dst[start..start + 3];
                if let Filter::Blur = filter {
                    output.copy_from_slice(&sum.map(|s| (s / 9) as u8));
                } else {
                    output.fill(edge_value(gx, gy));
                }
            }
        }
        return Ok(());
    }
    for (index, output) in dst.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let (x, y) = (index % width, index / width);
        let mut sum = [0u16; 3];
        let (mut gx, mut gy) = (0., 0.);
        for k in 0..9 {
            let col = (x + k % 3).saturating_sub(1).min(width - 1);
            let row = (y + k / 3).saturating_sub(1).min(height - 1);
            let start = (row * width + col) * 3;
            let pixel = &src[start..start + 3];
            if let Filter::Blur = filter {
                for i in 0..3 {
                    sum[i] += pixel[i] as u16;
                }
            } else {
                let value = luma(pixel);
                gx += X[k] * value;
                gy += Y[k] * value;
            }
        }
        if let Filter::Blur = filter {
            output.copy_from_slice(&sum.map(|s| (s / 9) as u8));
        } else {
            output.fill(edge_value(gx, gy));
        }
    }
    Ok(())
}
const X: [f64; 9] = [-1., 0., 1., -2., 0., 2., -1., 0., 1.];
const Y: [f64; 9] = [-1., -2., -1., 0., 0., 0., 1., 2., 1.];

fn edge_value(gx: f64, gy: f64) -> u8 {
    // Match the C implementation's half-integer thresholds and saturation.
    let norm = gx * gx + gy * gy;
    let (mut lo, mut hi) = (0u16, 255u16);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let threshold = mid as f64 + 0.5;
        if norm < threshold * threshold {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo as u8
}

#[cfg(feature = "ipc")]
#[path = "../ipc/mod.rs"]
mod ipc;
