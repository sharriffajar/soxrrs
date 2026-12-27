#![forbid(unsafe_code)]

//! Core resampling abstractions for `soxrrs`.

/// Supported audio sample encodings matching `soxr_datatype_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleType {
    Float32I,
    Float64I,
    Int32I,
    Int16I,
    Float32S,
    Float64S,
    Int32S,
    Int16S,
}

/// Quality preset tiers matching `libsoxr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreset {
    Quick,
    Low,
    Medium,
    High,
    VeryHigh,
}

/// Version string reported by `soxrrs`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
