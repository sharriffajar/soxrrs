//! Pure-Rust DSP primitives: Kaiser-Bessel window, windowed-sinc polyphase filter bank,
//! and cubic Hermite interpolation for `SOXR_QQ`.

use std::f64::consts::PI;

/// Modified Bessel function of the first kind, order zero (`I0(x)`).
/// Accurate to ~1e-16 across typical Kaiser beta values (0..25).
pub fn bessel_i0(x: f64) -> f64 {
    let ax = x.abs();
    let half_x = 0.5 * ax;
    let half_x_sq = half_x * half_x;
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    for k in 1..60 {
        term *= half_x_sq / ((k * k) as f64);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// Kaiser window beta parameter from desired stopband attenuation in dB.
pub fn kaiser_beta(attenuation_db: f64) -> f64 {
    if attenuation_db > 50.0 {
        0.1102 * (attenuation_db - 8.7)
    } else if attenuation_db >= 21.0 {
        0.5842 * (attenuation_db - 21.0).powf(0.4) + 0.07886 * (attenuation_db - 21.0)
    } else {
        0.0
    }
}

/// Normalized sinc function: `sin(pi * x) / (pi * x)`.
#[inline]
pub fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = PI * x;
        px.sin() / px
    }
}

/// Compute the greatest common divisor of two positive `u64` values.
fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// If `input_rate / output_rate` reduces to an exact rational `num / den` with
/// `1 <= den <= max_den`, return `Some((num, den))`.
///
/// Examples:
/// - `44100 / 48000` -> `Some((147, 160))`
/// - `48000 / 44100` -> `Some((160, 147))`
/// - `96000 / 48000` -> `Some((2, 1))`
/// - `48000 / 16000` -> `Some((3, 1))`
pub fn exact_rational_ratio(input_rate: f64, output_rate: f64, max_den: u64) -> Option<(u64, u64)> {
    // Only apply to integer sample rates (exact representation in u64).
    let ri = input_rate.round();
    let ro = output_rate.round();
    if (input_rate - ri).abs() > 1e-9 || (output_rate - ro).abs() > 1e-9 {
        return None;
    }
    if ri < 1.0 || ro < 1.0 || ri > 10_000_000.0 || ro > 10_000_000.0 {
        return None;
    }
    let a = ri as u64;
    let b = ro as u64;
    let g = gcd_u64(a, b);
    let num = a / g;
    let den = b / g;
    if den >= 1 && den <= max_den && num >= 1 {
        Some((num, den))
    } else {
        None
    }
}

/// Oversampled Kaiser-windowed sinc filter bank with cubic sub-phase interpolation,
/// plus an exact zero-interpolation polyphase fast path for rational rate ratios.
#[derive(Debug, Clone)]
pub struct SincFilterBank {
    /// Total number of taps per phase (`2 * half_len`).
    pub taps: usize,
    /// Number of samples before center (`taps / 2`).
    pub half_len: usize,
    /// Number of tabulated sub-phases in `[0, 1)`.
    pub phases: usize,
    /// Filter bank stored as `[phase][tap]`.
    /// When `exact_polyphase` is true, stores exactly `phases` rows (no guard rows,
    /// no cubic interpolation). Otherwise stores `phases + 4` rows for branchless
    /// cubic Lagrange interpolation.
    coeffs: Vec<f64>,
    /// Optional `f32` copy of `coeffs` for SIMD-friendly `LQ`/`MQ`/`HQ` exact polyphase evaluation.
    coeffs_f32: Vec<f32>,
    /// True when using fast 4-point cubic interpolation (`SOXR_QQ`).
    pub is_quick: bool,
    /// True when using exact rational polyphase lookup (zero interpolation between phases).
    pub exact_polyphase: bool,
    /// True when `coeffs_f32` is populated and safe to use for `evaluate_phase_f32`.
    pub has_f32: bool,
    /// Normalized cutoff frequency used when building the kernel.
    pub cutoff: f64,
}

impl SincFilterBank {
    /// Create a fast 4-point cubic interpolator (`SOXR_QQ`).
    pub fn quick() -> Self {
        Self {
            taps: 4,
            half_len: 2,
            phases: 1,
            coeffs: Vec::new(),
            coeffs_f32: Vec::new(),
            is_quick: true,
            exact_polyphase: false,
            has_f32: false,
            cutoff: 1.0,
        }
    }

