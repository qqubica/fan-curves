//! The app mark as pixels — three fan blades and a hub, drawn rather than
//! shipped as an asset.
//!
//! Lives in core because two processes need it: the UI window/taskbar icon and
//! the tray launcher. The build scripts of both and of the daemon also include this file by path
//! (no build dependency) to embed the mark as the executables' icon resource,
//! which Task Manager, the Start-menu shortcut and Explorer show. The geometry: a near-black disc, a hairline white ring, three blade ellipses centred 8 above
//! the hub at radii 2.5 × 5 and rotated 0/120/240°, and a radius-3 hub.

/// Icon edge in pixels.
pub const SIZE: usize = 32;
/// Supersampling factor for smooth edges.
const SS: usize = 4;

/// Edges of the images in the embedded icon resource. Windows picks the
/// closest one per DPI and view, so a Start-menu tile is never an upscaled 32.
pub const RESOURCE_SIZES: [usize; 6] = [16, 24, 32, 48, 64, 256];

/// Straight (non-premultiplied) RGBA8, `SIZE * SIZE * 4` bytes.
pub fn rgba() -> Vec<u8> {
    rgba_sized(SIZE)
}

/// The same mark at `size` × `size`: the 32-px geometry scaled. Straight
/// RGBA8, `size * size * 4` bytes.
pub fn rgba_sized(size: usize) -> Vec<u8> {
    let k = size as f32 / SIZE as f32;
    let mut out = vec![0u8; size * size * 4];
    let c = (16.0 * k, 16.0 * k);
    let (bg_r, ring_outer, ring_inner, hub_r) = (15.0 * k, 15.0 * k, 13.0 * k, 3.0 * k);
    let blade_offset = 8.0 * k;
    let (blade_rx, blade_ry) = (2.5 * k, 5.0 * k);

    let inside_blade = |x: f32, y: f32| -> bool {
        (0..3).any(|i| {
            let a = -std::f32::consts::TAU * i as f32 / 3.0;
            let (dx, dy) = (x - c.0, y - c.1);
            let (s, co) = a.sin_cos();
            // Rotate the sample into blade space, then a plain ellipse test.
            let (rx, ry) = (dx * co - dy * s, dx * s + dy * co);
            let ey = ry + blade_offset;
            (rx / blade_rx).powi(2) + (ey / blade_ry).powi(2) <= 1.0
        })
    };

    for py in 0..size {
        for px in 0..size {
            let (mut ar, mut ag, mut ab, mut aa) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f32 + (sx as f32 + 0.5) / SS as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / SS as f32;
                    let d = ((x - c.0).powi(2) + (y - c.1).powi(2)).sqrt();
                    if d > bg_r {
                        continue; // outside the disc → transparent
                    }
                    let (mut r, mut g, mut b) = (8.0f32, 8.0f32, 10.0f32);
                    if d >= ring_inner && d <= ring_outer {
                        let a = 80.0 / 255.0;
                        r = r * (1.0 - a) + 255.0 * a;
                        g = g * (1.0 - a) + 255.0 * a;
                        b = b * (1.0 - a) + 255.0 * a;
                    }
                    if d <= hub_r || inside_blade(x, y) {
                        r = 255.0;
                        g = 255.0;
                        b = 255.0;
                    }
                    ar += r;
                    ag += g;
                    ab += b;
                    aa += 255.0;
                }
            }
            let n = (SS * SS) as f32;
            let i = (py * size + px) * 4;
            let covered = (aa / 255.0).max(1e-6);
            out[i] = (ar / covered).round().clamp(0.0, 255.0) as u8;
            out[i + 1] = (ag / covered).round().clamp(0.0, 255.0) as u8;
            out[i + 2] = (ab / covered).round().clamp(0.0, 255.0) as u8;
            out[i + 3] = (aa / n).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// A compiled Windows resource file (`.res`) holding the mark as icon group 1
/// with one 32-bit image per `RESOURCE_SIZES` entry. MSVC's linker takes a
/// `.res` as a plain input, so no resource compiler is needed.
pub fn windows_res() -> Vec<u8> {
    windows_res_with(None)
}

/// The same with an application manifest, for a program that needs one.
pub fn windows_res_with(manifest: Option<&str>) -> Vec<u8> {
    // One resource entry: header with numeric type and name, then the data
    // padded to a DWORD boundary.
    fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
        let u32le = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        let u16le = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
        u32le(out, data.len() as u32); // DataSize
        u32le(out, 32); // HeaderSize
        u16le(out, 0xFFFF);
        u16le(out, kind);
        u16le(out, 0xFFFF);
        u16le(out, name);
        u32le(out, 0); // DataVersion
        u16le(out, flags); // MemoryFlags
        u16le(out, 0x0409); // LanguageId: en-US
        u32le(out, 0); // Version
        u32le(out, 0); // Characteristics
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const RT_MANIFEST: u16 = 24;

    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]); // the empty leading entry every .res starts with
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]); // reserved, type 1 = icon
    group.extend_from_slice(&(RESOURCE_SIZES.len() as u16).to_le_bytes());
    for (n, &size) in RESOURCE_SIZES.iter().enumerate() {
        let image = icon_dib(size);
        let id = n as u16 + 1;
        entry(&mut res, RT_ICON, id, 0x1010, &image);
        let edge = if size >= 256 { 0 } else { size as u8 }; // 0 means 256
        group.extend_from_slice(&[edge, edge, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes()); // planes
        group.extend_from_slice(&32u16.to_le_bytes()); // bit count
        group.extend_from_slice(&(image.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    if let Some(text) = manifest {
        entry(&mut res, RT_MANIFEST, 1, 0x1030, text.as_bytes());
    }
    res
}

/// One icon image as a DIB: BITMAPINFOHEADER with doubled height, bottom-up
/// straight-alpha BGRA, then the 1-bpp AND mask (set where fully transparent).
fn icon_dib(size: usize) -> Vec<u8> {
    let rgba = rgba_sized(size);
    let mask_stride = size.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + size * size * 4 + mask_stride * size);
    for v in [40u32, size as u32, 2 * size as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    let image_bytes = (size * size * 4 + mask_stride * size) as u32;
    for v in [0u32, image_bytes, 0, 0, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let i = (y * size + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_stride];
        for x in 0..size {
            if rgba[(y * size + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_with_a_white_hub() {
        let px = rgba();
        assert_eq!(px.len(), SIZE * SIZE * 4);
        let at = |x: usize, y: usize| {
            let i = (y * SIZE + x) * 4;
            (px[i], px[i + 1], px[i + 2], px[i + 3])
        };
        assert_eq!(at(0, 0).3, 0, "corner is outside the disc");
        assert_eq!(at(16, 16), (255, 255, 255, 255), "hub is opaque white");
        let (r, _, _, a) = at(16, 22);
        assert_eq!(a, 255);
        assert!(r < 60, "expected the dark disc, got r={r}");
    }

    #[test]
    fn larger_sizes_keep_the_layout() {
        let size = 256;
        let px = rgba_sized(size);
        assert_eq!(px.len(), size * size * 4);
        let at = |x: usize, y: usize| px[(y * size + x) * 4 + 3];
        assert_eq!(at(0, 0), 0, "corner is outside the disc");
        assert_eq!(at(128, 128), 255, "hub is opaque");
        assert_eq!(&px[(128 * size + 128) * 4..][..3], &[255, 255, 255]);
    }

    #[test]
    fn resource_file_lists_every_image() {
        let res = windows_res();
        assert_eq!(res.len() % 4, 0);
        assert_eq!(&res[..8], &[0, 0, 0, 0, 32, 0, 0, 0], "empty leading entry");
        // Walk the entries: the empty one, one RT_ICON per size, the group.
        let mut at = 0;
        let mut kinds = Vec::new();
        while at < res.len() {
            let word = |o: usize| u32::from_le_bytes(res[at + o..at + o + 4].try_into().unwrap());
            let (data, header) = (word(0) as usize, word(4) as usize);
            kinds.push(u16::from_le_bytes([res[at + 10], res[at + 11]]));
            at += (header + data).div_ceil(4) * 4;
        }
        assert_eq!(at, res.len());
        let mut expected = vec![0];
        expected.extend(std::iter::repeat_n(3, RESOURCE_SIZES.len()));
        expected.push(14);
        assert_eq!(kinds, expected);
    }
}
