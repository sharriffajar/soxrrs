# Design Docs

Index dokumen desain untuk `soxrrs` (pure-Rust drop-in `libsoxr.so.0` audio resampler):

- [soxr_pure_rust_resampler.md](soxr_pure_rust_resampler.md): Arsitektur workspace 4 crate (`soxrrs-core`, `soxrrs-capi`, `soxrrs-diff-test`, facade `soxrrs`), pemetaan penuh 18 simbol `libsoxr.so.0`, layout `#[repr(C)]` (`soxr_io_spec_t`, `soxr_quality_spec_t`, `soxr_runtime_spec_t`), pemetaan preset kualitas SoX ke mesin resampling pure-Rust (`rubato`), strategi paritas THD+N/SNR/alias rejection, dan rencana `LD_PRELOAD` ke FFmpeg `libswresample`.