    /// Build an exact rational polyphase filter bank with `num_phases` exact phases.
    /// Zero interpolation error between phases and 4× fewer FLOPs/memory reads than
    /// the general cubic-interpolated bank.
    pub fn design_polyphase(
        attenuation_db: f64,
        passband_end: f64,
        io_ratio: f64,
        num_phases: usize,
    ) -> Self {
        let downsample_scale = if io_ratio > 1.0 { 1.0 / io_ratio } else { 1.0 };
        let pb = passband_end.clamp(0.5, 0.985);
        let transition_out = (1.0 - pb).max(0.012);
        let cutoff_out = pb + 0.5 * transition_out;
        let cutoff = (cutoff_out * downsample_scale).clamp(1e-4, 0.995);

        let delta_omega = (transition_out * downsample_scale * PI).max(1e-4);
        let est_taps = ((attenuation_db - 7.95) / (2.285 * delta_omega)).ceil() as usize;
        // Round taps up to multiple of 4 for clean 4-way unrolling / SIMD auto-vectorization.
        let half_len = est_taps.div_ceil(2).clamp(16, 512).div_ceil(2) * 2;
        let taps = half_len * 2;

        let beta = kaiser_beta(attenuation_db);
        let i0_beta = bessel_i0(beta);
        let phases = num_phases.max(1);

        let mut coeffs = vec![0.0_f64; phases * taps];
        let half_span = half_len as f64;

        for p_idx in 0..phases {
            let frac = p_idx as f64 / phases as f64;
            let row_slice = &mut coeffs[p_idx * taps..(p_idx + 1) * taps];

            let mut sum = 0.0_f64;
            for (t, coeff) in row_slice.iter_mut().enumerate() {
                let d = (t as f64 - (half_len as f64 - 1.0)) - frac;
                let u = d / half_span;
                let val = if u.abs() >= 1.0 {
                    0.0
                } else {
                    let window = bessel_i0(beta * (1.0 - u * u).max(0.0).sqrt()) / i0_beta;
                    cutoff * sinc(cutoff * d) * window
                };
                *coeff = val;
                sum += val;
            }
            if sum.abs() > 1e-12 {
                let inv = 1.0 / sum;
                for coeff in row_slice.iter_mut() {
                    *coeff *= inv;
                }
            }
        }

        let has_f32 = attenuation_db <= 140.0;
        let coeffs_f32 = if has_f32 {
            coeffs.iter().map(|&v| v as f32).collect()
        } else {
            Vec::new()
        };

        Self {
            taps,
            half_len,
            phases,
            coeffs,
            coeffs_f32,
            is_quick: false,
            exact_polyphase: true,
            has_f32,
            cutoff,
        }
    }

    /// Build a Kaiser-windowed sinc filter bank.
    ///
    /// - `attenuation_db`: target stopband attenuation (e.g., 108 for LQ/MQ, 132 for HQ, 175 for VHQ)
    /// - `passband_end`: fraction of output Nyquist to preserve (e.g., 0.9137 for HQ)
    /// - `io_ratio`: `input_rate / output_rate` (values > 1.0 mean downsampling)
    pub fn design(attenuation_db: f64, passband_end: f64, io_ratio: f64) -> Self {
        // Cutoff relative to input sample rate (where input Nyquist = 1.0).
        let downsample_scale = if io_ratio > 1.0 { 1.0 / io_ratio } else { 1.0 };
        // Place -6 dB cutoff midway between passband_end and 1.0 (stopband_begin).
        let pb = passband_end.clamp(0.5, 0.985);
        let transition_out = (1.0 - pb).max(0.012);
        let cutoff_out = pb + 0.5 * transition_out;
        let cutoff = (cutoff_out * downsample_scale).clamp(1e-4, 0.995);

        // Kaiser window length formula: N ≈ (A - 7.95) / (2.285 * delta_omega)
        // delta_omega = transition_out * downsample_scale * pi
        let delta_omega = (transition_out * downsample_scale * PI).max(1e-4);
        let est_taps = ((attenuation_db - 7.95) / (2.285 * delta_omega)).ceil() as usize;
        // Clamp to sensible bounds to keep memory and CPU reasonable even for extreme ratios.
        let half_len = est_taps.div_ceil(2).clamp(16, 512);
        let taps = half_len * 2;

        let beta = kaiser_beta(attenuation_db);
        let i0_beta = bessel_i0(beta);
        let phases = if attenuation_db >= 150.0 {
            512
        } else if attenuation_db >= 120.0 {
            256
        } else {
            128
        };

        // Allocate `phases + 4` rows to cover p=-1, 0..phases, phases+1, phases+2
        // without boundary branching during cubic interpolation.
        let rows = phases + 4;
        let mut coeffs = vec![0.0_f64; rows * taps];
        let half_span = half_len as f64;

        for row in 0..rows {
            // Phase offset in [-1/phases, 1 + 2/phases)
            let p_idx = row as isize - 1;
            let frac = p_idx as f64 / phases as f64;
            let row_slice = &mut coeffs[row * taps..(row + 1) * taps];

            let mut sum = 0.0_f64;
            for (t, coeff) in row_slice.iter_mut().enumerate() {
                // Distance from fractional sample position (t = half_len - 1 is d = -frac).
                let d = (t as f64 - (half_len as f64 - 1.0)) - frac;
                let u = d / half_span;
                let val = if u.abs() >= 1.0 {
                    0.0
                } else {
                    let window = bessel_i0(beta * (1.0 - u * u).max(0.0).sqrt()) / i0_beta;
                    cutoff * sinc(cutoff * d) * window
                };
                *coeff = val;
                sum += val;
            }

            // Normalize DC gain of each phase to exactly 1.0 (eliminates passband gain ripple).
            if sum.abs() > 1e-12 {
                let inv = 1.0 / sum;
                for coeff in row_slice.iter_mut() {
                    *coeff *= inv;
                }
            }
        }

        Self {
            taps,
            half_len,
            phases,
            coeffs,
            coeffs_f32: Vec::new(),
            is_quick: false,
            exact_polyphase: false,
            has_f32: false,
            cutoff,
        }
    }

