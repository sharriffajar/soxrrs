//! Zero-dependency WebAssembly bindings for the `soxrrs` browser playground.
//!
//! Exports a minimal C-ABI surface over linear memory so `web/index.html` can load
//! `soxrrs_web.wasm` directly with `WebAssembly.instantiateStreaming` (no bundler).

use std::slice;

use soxrrs_core::{IoSpec, QualityPreset, QualitySpec, Resampler, RuntimeSpec, SampleType};

/// Allocate a byte buffer in WASM linear memory for JS input/output arrays.
#[no_mangle]
pub extern "C" fn soxrrs_wasm_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// Free a byte buffer previously returned by `soxrrs_wasm_alloc`.
///
/// # Safety
/// `ptr` and `len` must match the original allocation from `soxrrs_wasm_alloc`.
#[no_mangle]
pub unsafe extern "C" fn soxrrs_wasm_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        drop(Vec::from_raw_parts(ptr, 0, len));
    }
}

/// Resample an interleaved `f32` audio buffer.
///
/// `quality`: `0` = Quick, `1` = Low, `2` = Medium, `3` = High, `4` = VeryHigh.
/// Returns the number of output **frames** written to `out_ptr`, or `0` on invalid args.
///
/// # Safety
/// `in_ptr` must be valid for `in_frames * channels` `f32` values and `out_ptr`
/// must be valid for `out_cap_frames * channels` `f32` values.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn soxrrs_wasm_resample_f32(
    in_ptr: *const f32,
    in_frames: usize,
    channels: usize,
    in_rate: f64,
    out_rate: f64,
    quality: u32,
    out_ptr: *mut f32,
    out_cap_frames: usize,
) -> usize {
    if in_ptr.is_null()
        || out_ptr.is_null()
        || channels == 0
        || in_frames == 0
        || out_cap_frames == 0
    {
        return 0;
    }
    let preset = match quality {
        0 => QualityPreset::Quick,
        1 => QualityPreset::Low,
        2 => QualityPreset::Medium,
        4 => QualityPreset::VeryHigh,
        _ => QualityPreset::High,
    };
    let Ok(mut r) = Resampler::new(
        in_rate,
        out_rate,
        channels,
        IoSpec::new(SampleType::Float32I, SampleType::Float32I),
        QualitySpec::from_preset(preset),
        RuntimeSpec::new(1),
    ) else {
        return 0;
    };

    let input = slice::from_raw_parts(in_ptr, in_frames * channels);
    let output = slice::from_raw_parts_mut(out_ptr, out_cap_frames * channels);
    let p1 = r.process_f32(Some(input), output);
    let rem = out_cap_frames.saturating_sub(p1.odone);
    let p2 = if rem > 0 {
        r.process_f32(None, &mut output[p1.odone * channels..])
    } else {
        soxrrs_core::ProcessResult::default()
    };
    p1.odone + p2.odone
}
