//! RGB8 image filters with replicated borders (GRAY, 3x3 BLUR, Sobel EDGE).

use crate::proto::Filter;

const KX: [f64; 9] = [-1., 0., 1., -2., 0., 2., -1., 0., 1.];
const KY: [f64; 9] = [-1., -2., -1., 0., 0., 0., 1., 2., 1.];

#[inline]
fn luma(pixel: &[u8]) -> f64 {
    0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
}

fn check_len(len: usize, width: usize, height: usize) -> Result<(), &'static str> {
    let expected = width.checked_mul(height).and_then(|n| n.checked_mul(3));
    if len == 0 || expected != Some(len) {
        return Err("invalid RGB dimensions or buffer length");
    }
    Ok(())
}

pub fn apply_gray_inplace(buf: &mut [u8], width: usize, height: usize) -> Result<(), &'static str> {
    check_len(buf.len(), width, height)?;
    for pixel in buf.as_chunks_mut::<3>().0 {
        let y = (luma(pixel) + 0.5) as u8;
        pixel.fill(y);
    }
    Ok(())
}

pub fn apply(
    filter: Filter,
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
) -> Result<(), &'static str> {
    check_len(src.len(), width, height)?;
    if dst.len() != src.len() {
        return Err("invalid RGB dimensions or buffer length");
    }
    let max_x = width as i32 - 1;
    let max_y = height as i32 - 1;
    match filter {
        Filter::Gray => {
            for (input, output) in src
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<3>().0.iter_mut())
            {
                output.fill((luma(input) + 0.5) as u8);
            }
        }
        Filter::Blur => {
            for y in 0..height {
                for x in 0..width {
                    let mut sum = [0u32; 3];
                    for dy in -1i32..=1 {
                        let row = (y as i32 + dy).clamp(0, max_y) as usize;
                        for dx in -1i32..=1 {
                            let col = (x as i32 + dx).clamp(0, max_x) as usize;
                            let start = (row * width + col) * 3;
                            for c in 0..3 {
                                sum[c] += u32::from(src[start + c]);
                            }
                        }
                    }
                    let out = (y * width + x) * 3;
                    for c in 0..3 {
                        dst[out + c] = (sum[c] / 9) as u8;
                    }
                }
            }
        }
        Filter::Edge => {
            for y in 0..height {
                for x in 0..width {
                    let (mut gx, mut gy) = (0.0, 0.0);
                    for dy in -1i32..=1 {
                        let row = (y as i32 + dy).clamp(0, max_y) as usize;
                        for dx in -1i32..=1 {
                            let col = (x as i32 + dx).clamp(0, max_x) as usize;
                            let start = (row * width + col) * 3;
                            let k = ((dy + 1) * 3 + (dx + 1)) as usize;
                            let v = luma(&src[start..start + 3]);
                            gx += KX[k] * v;
                            gy += KY[k] * v;
                        }
                    }
                    let out = (y * width + x) * 3;
                    let mag = ((gx * gx + gy * gy).sqrt() + 0.5).min(255.0) as u8;
                    dst[out..out + 3].fill(mag);
                }
            }
        }
    }
    Ok(())
}
