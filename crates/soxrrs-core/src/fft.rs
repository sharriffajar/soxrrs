//! Pure-Rust zero-dependency radix-2 Cooley-Tukey complex FFT (`#![forbid(unsafe_code)]`).
//!
//! Uses Structure-of-Arrays (`re` and `im` slices) with small working sets per butterfly
//! so `rustc` keeps everything in registers and emits packed SIMD (`addpd`/`subpd`/`mulpd`)
//! on baseline SSE2 as well as AVX2/NEON.
//!
//! Provides both standard ordered (`forward`/`inverse`) and bit-reversed-spectrum
//! (`forward_dif` / `inverse_dit` / `inverse_dit_unscaled`) entry points. For overlap-save
//! convolution, precomputing the filter spectrum with `forward_dif` completely eliminates
//! per-block bit-reversal.

use std::f64::consts::PI;

#[inline]
fn butterfly_row_fwd(
    lo_r: &mut [f64],
    hi_r: &mut [f64],
    lo_i: &mut [f64],
    hi_i: &mut [f64],
    wr: &[f64],
    wi: &[f64],
) {
    let n = lo_r.len();
    assert!(
        hi_r.len() == n && lo_i.len() == n && hi_i.len() == n && wr.len() == n && wi.len() == n
    );
    for k in 0..n {
        let ur = lo_r[k];
        let ui = lo_i[k];
        let vr = hi_r[k];
        let vi = hi_i[k];
        let dr = ur - vr;
        let di = ui - vi;
        lo_r[k] = ur + vr;
        lo_i[k] = ui + vi;
        let w_r = wr[k];
        let w_i = wi[k];
        hi_r[k] = dr * w_r - di * w_i;
        hi_i[k] = dr * w_i + di * w_r;
    }
}

#[inline]
fn butterfly_row_inv(
    lo_r: &mut [f64],
    hi_r: &mut [f64],
    lo_i: &mut [f64],
    hi_i: &mut [f64],
    wr: &[f64],
    wi: &[f64],
) {
    let n = lo_r.len();
    assert!(
        hi_r.len() == n && lo_i.len() == n && hi_i.len() == n && wr.len() == n && wi.len() == n
    );
    for k in 0..n {
        let w_r = wr[k];
        let w_i = wi[k];
        let vr = hi_r[k];
        let vi = hi_i[k];
        let tr = vr * w_r - vi * w_i;
        let ti = vr * w_i + vi * w_r;
        let ur = lo_r[k];
        let ui = lo_i[k];
        lo_r[k] = ur + tr;
        lo_i[k] = ui + ti;
        hi_r[k] = ur - tr;
        hi_i[k] = ui - ti;
    }
}

/// Precomputed radix-2 complex FFT plan for a power-of-two length `n`.
#[derive(Debug, Clone)]
pub struct FftPlan {
    n: usize,
    /// Bit-reversal permutation indices of length `n`.
    bit_rev: Vec<usize>,
    /// Precomputed twiddle factors per radix-2 half-size `half = 1, 2, 4, ...`.
    /// Stored contiguously at offset `half - 1` (total length `n - 1`).
    tw_re: Vec<f64>,
    tw_im: Vec<f64>,
    /// Negated imaginary twiddles for inverse FFT (avoids per-element negation).
    tw_neg_im: Vec<f64>,
    inv_n: f64,
}

