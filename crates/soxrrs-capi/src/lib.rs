//! Drop-in `libsoxr.so.0` C ABI boundary for `soxrrs`.
//!
//! All `unsafe` code in the workspace is strictly isolated in this crate.

#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;

use soxrrs_core::{IoSpec, QualitySpec, Resampler, RuntimeSpec, SampleType};

static VERSION_CSTR: &[u8] = concat!("libsoxr-soxrrs ", env!("CARGO_PKG_VERSION"), "\0").as_bytes();
static ENGINE_CSTR: &[u8] = b"soxrrs\0";
static ERR_INVALID_HANDLE: &[u8] = b"invalid resampler handle\0";
static ERR_PANIC: &[u8] = b"internal panic inside soxrrs\0";
static ERR_NULL_ARG: &[u8] = b"null argument\0";
static ERR_BAD_SAMPLE_TYPE: &[u8] = b"unsupported sample datatype\0";

/// Exact C ABI layout of `soxr_io_spec_t` (32 bytes on x86_64-linux-gnu).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SoxrIoSpec {
    pub itype: c_int,
    pub otype: c_int,
    pub scale: f64,
    pub e: *mut c_void,
    pub flags: c_ulong,
}

/// Exact C ABI layout of `soxr_quality_spec_t` (48 bytes on x86_64-linux-gnu).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SoxrQualitySpec {
    pub precision: f64,
    pub phase_response: f64,
    pub passband_end: f64,
    pub stopband_begin: f64,
    pub e: *mut c_void,
    pub flags: c_ulong,
}

/// Exact C ABI layout of `soxr_runtime_spec_t` (32 bytes on x86_64-linux-gnu).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SoxrRuntimeSpec {
    pub log2_min_dft_size: c_uint,
    pub log2_large_dft_size: c_uint,
    pub coef_size_kbytes: c_uint,
    pub num_threads: c_uint,
    pub e: *mut c_void,
    pub flags: c_ulong,
}

pub type SoxrError = *const c_char;
pub type SoxrInputFn = Option<
    extern "C" fn(input_fn_state: *mut c_void, data: *mut *const c_void, len: usize) -> usize,
>;

/// Opaque handle behind `soxr_t`.
pub struct SoxrHandle {
    resampler: Resampler,
    error: Option<CString>,
    num_clips: usize,
    input_fn: SoxrInputFn,
    input_fn_state: *mut c_void,
    max_ilen: usize,
    /// Scratch plane slice buffers for split I/O (avoids per-call Vec allocation).
    in_planes: Vec<*const u8>,
    out_planes: Vec<*mut u8>,
}

impl SoxrHandle {
    fn set_err_msg(&mut self, msg: &str) -> SoxrError {
        let c = CString::new(msg).unwrap_or_else(|_| CString::new("soxrrs error").unwrap());
        let ptr = c.as_ptr();
        self.error = Some(c);
        ptr
    }

    fn current_error(&self) -> SoxrError {
        match &self.error {
            Some(c) => c.as_ptr(),
            None => ptr::null(),
        }
    }
}

fn io_from_c(spec: Option<&SoxrIoSpec>) -> Result<IoSpec, &'static str> {
    let Some(s) = spec else {
        return Ok(IoSpec::default());
    };
    let itype = SampleType::from_c(s.itype).ok_or("unsupported input datatype")?;
    let otype = SampleType::from_c(s.otype).ok_or("unsupported output datatype")?;
    let scale = if s.scale == 0.0 || !s.scale.is_finite() {
        1.0
    } else {
        s.scale
    };
    Ok(IoSpec {
        itype,
        otype,
        scale,
        flags: s.flags,
    })
}

fn quality_from_c(spec: Option<&SoxrQualitySpec>) -> QualitySpec {
    match spec {
        Some(s) => QualitySpec {
            precision: s.precision,
            phase_response: s.phase_response,
            passband_end: s.passband_end,
            stopband_begin: s.stopband_begin,
            flags: s.flags,
        },
        None => QualitySpec::default(),
    }
}

fn runtime_from_c(spec: Option<&SoxrRuntimeSpec>) -> RuntimeSpec {
    match spec {
        Some(s) => RuntimeSpec {
            log2_min_dft_size: s.log2_min_dft_size,
            log2_large_dft_size: s.log2_large_dft_size,
            coef_size_kbytes: s.coef_size_kbytes,
            num_threads: s.num_threads,
            flags: s.flags,
        },
        None => RuntimeSpec::default(),
    }
}

