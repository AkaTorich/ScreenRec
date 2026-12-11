// BGRA → limited-range YUV 4:2:0 in integers, two rows at a time in parallel (BT.709 from 720 lines up,
// BT.601 below — the same convention as VideoSqueeze and as the colour tags written into the stream).
// Also a small JPEG of a BGRA picture for the preview in the window.
use base64::Engine;
use rayon::prelude::*;
use videosqueeze::codec::Frame;

pub fn bgra_to_frame(px: &[u8], w: usize, h: usize, pts: f64) -> Frame {
    // (Yr, Yg, Yb, Ur, Ug, Ub, Vr, Vg, Vb) × 256
    let k: [i32; 9] = if h >= 720 { [47, 157, 16, -26, -87, 112, 112, -102, -10] } else { [66, 129, 25, -38, -74, 112, 112, -94, -18] };
    let (cw, ch) = (w / 2, h / 2);
    let mut y = vec![0u8; w * h];
    let mut u = vec![128u8; cw * ch];
    let mut v = vec![128u8; cw * ch];
    y.par_chunks_mut(w * 2)
        .zip(u.par_chunks_mut(cw))
        .zip(v.par_chunks_mut(cw))
        .enumerate()
        .for_each(|(j, ((yrows, urow), vrow))| {
            let r0 = &px[(2 * j) * w * 4..(2 * j + 1) * w * 4];
            let r1 = &px[(2 * j + 1) * w * 4..(2 * j + 2) * w * 4];
            let (y0, y1) = yrows.split_at_mut(w);
            for i in 0..cw {
                let mut sr = 0;
                let mut sg = 0;
                let mut sb = 0;
                for (row, yrow) in [(r0, &mut *y0), (r1, &mut *y1)] {
                    for dx in 0..2 {
                        let p = (2 * i + dx) * 4;
                        let (b, g, r) = (row[p] as i32, row[p + 1] as i32, row[p + 2] as i32);
                        yrow[2 * i + dx] = (((k[0] * r + k[1] * g + k[2] * b + 128) >> 8) + 16) as u8;
                        sr += r;
                        sg += g;
                        sb += b;
                    }
                }
                let (r, g, b) = ((sr + 2) >> 2, (sg + 2) >> 2, (sb + 2) >> 2);
                urow[i] = (((k[3] * r + k[4] * g + k[5] * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                vrow[i] = (((k[6] * r + k[7] * g + k[8] * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            }
        });
    Frame { w, h, y, u, v, pts }
}

/// BGRA picture → JPEG as a data URL.
pub fn jpeg_data_url(px: &[u8], w: usize, h: usize) -> Option<String> {
    let mut rgb = Vec::with_capacity(w * h * 3);
    for p in px.chunks_exact(4).take(w * h) {
        rgb.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 78)
        .encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out)))
}