    /// Evaluate exact polyphase row `phase_idx` in `f32` with 8-way unrolling (SIMD-friendly).
    #[inline]
    pub fn evaluate_phase_f32(&self, buf: &[f32], center_idx: usize, phase_idx: usize) -> f32 {
        let taps = self.taps;
        let start = center_idx - (self.half_len - 1);
        let x = &buf[start..start + taps];
        let c = &self.coeffs_f32[phase_idx * taps..(phase_idx + 1) * taps];

        let mut s0 = 0.0_f32;
        let mut s1 = 0.0_f32;
        let mut s2 = 0.0_f32;
        let mut s3 = 0.0_f32;
        let mut s4 = 0.0_f32;
        let mut s5 = 0.0_f32;
        let mut s6 = 0.0_f32;
        let mut s7 = 0.0_f32;
        let mut xi = x.chunks_exact(8);
        let mut ci = c.chunks_exact(8);
        for (xc, cc) in xi.by_ref().zip(ci.by_ref()) {
            s0 += xc[0] * cc[0];
            s1 += xc[1] * cc[1];
            s2 += xc[2] * cc[2];
            s3 += xc[3] * cc[3];
            s4 += xc[4] * cc[4];
            s5 += xc[5] * cc[5];
            s6 += xc[6] * cc[6];
            s7 += xc[7] * cc[7];
        }
        let mut sum = ((s0 + s1) + (s2 + s3)) + ((s4 + s5) + (s6 + s7));
        for (&xv, &cv) in xi.remainder().iter().zip(ci.remainder().iter()) {
            sum += xv * cv;
        }
        sum
    }

    /// Evaluate the exact polyphase row `phase_idx` at `buf[center_idx]`.
    /// Uses 4-way unrolled accumulation for clean SIMD auto-vectorization.
    #[inline]
    pub fn evaluate_phase(&self, buf: &[f64], center_idx: usize, phase_idx: usize) -> f64 {
        let taps = self.taps;
        let start = center_idx - (self.half_len - 1);
        let x = &buf[start..start + taps];
        let c = &self.coeffs[phase_idx * taps..(phase_idx + 1) * taps];

        let mut s0 = 0.0_f64;
        let mut s1 = 0.0_f64;
        let mut s2 = 0.0_f64;
        let mut s3 = 0.0_f64;
        let mut xi = x.chunks_exact(4);
        let mut ci = c.chunks_exact(4);
        for (xc, cc) in xi.by_ref().zip(ci.by_ref()) {
            s0 += xc[0] * cc[0];
            s1 += xc[1] * cc[1];
            s2 += xc[2] * cc[2];
            s3 += xc[3] * cc[3];
        }
        let mut sum = (s0 + s1) + (s2 + s3);
        for (&xv, &cv) in xi.remainder().iter().zip(ci.remainder().iter()) {
            sum += xv * cv;
        }
        sum
    }

