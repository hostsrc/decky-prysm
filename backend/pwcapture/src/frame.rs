//! Frame layout and packing: copies a producer's (possibly padded) planes into tight rows.
//!
//! Output layouts, as FFmpeg's `-f rawvideo` expects them:
//! - NV12: `width*height` bytes of Y, then `width*height/2` bytes of interleaved UV.
//! - BGRx: `width*4` bytes per row.

use serde::Serialize;

/// Refuse anything larger (spec §4).
pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PixFmt {
    Nv12,
    Bgrx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub format: PixFmt,
    pub width: u32,
    pub height: u32,
}

impl Layout {
    pub fn new(format: PixFmt, width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err(format!("empty frame size {width}x{height}"));
        }
        if width > MAX_WIDTH || height > MAX_HEIGHT {
            return Err(format!(
                "frame {width}x{height} is larger than {MAX_WIDTH}x{MAX_HEIGHT}"
            ));
        }
        if format == PixFmt::Nv12 && (width % 2 != 0 || height % 2 != 0) {
            return Err(format!("NV12 needs an even size, got {width}x{height}"));
        }
        Ok(Layout {
            format,
            width,
            height,
        })
    }

    /// Bytes per output row (of the first plane, for NV12).
    pub fn stride(&self) -> usize {
        match self.format {
            PixFmt::Nv12 => self.width as usize,
            PixFmt::Bgrx => self.width as usize * 4,
        }
    }

    pub fn frame_bytes(&self) -> usize {
        let luma = self.stride() * self.height as usize;
        match self.format {
            PixFmt::Nv12 => luma + luma / 2,
            PixFmt::Bgrx => luma,
        }
    }

    /// The smallest source stride a producer may use when it doesn't say (rows 4-byte aligned,
    /// as GStreamer and gamescope's shared-memory path do).
    pub fn default_src_stride(&self) -> usize {
        self.stride().div_ceil(4) * 4
    }
}

/// One plane as the producer handed it over: `data` is the chunk's valid bytes.
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    /// Bytes from one row to the next; 0 means "not given".
    pub stride: usize,
}

/// Copies `rows` rows of `row_bytes` from `src` (starting at `offset`, `stride` apart).
fn copy_rows(
    src: &[u8],
    offset: usize,
    stride: usize,
    rows: usize,
    row_bytes: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if stride < row_bytes {
        return Err(format!(
            "stride {stride} is shorter than a row ({row_bytes})"
        ));
    }
    // The last row needs only row_bytes, not a full stride.
    let need = rows
        .checked_sub(1)
        .and_then(|r| r.checked_mul(stride))
        .and_then(|n| n.checked_add(offset))
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or("frame size overflow")?;
    if need > src.len() {
        return Err(format!(
            "buffer too small: need {need} bytes, have {}",
            src.len()
        ));
    }
    for r in 0..rows {
        let start = offset + r * stride;
        out.extend_from_slice(&src[start..start + row_bytes]);
    }
    Ok(())
}

