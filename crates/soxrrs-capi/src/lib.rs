//! Drop-in `libsoxr.so.0` C ABI boundary for `soxrrs`.
//!
//! All `unsafe` code in the workspace is strictly isolated in this crate.

use std::ffi::c_char;

static VERSION_CSTR: &[u8] = concat!("libsoxr-soxrrs ", env!("CARGO_PKG_VERSION"), "\0").as_bytes();
static ENGINE_CSTR: &[u8] = b"soxrrs\0";

#[no_mangle]
pub extern "C" fn soxr_version() -> *const c_char {
    VERSION_CSTR.as_ptr().cast()
}

#[no_mangle]
pub extern "C" fn soxr_engine(_soxr: *const core::ffi::c_void) -> *const c_char {
    ENGINE_CSTR.as_ptr().cast()
}
