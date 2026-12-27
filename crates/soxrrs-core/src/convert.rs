//! Sample-format conversion between `libsoxr` interleaved/split encodings and planar `f64`.

use crate::spec::SampleType;

const I16_SCALE: f64 = 32768.0; // 2^15
const I16_INV: f64 = 1.0 / 32768.0;
const I16_MAX: f64 = 32767.0;
const I16_MIN: f64 = -32768.0;

const I32_SCALE: f64 = 2_147_483_648.0; // 2^31
const I32_INV: f64 = 1.0 / 2_147_483_648.0;
const I32_MAX: f64 = 2_147_483_647.0;
const I32_MIN: f64 = -2_147_483_648.0;

#[inline]
fn read_f32_le(bytes: &[u8], idx: usize) -> f64 {
    let off = idx * 4;
    f32::from_ne_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as f64
}

#[inline]
fn read_f64_ne(bytes: &[u8], idx: usize) -> f64 {
    let off = idx * 8;
    f64::from_ne_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

#[inline]
fn read_i32_ne(bytes: &[u8], idx: usize) -> f64 {
    let off = idx * 4;
    i32::from_ne_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as f64
        * I32_INV
}

#[inline]
fn read_i16_ne(bytes: &[u8], idx: usize) -> f64 {
    let off = idx * 2;
    i16::from_ne_bytes([bytes[off], bytes[off + 1]]) as f64 * I16_INV
}

#[inline]
fn write_f32_ne(bytes: &mut [u8], idx: usize, v: f64) {
    let off = idx * 4;
    bytes[off..off + 4].copy_from_slice(&(v as f32).to_ne_bytes());
}

#[inline]
fn write_f64_ne(bytes: &mut [u8], idx: usize, v: f64) {
    let off = idx * 8;
    bytes[off..off + 8].copy_from_slice(&v.to_ne_bytes());
}

#[inline]
fn write_i32_ne(bytes: &mut [u8], idx: usize, v: f64, clips: &mut usize) {
    let scaled = (v * I32_SCALE).round();
    let clamped = if scaled > I32_MAX {
        *clips += 1;
        i32::MAX
    } else if scaled < I32_MIN {
        *clips += 1;
        i32::MIN
    } else {
        scaled as i32
    };
    let off = idx * 4;
    bytes[off..off + 4].copy_from_slice(&clamped.to_ne_bytes());
}

#[inline]
fn write_i16_ne(bytes: &mut [u8], idx: usize, v: f64, clips: &mut usize) {
    let scaled = (v * I16_SCALE).round();
    let clamped = if scaled > I16_MAX {
        *clips += 1;
        i16::MAX
    } else if scaled < I16_MIN {
        *clips += 1;
        i16::MIN
    } else {
        scaled as i16
    };
    let off = idx * 2;
    bytes[off..off + 2].copy_from_slice(&clamped.to_ne_bytes());
}

/// Read `frames` interleaved samples into planar `dst` buffers (one slice per channel).
pub fn read_interleaved(
    src: &[u8],
    itype: SampleType,
    channels: usize,
    frames: usize,
    dst: &mut [Vec<f64>],
    dst_offset: usize,
) {
    match itype {
        SampleType::Float32I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, slot) in dst.iter_mut().enumerate().take(channels) {
                    slot[dst_offset + f] = read_f32_le(src, base + ch);
                }
            }
        }
        SampleType::Float64I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, slot) in dst.iter_mut().enumerate().take(channels) {
                    slot[dst_offset + f] = read_f64_ne(src, base + ch);
                }
            }
        }
        SampleType::Int32I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, slot) in dst.iter_mut().enumerate().take(channels) {
                    slot[dst_offset + f] = read_i32_ne(src, base + ch);
                }
            }
        }
        SampleType::Int16I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, slot) in dst.iter_mut().enumerate().take(channels) {
                    slot[dst_offset + f] = read_i16_ne(src, base + ch);
                }
            }
        }
        _ => unreachable!("expected interleaved sample type"),
    }
}

/// Read `frames` split/planar samples into planar `dst` buffers.
pub fn read_split(
    src_planes: &[&[u8]],
    itype: SampleType,
    frames: usize,
    dst: &mut [Vec<f64>],
    dst_offset: usize,
) {
    for (ch, plane) in src_planes.iter().enumerate() {
        let out = &mut dst[ch][dst_offset..dst_offset + frames];
        match itype {
            SampleType::Float32S => {
                for (f, slot) in out.iter_mut().enumerate() {
                    *slot = read_f32_le(plane, f);
                }
            }
            SampleType::Float64S => {
                for (f, slot) in out.iter_mut().enumerate() {
                    *slot = read_f64_ne(plane, f);
                }
            }
            SampleType::Int32S => {
                for (f, slot) in out.iter_mut().enumerate() {
                    *slot = read_i32_ne(plane, f);
                }
            }
            SampleType::Int16S => {
                for (f, slot) in out.iter_mut().enumerate() {
                    *slot = read_i16_ne(plane, f);
                }
            }
            _ => unreachable!("expected split sample type"),
        }
    }
}

/// Write `frames` planar `f64` samples into an interleaved byte buffer, returning clip count.
pub fn write_interleaved(
    src: &[Vec<f64>],
    src_offset: usize,
    otype: SampleType,
    channels: usize,
    frames: usize,
    scale: f64,
    dst: &mut [u8],
) -> usize {
    let mut clips = 0usize;
    match otype {
        SampleType::Float32I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, plane) in src.iter().enumerate().take(channels) {
                    write_f32_ne(dst, base + ch, plane[src_offset + f] * scale);
                }
            }
        }
        SampleType::Float64I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, plane) in src.iter().enumerate().take(channels) {
                    write_f64_ne(dst, base + ch, plane[src_offset + f] * scale);
                }
            }
        }
        SampleType::Int32I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, plane) in src.iter().enumerate().take(channels) {
                    write_i32_ne(dst, base + ch, plane[src_offset + f] * scale, &mut clips);
                }
            }
        }
        SampleType::Int16I => {
            for f in 0..frames {
                let base = f * channels;
                for (ch, plane) in src.iter().enumerate().take(channels) {
                    write_i16_ne(dst, base + ch, plane[src_offset + f] * scale, &mut clips);
                }
            }
        }
        _ => unreachable!("expected interleaved sample type"),
    }
    clips
}

/// Write `frames` planar `f64` samples into split/planar byte buffers, returning clip count.
pub fn write_split(
    src: &[Vec<f64>],
    src_offset: usize,
    otype: SampleType,
    frames: usize,
    scale: f64,
    dst_planes: &mut [&mut [u8]],
) -> usize {
    let mut clips = 0usize;
    for (ch, plane) in dst_planes.iter_mut().enumerate() {
        let inp = &src[ch][src_offset..src_offset + frames];
        match otype {
            SampleType::Float32S => {
                for (f, &v) in inp.iter().enumerate() {
                    write_f32_ne(plane, f, v * scale);
                }
            }
            SampleType::Float64S => {
                for (f, &v) in inp.iter().enumerate() {
                    write_f64_ne(plane, f, v * scale);
                }
            }
            SampleType::Int32S => {
                for (f, &v) in inp.iter().enumerate() {
                    write_i32_ne(plane, f, v * scale, &mut clips);
                }
            }
            SampleType::Int16S => {
                for (f, &v) in inp.iter().enumerate() {
                    write_i16_ne(plane, f, v * scale, &mut clips);
                }
            }
            _ => unreachable!("expected split sample type"),
        }
    }
    clips
}