#[inline]
unsafe fn write_err_out(out: *mut SoxrError, msg: *const c_char) {
    if !out.is_null() {
        *out = msg;
    }
}

// ---------------------------------------------------------------------------
// 1. Version & error reporting
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn soxr_version() -> *const c_char {
    VERSION_CSTR.as_ptr().cast()
}

#[no_mangle]
pub extern "C" fn soxr_engine(_soxr: *const c_void) -> *const c_char {
    ENGINE_CSTR.as_ptr().cast()
}

#[no_mangle]
pub unsafe extern "C" fn soxr_error(soxr: *const SoxrHandle) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    (*soxr).current_error()
}

#[no_mangle]
pub unsafe extern "C" fn soxr_set_error(soxr: *mut SoxrHandle, error: SoxrError) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let handle = &mut *soxr;
    if error.is_null() {
        handle.error = None;
        ptr::null()
    } else {
        let s = CStr::from_ptr(error).to_string_lossy().into_owned();
        handle.set_err_msg(&s)
    }
}

// ---------------------------------------------------------------------------
// 2. Specification builders (value structs)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn soxr_io_spec(itype: c_int, otype: c_int) -> SoxrIoSpec {
    SoxrIoSpec {
        itype,
        otype,
        scale: 1.0,
        e: ptr::null_mut(),
        flags: 0,
    }
}

#[no_mangle]
pub extern "C" fn soxr_quality_spec(recipe: c_ulong, flags: c_ulong) -> SoxrQualitySpec {
    let q = QualitySpec::from_recipe(recipe, flags);
    SoxrQualitySpec {
        precision: q.precision,
        phase_response: q.phase_response,
        passband_end: q.passband_end,
        stopband_begin: q.stopband_begin,
        e: ptr::null_mut(),
        flags: q.flags,
    }
}

#[no_mangle]
pub extern "C" fn soxr_runtime_spec(num_threads: c_uint) -> SoxrRuntimeSpec {
    let rt = RuntimeSpec::new(num_threads);
    SoxrRuntimeSpec {
        log2_min_dft_size: rt.log2_min_dft_size,
        log2_large_dft_size: rt.log2_large_dft_size,
        coef_size_kbytes: rt.coef_size_kbytes,
        num_threads: rt.num_threads,
        e: ptr::null_mut(),
        flags: rt.flags,
    }
}

// ---------------------------------------------------------------------------
// 3. Resampler lifecycle
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn soxr_create(
    input_rate: f64,
    output_rate: f64,
    num_channels: c_uint,
    error: *mut SoxrError,
    io_spec: *const SoxrIoSpec,
    q_spec: *const SoxrQualitySpec,
    runtime_spec: *const SoxrRuntimeSpec,
) -> *mut SoxrHandle {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let io = match io_from_c(io_spec.as_ref()) {
            Ok(v) => v,
            Err(_) => {
                write_err_out(error, ERR_BAD_SAMPLE_TYPE.as_ptr().cast());
                return ptr::null_mut();
            }
        };
        let q = quality_from_c(q_spec.as_ref());
        let rt = runtime_from_c(runtime_spec.as_ref());
        match Resampler::new(input_rate, output_rate, num_channels as usize, io, q, rt) {
            Ok(resampler) => {
                write_err_out(error, ptr::null());
                let ch = resampler.num_channels();
                let handle = Box::new(SoxrHandle {
                    resampler,
                    error: None,
                    num_clips: 0,
                    input_fn: None,
                    input_fn_state: ptr::null_mut(),
                    max_ilen: 0,
                    in_planes: vec![ptr::null(); ch],
                    out_planes: vec![ptr::null_mut(); ch],
                });
                Box::into_raw(handle)
            }
            Err(e) => {
                let c = CString::new(e.to_string()).unwrap();
                // Leak small static error message? Avoid leak by using fixed message per variant.
                let msg = match e {
                    soxrrs_core::Error::InvalidRate => b"invalid sample rate\0".as_slice(),
                    soxrrs_core::Error::InvalidChannels => b"invalid channel count\0".as_slice(),
                    soxrrs_core::Error::InvalidSpec(_) => b"invalid spec\0".as_slice(),
                    soxrrs_core::Error::BufferTooSmall => b"buffer too small\0".as_slice(),
                };
                let _ = c;
                write_err_out(error, msg.as_ptr().cast());
                ptr::null_mut()
            }
        }
    }));
    match result {
        Ok(ptr) => ptr,
        Err(_) => {
            write_err_out(error, ERR_PANIC.as_ptr().cast());
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn soxr_clear(soxr: *mut SoxrHandle) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let handle = &mut *soxr;
    handle.resampler.clear();
    handle.num_clips = 0;
    handle.error = None;
    ptr::null()
}

#[no_mangle]
pub unsafe extern "C" fn soxr_delete(soxr: *mut SoxrHandle) {
    if !soxr.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(Box::from_raw(soxr));
        }));
    }
}