impl FftPlan {
    /// Create a new FFT plan for power-of-two size `n >= 2`.
    pub fn new(n: usize) -> Self {
        assert!(n >= 2 && n.is_power_of_two(), "FFT size must be power of 2");
        let log_n = n.trailing_zeros();

        let mut bit_rev = vec![0usize; n];
        for (i, slot) in bit_rev.iter_mut().enumerate() {
            *slot = i.reverse_bits() >> (usize::BITS - log_n);
        }

        let mut tw_re = Vec::with_capacity(n - 1);
        let mut tw_im = Vec::with_capacity(n - 1);
        let mut tw_neg_im = Vec::with_capacity(n - 1);
        let mut half = 1usize;
        while half < n {
            let step = -PI / (half as f64);
            for k in 0..half {
                let angle = step * (k as f64);
                let s = angle.sin();
                tw_re.push(angle.cos());
                tw_im.push(s);
                tw_neg_im.push(-s);
            }
            half <<= 1;
        }

        Self {
            n,
            bit_rev,
            tw_re,
            tw_im,
            tw_neg_im,
            inv_n: 1.0 / (n as f64),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.n
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// In-place forward complex FFT producing standard-order output.
    pub fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        self.forward_dif(re, im);
        self.bit_reverse_permute(re, im);
    }

    /// In-place inverse complex FFT accepting standard-order input.
    pub fn inverse(&self, re: &mut [f64], im: &mut [f64]) {
        self.bit_reverse_permute(re, im);
        self.inverse_dit(re, im);
    }

    /// In-place forward Decimation-In-Frequency FFT: standard-order input -> bit-reversed output.
    pub fn forward_dif(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;
        let mut step = n;

        // Large stages (half >= 4): packed vectorizable butterflies with zero spills.
        while step >= 8 {
            let half = step >> 1;
            let tw_off = half - 1;
            let wr_slice = &self.tw_re[tw_off..tw_off + half];
            let wi_slice = &self.tw_im[tw_off..tw_off + half];
            let mut base = 0usize;
            while base < n {
                let (lo_r, hi_r) = re[base..base + step].split_at_mut(half);
                let (lo_i, hi_i) = im[base..base + step].split_at_mut(half);
                butterfly_row_fwd(lo_r, hi_r, lo_i, hi_i, wr_slice, wi_slice);
                base += step;
            }
            step = half;
        }

        // Stage step = 4 (half = 2): twiddles are (1, 0) and (0, -1), zero multiplies.
        if n >= 4 {
            let mut i = 0;
            while i < n {
                let ur0 = re[i];
                let ui0 = im[i];
                let vr0 = re[i + 2];
                let vi0 = im[i + 2];
                re[i] = ur0 + vr0;
                im[i] = ui0 + vi0;
                re[i + 2] = ur0 - vr0;
                im[i + 2] = ui0 - vi0;

                let ur1 = re[i + 1];
                let ui1 = im[i + 1];
                let vr1 = re[i + 3];
                let vi1 = im[i + 3];
                let dr = ur1 - vr1;
                let di = ui1 - vi1;
                re[i + 1] = ur1 + vr1;
                im[i + 1] = ui1 + vi1;
                re[i + 3] = di;
                im[i + 3] = -dr;
                i += 4;
            }
        }

        // Final stage (step = 2): twiddle is (1, 0), zero multiplies.
        let mut i = 0;
        while i < n {
            let ur = re[i];
            let ui = im[i];
            let vr = re[i + 1];
            let vi = im[i + 1];
            re[i] = ur + vr;
            im[i] = ui + vi;
            re[i + 1] = ur - vr;
            im[i + 1] = ui - vi;
            i += 2;
        }
    }

    /// In-place inverse Decimation-In-Time FFT: bit-reversed input -> standard-order output.
    pub fn inverse_dit(&self, re: &mut [f64], im: &mut [f64]) {
        self.inverse_dit_unscaled(re, im);
        let scale = self.inv_n;
        for (r, i) in re.iter_mut().zip(im.iter_mut()) {
            *r *= scale;
            *i *= scale;
        }
    }

    /// In-place unscaled inverse Decimation-In-Time FFT (caller folds `1/N` into filter spectrum).
    pub fn inverse_dit_unscaled(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;

        // Stage 0 (half = 1): twiddle is (1, 0), zero multiplies.
        let mut i = 0;
        while i < n {
            let ur = re[i];
            let ui = im[i];
            let vr = re[i + 1];
            let vi = im[i + 1];
            re[i] = ur + vr;
            im[i] = ui + vi;
            re[i + 1] = ur - vr;
            im[i + 1] = ui - vi;
            i += 2;
        }

        // Stage 1 (half = 2): twiddles are (1, 0) and (0, +1), zero multiplies.
        if n >= 4 {
            let mut i = 0;
            while i < n {
                let ur0 = re[i];
                let ui0 = im[i];
                let vr0 = re[i + 2];
                let vi0 = im[i + 2];
                re[i] = ur0 + vr0;
                im[i] = ui0 + vi0;
                re[i + 2] = ur0 - vr0;
                im[i + 2] = ui0 - vi0;

                let ur1 = re[i + 1];
                let ui1 = im[i + 1];
                let vr1 = re[i + 3];
                let vi1 = im[i + 3];
                let tr = -vi1;
                let ti = vr1;
                re[i + 1] = ur1 + tr;
                im[i + 1] = ui1 + ti;
                re[i + 3] = ur1 - tr;
                im[i + 3] = ui1 - ti;
                i += 4;
            }
        }

        // Stages half >= 4: packed vectorizable butterflies with pre-negated tw_neg_im.
        let mut half = 4usize;
        while half < n {
            let step = half << 1;
            let tw_off = half - 1;
            let wr_slice = &self.tw_re[tw_off..tw_off + half];
            let wi_slice = &self.tw_neg_im[tw_off..tw_off + half];
            let mut base = 0usize;
            while base < n {
                let (lo_r, hi_r) = re[base..base + step].split_at_mut(half);
                let (lo_i, hi_i) = im[base..base + step].split_at_mut(half);
                butterfly_row_inv(lo_r, hi_r, lo_i, hi_i, wr_slice, wi_slice);
                base += step;
            }
            half = step;
        }
    }

    #[inline]
    fn bit_reverse_permute(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;
        for (i, &j) in self.bit_rev.iter().enumerate().take(n) {
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_roundtrip_impulse_and_random() {
        for &n in &[8, 64, 1024, 2048, 4096] {
            let plan = FftPlan::new(n);
            let orig_re: Vec<f64> = (0..n).map(|i| ((i * 37) % 101) as f64 / 50.0 - 1.0).collect();
            let orig_im: Vec<f64> = (0..n).map(|i| ((i * 53) % 97) as f64 / 48.0 - 1.0).collect();

            // Ordered roundtrip
            let mut re = orig_re.clone();
            let mut im = orig_im.clone();
            plan.forward(&mut re, &mut im);
            plan.inverse(&mut re, &mut im);
            for i in 0..n {
                assert!(
                    (re[i] - orig_re[i]).abs() < 1e-12,
                    "ordered n={n} i={i} re diff={}",
                    (re[i] - orig_re[i]).abs()
                );
                assert!(
                    (im[i] - orig_im[i]).abs() < 1e-12,
                    "ordered n={n} i={i} im diff={}",
                    (im[i] - orig_im[i]).abs()
                );
            }

            // DIF -> DIT roundtrip (zero bit-reversal)
            let mut re2 = orig_re.clone();
            let mut im2 = orig_im.clone();
            plan.forward_dif(&mut re2, &mut im2);
            plan.inverse_dit(&mut re2, &mut im2);
            for i in 0..n {
                assert!(
                    (re2[i] - orig_re[i]).abs() < 1e-12,
                    "dif/dit n={n} i={i} re diff={}",
                    (re2[i] - orig_re[i]).abs()
                );
                assert!(
                    (im2[i] - orig_im[i]).abs() < 1e-12,
                    "dif/dit n={n} i={i} im diff={}",
                    (im2[i] - orig_im[i]).abs()
                );
            }
        }
    }
}
