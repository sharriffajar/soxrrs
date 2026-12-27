//! Sample format, quality, I/O, and runtime specifications matching `libsoxr`.

/// Supported audio sample encodings matching `soxr_datatype_t`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum SampleType {
    Float32I = 0,
    Float64I = 1,
    Int32I = 2,
    Int16I = 3,
    Float32S = 4,
    Float64S = 5,
    Int32S = 6,
    Int16S = 7,
}

impl SampleType {
    pub fn from_c(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Float32I),
            1 => Some(Self::Float64I),
            2 => Some(Self::Int32I),
            3 => Some(Self::Int16I),
            4 => Some(Self::Float32S),
            5 => Some(Self::Float64S),
            6 => Some(Self::Int32S),
            7 => Some(Self::Int16S),
            _ => None,
        }
    }

    #[inline]
    pub fn is_split(self) -> bool {
        (self as i32) >= 4
    }

    #[inline]
    pub fn sample_size_bytes(self) -> usize {
        match self {
            Self::Float32I | Self::Float32S | Self::Int32I | Self::Int32S => 4,
            Self::Float64I | Self::Float64S => 8,
            Self::Int16I | Self::Int16S => 2,
        }
    }
}

/// Quality preset tiers matching `libsoxr` recipes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityPreset {
    Quick,
    Low,
    Medium,
    High,
    VeryHigh,
}

/// `libsoxr` quality recipe bit masks.
pub mod recipe {
    pub const QQ: u64 = 0;
    pub const LQ: u64 = 1;
    pub const MQ: u64 = 2;
    pub const BIT16: u64 = 3;
    pub const BIT20: u64 = 4;
    pub const BIT24: u64 = 5;
    pub const BIT28: u64 = 6;
    pub const BIT32: u64 = 7;

    pub const HQ: u64 = BIT20;
    pub const VHQ: u64 = BIT28;

    pub const LINEAR_PHASE: u64 = 0x00;
    pub const INTERMEDIATE_PHASE: u64 = 0x10;
    pub const MINIMUM_PHASE: u64 = 0x30;

    pub const STEEP_FILTER: u64 = 0x40;
    pub const ALLOW_ALIASING: u64 = 0x80;

    pub const QUALITY_MASK: u64 = 0x0f;
    pub const PHASE_MASK: u64 = 0x30;
}

/// `libsoxr` quality spec flag bits.
pub mod qflags {
    pub const ROLLOFF_SMALL: u64 = 0;
    pub const ROLLOFF_MEDIUM: u64 = 1;
    pub const ROLLOFF_NONE: u64 = 2;
    pub const HI_PREC_CLOCK: u64 = 8;
    pub const DOUBLE_PRECISION: u64 = 16;
    pub const VR: u64 = 32;
    pub const INTERNAL_FLAG_LSB: u64 = 0x8000_0000;
}

/// I/O format specification matching `soxr_io_spec_t`.
#[derive(Debug, Clone, Copy)]
pub struct IoSpec {
    pub itype: SampleType,
    pub otype: SampleType,
    pub scale: f64,
    pub flags: u64,
}

impl IoSpec {
    pub fn new(itype: SampleType, otype: SampleType) -> Self {
        Self {
            itype,
            otype,
            scale: 1.0,
            flags: 0,
        }
    }
}

impl Default for IoSpec {
    fn default() -> Self {
        Self::new(SampleType::Float32I, SampleType::Float32I)
    }
}

/// Quality specification matching `soxr_quality_spec_t`.
#[derive(Debug, Clone, Copy)]
pub struct QualitySpec {
    pub precision: f64,
    pub phase_response: f64,
    pub passband_end: f64,
    pub stopband_begin: f64,
    pub flags: u64,
}

impl QualitySpec {
    /// Build a `QualitySpec` matching system `libsoxr.so.0` (0.1.3) outputs.
    pub fn from_recipe(recipe_bits: u64, flags: u64) -> Self {
        let q = recipe_bits & recipe::QUALITY_MASK;
        let phase_response = match recipe_bits & recipe::PHASE_MASK {
            recipe::MINIMUM_PHASE => 0.0,
            recipe::INTERMEDIATE_PHASE => 25.0,
            _ => 50.0,
        };

        // Passband values audited directly from /lib/x86_64-linux-gnu/libsoxr.so.0 (0.1.3).
        let (precision, mut passband_end, default_flags): (f64, f64, u64) = match q {
            0 => (
                0.0,
                0.938866,
                qflags::INTERNAL_FLAG_LSB | qflags::ROLLOFF_MEDIUM,
            ),
            1 => (
                16.0,
                0.676270,
                qflags::INTERNAL_FLAG_LSB | qflags::ROLLOFF_MEDIUM,
            ),
            2 => (
                16.0,
                0.915881,
                qflags::INTERNAL_FLAG_LSB | qflags::ROLLOFF_MEDIUM,
            ),
            3 => (16.0, 0.915881, qflags::INTERNAL_FLAG_LSB),
            4 => (20.0, 0.913744, qflags::INTERNAL_FLAG_LSB),
            5 => (24.0, 0.912322, qflags::INTERNAL_FLAG_LSB),
            6 => (28.0, 0.911328, qflags::INTERNAL_FLAG_LSB),
            _ => (32.0, 0.910600, qflags::INTERNAL_FLAG_LSB),
        };

        if (recipe_bits & recipe::STEEP_FILTER) != 0 && precision >= 16.0 {
            passband_end = 0.990;
        }

        let stopband_begin = if (recipe_bits & recipe::ALLOW_ALIASING) != 0 {
            1.0 / passband_end.max(0.5)
        } else {
            1.0
        };

        Self {
            precision,
            phase_response,
            passband_end,
            stopband_begin,
            flags: default_flags | flags,
        }
    }

    pub fn from_preset(preset: QualityPreset) -> Self {
        let r = match preset {
            QualityPreset::Quick => recipe::QQ,
            QualityPreset::Low => recipe::LQ,
            QualityPreset::Medium => recipe::MQ,
            QualityPreset::High => recipe::HQ,
            QualityPreset::VeryHigh => recipe::VHQ,
        };
        Self::from_recipe(r, 0)
    }

    /// Approximate stopband attenuation in dB for filter design.
    pub fn attenuation_db(&self) -> f64 {
        if self.precision <= 0.0 {
            0.0
        } else {
            // libsoxr uses ~6.02 dB/bit + headroom.
            (self.precision * 6.020_599_9 + 12.0).clamp(60.0, 175.0)
        }
    }
}

impl Default for QualitySpec {
    fn default() -> Self {
        Self::from_preset(QualityPreset::High)
    }
}

/// Runtime specification matching `soxr_runtime_spec_t`.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeSpec {
    pub log2_min_dft_size: u32,
    pub log2_large_dft_size: u32,
    pub coef_size_kbytes: u32,
    pub num_threads: u32,
    pub flags: u64,
}

impl RuntimeSpec {
    pub fn new(num_threads: u32) -> Self {
        Self {
            log2_min_dft_size: 10,
            log2_large_dft_size: 17,
            coef_size_kbytes: 400,
            num_threads,
            flags: 0,
        }
    }
}

impl Default for RuntimeSpec {
    fn default() -> Self {
        Self::new(1)
    }
}