// ---------------------------------------------------------------------------
// 4. Configuration & runtime introspection
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn soxr_delay(soxr: *const SoxrHandle) -> f64 {
    if soxr.is_null() {
        return 0.0;
    }
    (*soxr).resampler.delay()
}

#[no_mangle]
pub unsafe extern "C" fn soxr_num_clips(soxr: *mut SoxrHandle) -> *mut usize {
    if soxr.is_null() {
        return ptr::null_mut();
    }
    let handle = &mut *soxr;
    handle.num_clips = handle.resampler.num_clips();
    &mut handle.num_clips
}

#[no_mangle]
pub unsafe extern "C" fn soxr_set_io_ratio(
    soxr: *mut SoxrHandle,
    io_ratio: f64,
    slew_len: usize,
) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let handle = &mut *soxr;
    match handle.resampler.set_io_ratio(io_ratio, slew_len) {
        Ok(()) => {
            handle.error = None;
            ptr::null()
        }
        Err(e) => handle.set_err_msg(&e.to_string()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn soxr_set_num_channels(
    soxr: *mut SoxrHandle,
    num_channels: c_uint,
) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let handle = &mut *soxr;
    match handle.resampler.set_num_channels(num_channels as usize) {
        Ok(()) => {
            handle.in_planes.resize(num_channels as usize, ptr::null());
            handle
                .out_planes
                .resize(num_channels as usize, ptr::null_mut());
            handle.error = None;
            ptr::null()
        }
        Err(e) => handle.set_err_msg(&e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// 5. Streaming & one-shot resampling
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn soxr_process(
    soxr: *mut SoxrHandle,
    ibuf: *const c_void,
    ilen: usize,
    idone: *mut usize,
    obuf: *mut c_void,
    olen: usize,
    odone: *mut usize,
) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let handle = &mut *soxr;
        let io = handle.resampler.io_spec();
        let ch = handle.resampler.num_channels();
        let is_in_split = io.itype.is_split();
        let is_out_split = io.otype.is_split();
        let in_sample_bytes = io.itype.sample_size_bytes();
        let out_sample_bytes = io.otype.sample_size_bytes();

        if obuf.is_null() && olen > 0 {
            return handle.set_err_msg("null output buffer");
        }
        if ibuf.is_null() && obuf.is_null() && olen == 0 {
            // End-of-stream / flush probe call used by FFmpeg (in=NULL, ilen=0, out=NULL, olen=0).
            handle.resampler.process_interleaved(None, 0, &mut [], 0);
            handle.num_clips = handle.resampler.num_clips();
            if !idone.is_null() {
                *idone = 0;
            }
            if !odone.is_null() {
                *odone = 0;
            }
            return ptr::null();
        }

        let res = if !is_in_split && !is_out_split {
            let in_slice = if ibuf.is_null() {
                None
            } else {
                Some(slice::from_raw_parts(
                    ibuf.cast::<u8>(),
                    ilen * ch * in_sample_bytes,
                ))
            };
            let out_slice = if olen == 0 || obuf.is_null() {
                &mut []
            } else {
                slice::from_raw_parts_mut(obuf.cast::<u8>(), olen * ch * out_sample_bytes)
            };
            handle
                .resampler
                .process_interleaved(in_slice, ilen, out_slice, olen)
        } else if is_in_split && is_out_split {
            // Zero-allocation fast path for up to 8 channels (covers mono, stereo, 5.1, 7.1).
            if ch <= 8 {
                let mut in_arr: [&[u8]; 8] = [&[]; 8];
                let in_opt = if ibuf.is_null() {
                    None
                } else {
                    let ptrs = slice::from_raw_parts(ibuf.cast::<*const u8>(), ch);
                    for (dst_slot, &p) in in_arr.iter_mut().take(ch).zip(ptrs.iter()) {
                        if p.is_null() && ilen > 0 {
                            return handle.set_err_msg("null split input channel pointer");
                        }
                        *dst_slot = if ilen == 0 || p.is_null() {
                            &[]
                        } else {
                            slice::from_raw_parts(p, ilen * in_sample_bytes)
                        };
                    }
                    Some(&in_arr[..ch])
                };
                let mut out_arr: [&mut [u8]; 8] = [
                    &mut [],
                    &mut [],
                    &mut [],
                    &mut [],
                    &mut [],
                    &mut [],
                    &mut [],
                    &mut [],
                ];
                let out_len = if !obuf.is_null() && olen > 0 {
                    let out_ptrs = slice::from_raw_parts(obuf.cast::<*mut u8>(), ch);
                    for (dst_slot, &p) in out_arr.iter_mut().take(ch).zip(out_ptrs.iter()) {
                        if p.is_null() {
                            return handle.set_err_msg("null split output channel pointer");
                        }
                        *dst_slot = slice::from_raw_parts_mut(p, olen * out_sample_bytes);
                    }
                    ch
                } else {
                    0
                };
                handle
                    .resampler
                    .process_split(in_opt, ilen, &mut out_arr[..out_len], olen)
            } else {
                let mut in_refs = Vec::with_capacity(ch);
                let in_opt = if ibuf.is_null() {
                    None
                } else {
                    let ptrs = slice::from_raw_parts(ibuf.cast::<*const u8>(), ch);
                    for &p in ptrs {
                        if p.is_null() && ilen > 0 {
                            return handle.set_err_msg("null split input channel pointer");
                        }
                        in_refs.push(if ilen == 0 || p.is_null() {
                            &[]
                        } else {
                            slice::from_raw_parts(p, ilen * in_sample_bytes)
                        });
                    }
                    Some(in_refs.as_slice())
                };
                let mut out_refs = Vec::with_capacity(ch);
                if !obuf.is_null() && olen > 0 {
                    let out_ptrs = slice::from_raw_parts(obuf.cast::<*mut u8>(), ch);
                    for &p in out_ptrs {
                        if p.is_null() {
                            return handle.set_err_msg("null split output channel pointer");
                        }
                        out_refs.push(slice::from_raw_parts_mut(p, olen * out_sample_bytes));
                    }
                }
                handle
                    .resampler
                    .process_split(in_opt, ilen, &mut out_refs, olen)
            }
        } else {
            return handle.set_err_msg("mixed interleaved/split I/O not yet supported");
        };

        handle.num_clips = handle.resampler.num_clips();
        if !idone.is_null() {
            *idone = res.idone;
        }
        if !odone.is_null() {
            *odone = res.odone;
        }
        ptr::null()
    }));

    match result {
        Ok(err) => err,
        Err(_) => ERR_PANIC.as_ptr().cast(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn soxr_set_input_fn(
    soxr: *mut SoxrHandle,
    input_fn: SoxrInputFn,
    input_fn_state: *mut c_void,
    max_ilen: usize,
) -> SoxrError {
    if soxr.is_null() {
        return ERR_INVALID_HANDLE.as_ptr().cast();
    }
    let handle = &mut *soxr;
    handle.input_fn = input_fn;
    handle.input_fn_state = input_fn_state;
    handle.max_ilen = if max_ilen == 0 { 4096 } else { max_ilen };
    handle.error = None;
    ptr::null()
}

#[no_mangle]
pub unsafe extern "C" fn soxr_output(
    soxr: *mut SoxrHandle,
    data: *mut c_void,
    len: usize,
) -> usize {
    if soxr.is_null() || (data.is_null() && len > 0) {
        return 0;
    }
    let handle = &mut *soxr;
    let Some(input_fn) = handle.input_fn else {
        return 0;
    };
    let out_sample_bytes = handle.resampler.io_spec().otype.sample_size_bytes();
    let ch = handle.resampler.num_channels();
    let is_split = handle.resampler.io_spec().otype.is_split();
    let mut produced = 0usize;

    while produced < len {
        let mut in_ptr: *const c_void = ptr::null();
        let got = input_fn(handle.input_fn_state, &mut in_ptr, handle.max_ilen);
        let mut odone = 0usize;
        let out_ptr = if is_split {
            // Split mode callback output not offset-shifted in place; require interleaved for multi-pull.
            data
        } else {
            data.cast::<u8>()
                .add(produced * ch * out_sample_bytes)
                .cast::<c_void>()
        };
        let err = soxr_process(
            soxr,
            if got == 0 { ptr::null() } else { in_ptr },
            got,
            ptr::null_mut(),
            out_ptr,
            len - produced,
            &mut odone,
        );
        if !err.is_null() {
            break;
        }
        produced += odone;
        if got == 0 && odone == 0 {
            break;
        }
    }
    produced
}

#[no_mangle]
pub unsafe extern "C" fn soxr_oneshot(
    input_rate: f64,
    output_rate: f64,
    num_channels: c_uint,
    ibuf: *const c_void,
    ilen: usize,
    idone: *mut usize,
    obuf: *mut c_void,
    olen: usize,
    odone: *mut usize,
    io_spec: *const SoxrIoSpec,
    q_spec: *const SoxrQualitySpec,
    runtime_spec: *const SoxrRuntimeSpec,
) -> SoxrError {
    if obuf.is_null() && olen > 0 {
        return ERR_NULL_ARG.as_ptr().cast();
    }
    let mut err: SoxrError = ptr::null();
    let soxr = soxr_create(
        input_rate,
        output_rate,
        num_channels,
        &mut err,
        io_spec,
        q_spec,
        runtime_spec,
    );
    if soxr.is_null() {
        return err;
    }
    let mut idone1 = 0usize;
    let mut odone1 = 0usize;
    let e1 = soxr_process(soxr, ibuf, ilen, &mut idone1, obuf, olen, &mut odone1);
    let mut odone2 = 0usize;
    let e2 = if e1.is_null() && odone1 < olen {
        let io = (*soxr).resampler.io_spec();
        if !io.otype.is_split() {
            let off = odone1 * (num_channels as usize) * io.otype.sample_size_bytes();
            let out_tail = obuf.cast::<u8>().add(off).cast::<c_void>();
            soxr_process(
                soxr,
                ptr::null(),
                0,
                ptr::null_mut(),
                out_tail,
                olen - odone1,
                &mut odone2,
            )
        } else {
            ptr::null()
        }
    } else {
        ptr::null()
    };
    soxr_delete(soxr);
    if !idone.is_null() {
        *idone = idone1;
    }
    if !odone.is_null() {
        *odone = odone1 + odone2;
    }
    if !e1.is_null() {
        e1
    } else {
        e2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_abi_struct_sizes_match_libsoxr() {
        assert_eq!(std::mem::size_of::<SoxrIoSpec>(), 32);
        assert_eq!(std::mem::size_of::<SoxrQualitySpec>(), 48);
        assert_eq!(std::mem::size_of::<SoxrRuntimeSpec>(), 32);
    }

    #[test]
    fn c_abi_spec_builders_match_system_values() {
        let q_hq = soxr_quality_spec(4, 0);
        assert_eq!(q_hq.precision, 20.0);
        assert_eq!(q_hq.phase_response, 50.0);
        assert!((q_hq.passband_end - 0.913744).abs() < 1e-6);
        assert_eq!(q_hq.stopband_begin, 1.0);
        assert_eq!(q_hq.flags, 0x8000_0000);

        let rt = soxr_runtime_spec(1);
        assert_eq!(rt.log2_min_dft_size, 10);
        assert_eq!(rt.log2_large_dft_size, 17);
        assert_eq!(rt.coef_size_kbytes, 400);
        assert_eq!(rt.num_threads, 1);
    }

    #[test]
    fn c_abi_null_handle_safety() {
        unsafe {
            assert!(!soxr_error(ptr::null()).is_null());
            assert!(!soxr_set_error(ptr::null_mut(), ptr::null()).is_null());
            assert!(!soxr_clear(ptr::null_mut()).is_null());
            soxr_delete(ptr::null_mut());
            assert_eq!(soxr_delay(ptr::null()), 0.0);
            assert!(soxr_num_clips(ptr::null_mut()).is_null());
            assert!(!soxr_set_io_ratio(ptr::null_mut(), 1.0, 0).is_null());
            assert!(!soxr_set_num_channels(ptr::null_mut(), 2).is_null());
            assert!(!soxr_process(
                ptr::null_mut(),
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
            )
            .is_null());
            assert!(!soxr_set_input_fn(ptr::null_mut(), None, ptr::null_mut(), 0).is_null());
            assert_eq!(soxr_output(ptr::null_mut(), ptr::null_mut(), 16), 0);
        }
    }

    #[test]
    fn c_abi_lazy_channels_clear_and_flush_probe() {
        unsafe {
            let io = soxr_io_spec(4, 4); // Float32S -> Float32S
            let q = soxr_quality_spec(4, 0); // HQ
            let mut err: SoxrError = ptr::null();
            let s = soxr_create(44100.0, 48000.0, 0, &mut err, &io, &q, ptr::null());
            assert!(!s.is_null());
            assert!(err.is_null());

            assert!(soxr_set_num_channels(s, 2).is_null());
            let ch0_in = vec![0.25_f32; 512];
            let ch1_in = vec![-0.25_f32; 512];
            let in_ptrs = [ch0_in.as_ptr().cast::<u8>(), ch1_in.as_ptr().cast::<u8>()];
            let mut ch0_out = vec![0.0_f32; 1024];
            let mut ch1_out = vec![0.0_f32; 1024];
            let out_ptrs = [
                ch0_out.as_mut_ptr().cast::<u8>(),
                ch1_out.as_mut_ptr().cast::<u8>(),
            ];
            let mut idone = 0usize;
            let mut odone = 0usize;
            assert!(soxr_process(
                s,
                in_ptrs.as_ptr().cast(),
                512,
                &mut idone,
                out_ptrs.as_ptr().cast_mut().cast(),
                1024,
                &mut odone,
            )
            .is_null());
            assert_eq!(idone, 512);
            assert!(odone > 0);

            // FFmpeg-style flush probe (in=NULL, ilen=0, out=NULL, olen=0)
            assert!(soxr_process(
                s,
                ptr::null(),
                0,
                &mut idone,
                ptr::null_mut(),
                0,
                &mut odone,
            )
            .is_null());

            assert!(soxr_clear(s).is_null());
            assert_eq!(soxr_delay(s), 0.0);
            soxr_delete(s);
        }
    }

    #[test]
    fn c_abi_extreme_ratios_and_io_ratio_slew() {
        unsafe {
            let io = soxr_io_spec(0, 0);
            let q = soxr_quality_spec(0, 0); // Quick for fast test
            for (in_r, out_r) in [(1000.0, 64000.0), (64000.0, 1000.0)] {
                let mut err: SoxrError = ptr::null();
                let s = soxr_create(in_r, out_r, 1, &mut err, &io, &q, ptr::null());
                assert!(!s.is_null());
                assert!(err.is_null());
                assert!(soxr_set_io_ratio(s, (in_r / out_r) * 1.05, 64).is_null());
                let inp = vec![0.1_f32; 256];
                let mut out = vec![0.0_f32; 256];
                let mut odone = 0usize;
                assert!(soxr_process(
                    s,
                    inp.as_ptr().cast(),
                    inp.len(),
                    ptr::null_mut(),
                    out.as_mut_ptr().cast(),
                    out.len(),
                    &mut odone,
                )
                .is_null());
                soxr_delete(s);
            }
        }
    }

    #[test]
    fn c_abi_callback_streaming_and_oneshot() {
        struct State {
            data: Vec<f32>,
            pos: usize,
        }
        extern "C" fn pull(state: *mut c_void, data: *mut *const c_void, len: usize) -> usize {
            unsafe {
                let st = &mut *(state.cast::<State>());
                if st.pos >= st.data.len() {
                    *data = ptr::null();
                    return 0;
                }
                let take = (st.data.len() - st.pos).min(len);
                *data = st.data[st.pos..].as_ptr().cast();
                st.pos += take;
                take
            }
        }

        unsafe {
            let io = soxr_io_spec(0, 0);
            let q = soxr_quality_spec(0, 0);
            let mut st = State {
                data: vec![0.5_f32; 1024],
                pos: 0,
            };
            let s = soxr_create(44100.0, 48000.0, 1, ptr::null_mut(), &io, &q, ptr::null());
            assert!(!s.is_null());
            assert!(
                soxr_set_input_fn(s, Some(pull), (&mut st as *mut State).cast(), 256).is_null()
            );
            let mut out = vec![0.0_f32; 2048];
            let got = soxr_output(s, out.as_mut_ptr().cast(), out.len());
            assert!(
                got > 1000 && got <= 1200,
                "unexpected callback output len: {got}"
            );
            soxr_delete(s);

            let mut os_out = vec![0.0_f32; 1200];
            let mut idone = 0usize;
            let mut odone = 0usize;
            let e = soxr_oneshot(
                44100.0,
                48000.0,
                1,
                st.data.as_ptr().cast(),
                st.data.len(),
                &mut idone,
                os_out.as_mut_ptr().cast(),
                os_out.len(),
                &mut odone,
                &io,
                &q,
                ptr::null(),
            );
            assert!(e.is_null());
            assert_eq!(idone, st.data.len());
            assert!(odone > 1000);
        }
    }
}
