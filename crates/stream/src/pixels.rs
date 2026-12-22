// SPDX-License-Identifier: GPL-3.0-or-later
//! Pixel format conversion shared by the teacher's broadcast and the student's remote view.
//!
//! The loops keep each step in its own small array and in 16-bit numbers where the values fit, and
//! each row function is compiled on its own: only then does the compiler emit vector instructions.

/// Pixels per step.
const BLOCK: usize = 64;

/// Integer BT.601 BGRA -> NV12. `stride` is the source row length in bytes; `w` and `h` must be
/// even and `nv12` must hold `w * h * 3 / 2` bytes, otherwise nothing is written.
pub fn bgra_to_nv12(bgra: &[u8], stride: usize, w: usize, h: usize, nv12: &mut [u8]) -> bool {
    let y_len = w * h;
    if w == 0
        || h == 0
        || !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
        || stride < w * 4
        || bgra.len() < stride * (h - 1) + w * 4
        || nv12.len() != y_len + y_len / 2
    {
        return false;
    }
    let row = |y: usize| bgra[y * stride..][..w * 4].as_chunks::<4>().0;
    let (y_plane, uv_plane) = nv12.split_at_mut(y_len);
    for (y, out) in y_plane.chunks_exact_mut(w).enumerate() {
        luma_row(row(y), out);
    }
    for (y, out) in uv_plane.chunks_exact_mut(w).enumerate() {
        chroma_row(row(2 * y), row(2 * y + 1), out.as_chunks_mut::<2>().0);
    }
    true
}

#[inline(never)]
fn luma_row(src: &[[u8; 4]], dst: &mut [u8]) {
    for (px, out) in src.chunks(BLOCK).zip(dst.chunks_mut(BLOCK)) {
        // At most 220 * 255 + 128: fits 16 bits, and the result always lies in 16..=235.
        let mut sum = [0u16; BLOCK];
        for (s, p) in sum.iter_mut().zip(px) {
            let p = u32::from_le_bytes(*p);
            let (b, g, r) = ((p & 0xFF) as u16, ((p >> 8) & 0xFF) as u16, ((p >> 16) & 0xFF) as u16);
            *s = 66 * r + 129 * g + 25 * b + 128;
        }
        for (o, s) in out.iter_mut().zip(&sum) {
            *o = ((s >> 8) + 16) as u8;
        }
    }
}

/// One U/V pair per 2x2 pixels of two neighbouring rows.
#[inline(never)]
fn chroma_row(top: &[[u8; 4]], bottom: &[[u8; 4]], dst: &mut [[u8; 2]]) {
    const PAIRS: usize = BLOCK / 2;
    /// Blue and red of one pixel, 16 bits apart.
    const BR: u32 = 0x00FF_00FF;
    let rows = top.chunks(BLOCK).zip(bottom.chunks(BLOCK));
    for (out, (a, b)) in dst.chunks_mut(PAIRS).zip(rows) {
        let (mut blue, mut green, mut red) = ([0i16; PAIRS], [0i16; PAIRS], [0i16; PAIRS]);
        let quads = a.as_chunks::<2>().0.iter().zip(b.as_chunks::<2>().0);
        for (i, (t, u)) in quads.enumerate().take(PAIRS) {
            let [p, q, r, s] = [t[0], t[1], u[0], u[1]].map(u32::from_le_bytes);
            let br = (p & BR) + (q & BR) + (r & BR) + (s & BR) + 0x0002_0002;
            let g = ((p >> 8) & 0xFF) + ((q >> 8) & 0xFF) + ((r >> 8) & 0xFF) + ((s >> 8) & 0xFF) + 2;
            blue[i] = ((br >> 2) & 0xFF) as i16;
            red[i] = ((br >> 18) & 0xFF) as i16;
            green[i] = (g >> 2) as i16;
        }
        // Every partial sum stays within +-28_688, the results within 16..=240.
        for (i, uv) in out.iter_mut().enumerate().take(PAIRS) {
            let (b, g, r) = (blue[i], green[i], red[i]);
            uv[0] = (((112 * b - 74 * g - 38 * r + 128) >> 8) + 128) as u8;
            uv[1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plain formula, one pixel at a time.
    fn reference(bgra: &[u8], stride: usize, w: usize, h: usize) -> Vec<u8> {
        let px = |x: usize, y: usize, c: usize| i32::from(bgra[y * stride + x * 4 + c]);
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = ((66 * px(x, y, 2) + 129 * px(x, y, 1) + 25 * px(x, y, 0) + 128) >> 8) + 16;
                out.push(v.clamp(16, 235) as u8);
            }
        }
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let avg = |c| (px(x, y, c) + px(x + 1, y, c) + px(x, y + 1, c) + px(x + 1, y + 1, c) + 2) >> 2;
                let (b, g, r) = (avg(0), avg(1), avg(2));
                out.push((((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8);
                out.push((((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(16, 240) as u8);
            }
        }
        out
    }

    #[test]
    fn nv12_matches_the_plain_formula_for_every_width() {
        let mut state = 7u32;
        let mut noise = |n: usize| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // Extremes are the risky inputs for 16-bit sums.
                    match state >> 30 {
                        0 => 0,
                        1 => 255,
                        _ => (state >> 16) as u8,
                    }
                })
                .collect()
        };
        for (w, h, pad) in [(2, 2, 0), (62, 4, 12), (64, 2, 0), (66, 6, 4), (130, 4, 0), (1366, 8, 0)] {
            let stride = w * 4 + pad;
            let src = noise(stride * h);
            let mut out = vec![0; w * h * 3 / 2];
            assert!(bgra_to_nv12(&src, stride, w, h, &mut out));
            assert!(out == reference(&src, stride, w, h), "{w}x{h}");
        }
    }

    #[test]
    fn wrong_sizes_are_refused() {
        let src = vec![0; 8 * 4 * 8];
        let mut out = vec![0; 8 * 8 * 3 / 2];
        assert!(!bgra_to_nv12(&src, 32, 7, 8, &mut out));
        assert!(!bgra_to_nv12(&src, 28, 8, 8, &mut out));
        assert!(!bgra_to_nv12(&src[1..], 32, 8, 8, &mut out));
        assert!(!bgra_to_nv12(&src, 32, 8, 8, &mut out[1..]));
        assert!(!bgra_to_nv12(&src, 32, 0, 8, &mut []));
    }
}