    /// Evaluate the exact polyphase row `phase_idx` for a stereo pair sharing one coeff read.
    #[inline]
    pub fn evaluate_phase_stereo(
        &self,
        buf_l: &[f64],
        buf_r: &[f64],
        center_idx: usize,
        phase_idx: usize,
    ) -> (f64, f64) {
        let taps = self.taps;
        let start = center_idx - (self.half_len - 1);
        let xl = &buf_l[start..start + taps];
        let xr = &buf_r[start..start + taps];
        let c = &self.coeffs[phase_idx * taps..(phase_idx + 1) * taps];

        let mut l0 = 0.0_f64;
        let mut l1 = 0.0_f64;
        let mut r0 = 0.0_f64;
        let mut r1 = 0.0_f64;
        let mut l2 = 0.0_f64;
        let mut l3 = 0.0_f64;
        let mut r2 = 0.0_f64;
        let mut r3 = 0.0_f64;
        let mut xli = xl.chunks_exact(4);
        let mut xri = xr.chunks_exact(4);
        let mut ci = c.chunks_exact(4);
        for ((lc, rc), cc) in xli.by_ref().zip(xri.by_ref()).zip(ci.by_ref()) {
            let c0 = cc[0];
            let c1 = cc[1];
            let c2 = cc[2];
            let c3 = cc[3];
            l0 += lc[0] * c0;
            r0 += rc[0] * c0;
            l1 += lc[1] * c1;
            r1 += rc[1] * c1;
            l2 += lc[2] * c2;
            r2 += rc[2] * c2;
            l3 += lc[3] * c3;
            r3 += rc[3] * c3;
        }
        let mut sum_l = (l0 + l1) + (l2 + l3);
        let mut sum_r = (r0 + r1) + (r2 + r3);
        for ((&lv, &rv), &cv) in xli
            .remainder()
            .iter()
            .zip(xri.remainder().iter())
            .zip(ci.remainder().iter())
        {
            sum_l += lv * cv;
            sum_r += rv * cv;
        }
        (sum_l, sum_r)
    }

    /// Evaluate the resampled output at `buf[center_idx + frac]`.
    ///
    /// Caller guarantees `center_idx >= half_len - 1` and `center_idx + half_len < buf.len()`.
    #[inline]
    pub fn evaluate(&self, buf: &[f64], center_idx: usize, frac: f64) -> f64 {
        if self.is_quick {
            // 4-point Catmull-Rom cubic interpolation.
            let p0 = buf[center_idx - 1];
            let p1 = buf[center_idx];
            let p2 = buf[center_idx + 1];
            let p3 = buf[center_idx + 2];
            let t = frac;
            let t2 = t * t;
            let t3 = t2 * t;
            return 0.5
                * ((2.0 * p1)
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
        }

        let taps = self.taps;
        let start = center_idx - (self.half_len - 1);
        let x = &buf[start..start + taps];

        let pf = frac * self.phases as f64;
        let p_floor = pf.floor() as isize;
        let alpha = pf - p_floor as f64;

        // Clamp row index safely within precomputed table (rows include -1 and phases..phases+2).
        let base_row = (p_floor.clamp(0, self.phases as isize - 1) as usize) + 1;
        let c0 = &self.coeffs[(base_row - 1) * taps..base_row * taps];
        let c1 = &self.coeffs[base_row * taps..(base_row + 1) * taps];
        let c2 = &self.coeffs[(base_row + 1) * taps..(base_row + 2) * taps];
        let c3 = &self.coeffs[(base_row + 2) * taps..(base_row + 3) * taps];

        // 4-point Lagrange weights for cubic interpolation between adjacent sub-phases.
        let a = alpha;
        let w0 = -a * (a - 1.0) * (a - 2.0) * (1.0 / 6.0);
        let w1 = (a + 1.0) * (a - 1.0) * (a - 2.0) * 0.5;
        let w2 = -(a + 1.0) * a * (a - 2.0) * 0.5;
        let w3 = (a + 1.0) * a * (a - 1.0) * (1.0 / 6.0);

        let mut acc0 = 0.0_f64;
        let mut acc1 = 0.0_f64;
        let mut acc2 = 0.0_f64;
        let mut acc3 = 0.0_f64;
        for i in 0..taps {
            let s = x[i];
            acc0 += s * c0[i];
            acc1 += s * c1[i];
            acc2 += s * c2[i];
            acc3 += s * c3[i];
        }
        acc0 * w0 + acc1 * w1 + acc2 * w2 + acc3 * w3
    }
}