/// Packs `planes` into `out` (cleared first) as tight rows. NV12 may come as two planes or as
/// one block with UV right after the Y rows (`stride * height`), as gamescope's MemFd path does.
pub fn pack(layout: &Layout, planes: &[Plane<'_>], out: &mut Vec<u8>) -> Result<(), String> {
    out.clear();
    out.reserve(layout.frame_bytes());
    let first = planes.first().ok_or("buffer has no data")?;
    let stride0 = if first.stride == 0 {
        layout.default_src_stride()
    } else {
        first.stride
    };
    let rows = layout.height as usize;
    let row_bytes = layout.stride();
    copy_rows(first.data, 0, stride0, rows, row_bytes, out)?;
    if layout.format == PixFmt::Nv12 {
        let uv_rows = rows / 2;
        match planes.get(1) {
            Some(uv) if !uv.data.is_empty() => {
                let s = if uv.stride == 0 { stride0 } else { uv.stride };
                copy_rows(uv.data, 0, s, uv_rows, row_bytes, out)?;
            }
            _ => {
                let off = stride0.checked_mul(rows).ok_or("frame size overflow")?;
                copy_rows(first.data, off, stride0, uv_rows, row_bytes, out)?;
            }
        }
    }
    debug_assert_eq!(out.len(), layout.frame_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_limits() {
        assert!(Layout::new(PixFmt::Nv12, 3840, 2160).is_ok());
        assert!(Layout::new(PixFmt::Nv12, 3842, 2160).is_err());
        assert!(Layout::new(PixFmt::Bgrx, 3840, 2162).is_err());
        assert!(Layout::new(PixFmt::Bgrx, 0, 10).is_err());
        assert!(Layout::new(PixFmt::Nv12, 641, 400).is_err());
        assert!(Layout::new(PixFmt::Bgrx, 641, 401).is_ok());
        let l = Layout::new(PixFmt::Nv12, 640, 400).unwrap();
        assert_eq!((l.stride(), l.frame_bytes()), (640, 384_000));
        let b = Layout::new(PixFmt::Bgrx, 3, 2).unwrap();
        assert_eq!(
            (b.stride(), b.frame_bytes(), b.default_src_stride()),
            (12, 24, 12)
        );
    }

    /// A padded NV12 block: Y rows then UV rows, each `stride` long, padding filled with 0xEE.
    fn padded_nv12(w: usize, h: usize, stride: usize) -> Vec<u8> {
        let mut v = vec![0xEE; stride * h + stride * h / 2];
        for r in 0..h {
            for c in 0..w {
                v[r * stride + c] = (r * 7 + c) as u8 & 0x7F;
            }
        }
        for r in 0..h / 2 {
            for c in 0..w {
                v[stride * h + r * stride + c] = 0x80 | ((r + c) as u8 & 0x3F);
            }
        }
        v
    }

    #[test]
    fn nv12_single_block_with_padding() {
        let (w, h, stride) = (6, 4, 8);
        let src = padded_nv12(w, h, stride);
        let l = Layout::new(PixFmt::Nv12, w as u32, h as u32).unwrap();
        let mut out = Vec::new();
        pack(&l, &[Plane { data: &src, stride }], &mut out).unwrap();
        assert_eq!(out.len(), w * h * 3 / 2);
        assert!(!out.contains(&0xEE), "padding leaked into the output");
        assert_eq!(&out[..w], &src[..w]);
        assert_eq!(&out[w..2 * w], &src[stride..stride + w]);
        assert_eq!(&out[w * h..w * h + w], &src[stride * h..stride * h + w]);
    }

    #[test]
    fn nv12_two_planes() {
        let (w, h) = (4, 2);
        let y: Vec<u8> = (0..16).collect(); // stride 8
        let uv: Vec<u8> = (100..108).collect(); // one UV row, stride 8
        let l = Layout::new(PixFmt::Nv12, w, h).unwrap();
        let mut out = Vec::new();
        let planes = [
            Plane {
                data: &y,
                stride: 8,
            },
            Plane {
                data: &uv,
                stride: 8,
            },
        ];
        pack(&l, &planes, &mut out).unwrap();
        assert_eq!(out, [0, 1, 2, 3, 8, 9, 10, 11, 100, 101, 102, 103]);
    }

    #[test]
    fn bgrx_rows_and_default_stride() {
        let l = Layout::new(PixFmt::Bgrx, 2, 2).unwrap();
        let src: Vec<u8> = (0..16).collect();
        let mut out = Vec::new();
        pack(
            &l,
            &[Plane {
                data: &src,
                stride: 0,
            }],
            &mut out,
        )
        .unwrap();
        assert_eq!(out, src);
        let padded: Vec<u8> = (0..20).collect(); // stride 12, last row needs only 8
        pack(
            &l,
            &[Plane {
                data: &padded[..20],
                stride: 12,
            }],
            &mut out,
        )
        .unwrap();
        assert_eq!(
            out,
            [0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]
        );
    }

    #[test]
    fn short_or_hostile_buffers_are_refused_not_read_past() {
        let l = Layout::new(PixFmt::Nv12, 640, 400).unwrap();
        let small = vec![0u8; 640 * 400]; // Y only, no UV
        let mut out = Vec::new();
        assert!(pack(
            &l,
            &[Plane {
                data: &small,
                stride: 640
            }],
            &mut out
        )
        .is_err());
        assert!(pack(
            &l,
            &[Plane {
                data: &small,
                stride: 320
            }],
            &mut out
        )
        .is_err());
        assert!(pack(
            &l,
            &[Plane {
                data: &small,
                stride: usize::MAX / 2
            }],
            &mut out
        )
        .is_err());
        assert!(pack(&l, &[], &mut out).is_err());
    }
}
