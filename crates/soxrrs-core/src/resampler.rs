//! Pure-Rust streaming and one-shot resampler engine (`#![forbid(unsafe_code)]`).

use crate::convert::{read_interleaved, read_split, write_interleaved, write_split};
use crate::dsp::{exact_rational_ratio, SincFilterBank};
use crate::spec::{IoSpec, QualitySpec, RuntimeSpec, SampleType};
use crate::twostage::TwoStageDft;

/// Errors produced by `soxrrs-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidRate,
    InvalidChannels,
    InvalidSpec(&'static str),
    BufferTooSmall,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRate => write!(
                f,
                "input and output sample rates must be positive and finite"
            ),
            Self::InvalidChannels => write!(f, "channel count must be >= 1"),
            Self::InvalidSpec(msg) => write!(f, "invalid spec: {msg}"),
            Self::BufferTooSmall => write!(f, "provided buffer is smaller than required"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Result counts returned by [`Resampler::process_interleaved`] / [`Resampler::process_split`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessResult {
    pub idone: usize,
    pub odone: usize,
}

const DEFAULT_SCRATCH_FRAMES: usize = 4096;

/// Pure-Rust audio resampler modeled after `libsoxr`'s streaming semantics.
#[derive(Debug, Clone)]
pub struct Resampler {
    input_rate: f64,
    output_rate: f64,
    io_ratio: f64,
    target_ratio: f64,
    ratio_step: f64,
    slew_remaining: usize,
    channels: usize,
    io_spec: IoSpec,
    quality_spec: QualitySpec,
    runtime_spec: RuntimeSpec,
    filter: SincFilterBank,
    /// Per-channel input history + buffered frames (`f64` precision path).
    in_buf: Vec<Vec<f64>>,
    /// Per-channel `f32` input scratch for SIMD-friendly `LQ`/`MQ`/`HQ` polyphase path.
    in_buf_f32: Vec<Vec<f32>>,
    /// Number of valid samples currently stored in each `in_buf[ch]`.
    buf_len: usize,
    /// Pre-allocated per-channel output scratch buffer.
    out_scratch: Vec<Vec<f64>>,
    /// Current fractional read position inside `in_buf`.
    read_pos: f64,
    /// Exact rational step `(num, den)` when using zero-interpolation polyphase fast path.
    rational: Option<(u64, u64)>,
    /// Current integer sample index inside `in_buf` for the rational fast path.
    poly_center: usize,
    /// Current integer phase numerator `0..den` for the rational fast path.
    poly_phase: u64,
    /// Optional two-stage DFT 2x upsampler + short polyphase FIR for long high-precision filters.
    twostage: Option<TwoStageDft>,
    /// Total input frames accepted since creation or last `clear()`.
    input_frames_total: u64,
    /// Total output frames emitted since creation or last `clear()`.
    output_frames_total: u64,
    /// Whether end-of-stream flush has begun.
    flushing: bool,
    /// Whether trailing zeros have been appended for flush.
    flush_padded: bool,
    /// Number of output frames remaining to drain during flush.
    flush_target_out: Option<u64>,
    /// Cumulative integer clipping count.
    num_clips: usize,
}

impl Resampler {
    /// Construct a new resampler instance.
    pub fn new(
        input_rate: f64,
        output_rate: f64,
        num_channels: usize,
        io_spec: IoSpec,
        quality_spec: QualitySpec,
        runtime_spec: RuntimeSpec,
    ) -> Result<Self> {
        if !input_rate.is_finite()
            || !output_rate.is_finite()
            || input_rate <= 0.0
            || output_rate <= 0.0
        {
            return Err(Error::InvalidRate);
        }
        let io_ratio = input_rate / output_rate;
        if !io_ratio.is_finite() || io_ratio <= 0.0 {
            return Err(Error::InvalidRate);
        }

        let (filter, rational, twostage) = if quality_spec.precision <= 0.0 {
            (SincFilterBank::quick(), None, None)
        } else if let Some((num, den)) = exact_rational_ratio(input_rate, output_rate, 512) {
            let ts = TwoStageDft::try_new(
                quality_spec.attenuation_db(),
                quality_spec.passband_end,
                io_ratio,
                num,
                den,
                num_channels,
            );
            let fb = if ts.is_some() {
                SincFilterBank::quick()
            } else {
                SincFilterBank::design_polyphase(
                    quality_spec.attenuation_db(),
                    quality_spec.passband_end,
                    io_ratio,
                    den as usize,
                )
            };
            (fb, Some((num, den)), ts)
        } else {
            let fb = SincFilterBank::design(
                quality_spec.attenuation_db(),
                quality_spec.passband_end,
                io_ratio,
            );
            (fb, None, None)
        };

        let left_pad = filter.half_len - 1;
        let in_cap = left_pad + filter.half_len + DEFAULT_SCRATCH_FRAMES * 2;
        let in_buf = (0..num_channels)
            .map(|_| {
                let mut v = vec![0.0_f64; in_cap];
                v.truncate(left_pad);
                v
            })
            .collect();
        let in_buf_f32 = if filter.has_f32 {
            (0..num_channels)
                .map(|_| {
                    let mut v = vec![0.0_f32; in_cap];
                    v.truncate(left_pad);
                    v
                })
                .collect()
        } else {
            Vec::new()
        };
        let out_scratch = (0..num_channels)
            .map(|_| vec![0.0_f64; DEFAULT_SCRATCH_FRAMES])
            .collect();

        Ok(Self {
            input_rate,
            output_rate,
            io_ratio,
            target_ratio: io_ratio,
            ratio_step: 0.0,
            slew_remaining: 0,
            channels: num_channels,
            io_spec,
            quality_spec,
            runtime_spec,
            filter,
            in_buf,
            in_buf_f32,
            buf_len: left_pad,
            out_scratch,
            read_pos: left_pad as f64,
            rational,
            poly_center: left_pad,
            poly_phase: 0,
            twostage,
            input_frames_total: 0,
            output_frames_total: 0,
            flushing: false,
            flush_padded: false,
            flush_target_out: None,
            num_clips: 0,
        })
    }

    /// Reset internal filter state and counters while keeping allocated buffers.
    pub fn clear(&mut self) {
        let left_pad = self.left_pad();
        for ch_buf in &mut self.in_buf {
            ch_buf.clear();
            ch_buf.resize(left_pad, 0.0);
        }
        for ch_buf in &mut self.in_buf_f32 {
            ch_buf.clear();
            ch_buf.resize(left_pad, 0.0);
        }
        self.buf_len = left_pad;
        self.read_pos = left_pad as f64;
        self.poly_center = left_pad;
        self.poly_phase = 0;
        if let Some(ts) = &mut self.twostage {
            ts.clear();
        }
        self.input_frames_total = 0;
        self.output_frames_total = 0;
        self.flushing = false;
        self.flush_padded = false;
        self.flush_target_out = None;
        self.num_clips = 0;
    }

    #[inline]
    fn left_pad(&self) -> usize {
        self.filter.half_len - 1
    }

    #[inline]
    fn right_pad(&self) -> usize {
        self.filter.half_len
    }

    /// Number of channels configured on this resampler.
    pub fn num_channels(&self) -> usize {
        self.channels
    }

    /// Current `input_rate / output_rate` ratio.
    pub fn io_ratio(&self) -> f64 {
        self.io_ratio
    }

    /// Configured I/O specification.
    pub fn io_spec(&self) -> IoSpec {
        self.io_spec
    }

    /// Configured quality specification.
    pub fn quality_spec(&self) -> QualitySpec {
        self.quality_spec
    }

    /// Configured runtime specification.
    pub fn runtime_spec(&self) -> RuntimeSpec {
        self.runtime_spec
    }

    /// Total number of clipped integer output samples since creation or last `clear()`.
    pub fn num_clips(&self) -> usize {
        self.num_clips
    }

    /// Dynamically adjust the I/O ratio (`input_rate / output_rate`), optionally slewed
    /// over `slew_len` output samples.
    pub fn set_io_ratio(&mut self, io_ratio: f64, slew_len: usize) -> Result<()> {
        if !io_ratio.is_finite() || io_ratio <= 0.0 {
            return Err(Error::InvalidRate);
        }
        if self.twostage.take().is_some() {
            self.filter = SincFilterBank::design(
                self.quality_spec.attenuation_db(),
                self.quality_spec.passband_end,
                io_ratio,
            );
            self.clear();
        }
        if let Some((_, den)) = self.rational.take() {
            self.read_pos = self.poly_center as f64 + (self.poly_phase as f64 / den as f64);
        }
        if self.filter.exact_polyphase {
            self.filter = SincFilterBank::design(
                self.quality_spec.attenuation_db(),
                self.quality_spec.passband_end,
                io_ratio,
            );
        }
        if slew_len == 0 {
            self.io_ratio = io_ratio;
            self.target_ratio = io_ratio;
            self.ratio_step = 0.0;
            self.slew_remaining = 0;
        } else {
            self.target_ratio = io_ratio;
            self.ratio_step = (io_ratio - self.io_ratio) / slew_len as f64;
            self.slew_remaining = slew_len;
        }
        Ok(())
    }

    /// Update the number of channels (must be called before processing or clears state).
    pub fn set_num_channels(&mut self, num_channels: usize) -> Result<()> {
        if num_channels == 0 {
            return Err(Error::InvalidChannels);
        }
        if num_channels == self.channels {
            return Ok(());
        }
        self.channels = num_channels;
        let left_pad = self.left_pad();
        let cap = left_pad + self.right_pad() + DEFAULT_SCRATCH_FRAMES * 2;
        self.in_buf = (0..num_channels)
            .map(|_| {
                let mut v = vec![0.0_f64; cap];
                v.truncate(left_pad);
                v
            })
            .collect();
        self.in_buf_f32 = if self.filter.has_f32 {
            (0..num_channels)
                .map(|_| {
                    let mut v = vec![0.0_f32; cap];
                    v.truncate(left_pad);
                    v
                })
                .collect()
        } else {
            Vec::new()
        };
        if let Some((num, den)) = self.rational {
            let ts = TwoStageDft::try_new(
                self.quality_spec.attenuation_db(),
                self.quality_spec.passband_end,
                self.io_ratio,
                num,
                den,
                num_channels,
            );
            if ts.is_none() && self.twostage.is_some() {
                self.filter = SincFilterBank::design_polyphase(
                    self.quality_spec.attenuation_db(),
                    self.quality_spec.passband_end,
                    self.io_ratio,
                    den as usize,
                );
            }
            self.twostage = ts;
        }
        self.out_scratch = (0..num_channels)
            .map(|_| vec![0.0_f64; DEFAULT_SCRATCH_FRAMES])
            .collect();
        self.clear();
        Ok(())
    }

    /// Estimated delay in **output samples** (matches `soxr_delay`).
    pub fn delay(&self) -> f64 {
        if let Some(target) = self.flush_target_out {
            return target.saturating_sub(self.output_frames_total) as f64;
        }
        let ideal_out = self.input_frames_total as f64 / self.io_ratio;
        (ideal_out - self.output_frames_total as f64).max(0.0)
    }

    fn ensure_in_capacity(&mut self, additional: usize) {
        let needed = self.buf_len + additional;
        for ch_buf in &mut self.in_buf {
            if ch_buf.len() < needed {
                ch_buf.resize(needed, 0.0);
            }
        }
    }

    fn ensure_out_scratch(&mut self, frames: usize) {
        for ch_out in &mut self.out_scratch {
            if ch_out.len() < frames {
                ch_out.resize(frames, 0.0);
            }
        }
    }

    fn prepare_flush(&mut self) {
        if !self.flushing {
            self.flushing = true;
            let total_expected = (self.input_frames_total as f64 / self.io_ratio).round() as u64;
            self.flush_target_out = Some(total_expected.max(self.output_frames_total));
        }
        if !self.flush_padded {
            let extra = self.right_pad() + 8;
            self.ensure_in_capacity(extra);
            for ch_buf in &mut self.in_buf {
                for slot in &mut ch_buf[self.buf_len..self.buf_len + extra] {
                    *slot = 0.0;
                }
            }
            self.buf_len += extra;
            self.flush_padded = true;
        }
    }

    fn generate_output(&mut self, max_out: usize) -> usize {
        if max_out == 0 {
            return 0;
        }
        self.ensure_out_scratch(max_out);

        let right_pad = self.right_pad();
        let left_pad = self.left_pad();
        let limit_out = if let Some(target) = self.flush_target_out {
            max_out.min(target.saturating_sub(self.output_frames_total) as usize)
        } else {
            max_out
        };

        let mut odone = 0usize;
        if let Some((step_num, den)) = self.rational {
            let mut center = self.poly_center;
            let mut phase = self.poly_phase;
            let is_int_downsample = den == 1;
            let ch_count = self.channels;
            #[cfg(not(target_arch = "wasm32"))]
            let use_mt = self.runtime_spec.num_threads >= 2
                && ch_count >= 2
                && limit_out >= 1024
                && !self.flushing
                && center + right_pad < self.buf_len;

            #[cfg(not(target_arch = "wasm32"))]
            if use_mt {
                // Compute how many output frames are available with the current buffered input.
                let mut avail = 0usize;
                let mut c_sim = center;
                let mut p_sim = phase;
                while avail < limit_out && c_sim + right_pad < self.buf_len {
                    avail += 1;
                    if is_int_downsample {
                        c_sim += step_num as usize;
                    } else {
                        let next = p_sim + step_num;
                        c_sim += (next / den) as usize;
                        p_sim = next % den;
                    }
                }
                if avail >= 1024 {
                    let filter = &self.filter;
                    let in_buf = &self.in_buf;
                    let max_threads = (self.runtime_spec.num_threads as usize).min(ch_count);
                    let chunk_ch = ch_count.div_ceil(max_threads);
                    std::thread::scope(|s| {
                        for (t_idx, out_group) in self.out_scratch.chunks_mut(chunk_ch).enumerate()
                        {
                            let ch_start = t_idx * chunk_ch;
                            let in_group = &in_buf[ch_start..ch_start + out_group.len()];
                            s.spawn(move || {
                                let mut c_loc = center;
                                let mut p_loc = phase;
                                for out_i in 0..avail {
                                    let p_usize =
                                        if is_int_downsample { 0 } else { p_loc as usize };
                                    for (in_ch, out_ch) in in_group.iter().zip(out_group.iter_mut())
                                    {
                                        out_ch[out_i] =
                                            filter.evaluate_phase(in_ch, c_loc, p_usize);
                                    }
                                    if is_int_downsample {
                                        c_loc += step_num as usize;
                                    } else {
                                        let next = p_loc + step_num;
                                        c_loc += (next / den) as usize;
                                        p_loc = next % den;
                                    }
                                }
                            });
                        }
                    });
                    odone = avail;
                    center = c_sim;
                    phase = p_sim;
                }
            }

            let step_int = (step_num / den) as usize;
            let step_frac = step_num % den;
            while odone < limit_out {
                if !self.flushing {
                    if center + right_pad >= self.buf_len {
                        break;
                    }
                } else if center + right_pad >= self.buf_len {
                    let extra = right_pad + 64;
                    self.ensure_in_capacity(extra);
                    for ch_buf in &mut self.in_buf {
                        for slot in &mut ch_buf[self.buf_len..self.buf_len + extra] {
                            *slot = 0.0;
                        }
                    }
                    self.buf_len += extra;
                }

                if is_int_downsample {
                    if ch_count == 2 {
                        let (yl, yr) = self.filter.evaluate_phase_stereo(
                            &self.in_buf[0],
                            &self.in_buf[1],
                            center,
                            0,
                        );
                        self.out_scratch[0][odone] = yl;
                        self.out_scratch[1][odone] = yr;
                    } else {
                        for ch in 0..ch_count {
                            self.out_scratch[ch][odone] =
                                self.filter.evaluate_phase(&self.in_buf[ch], center, 0);
                        }
                    }
                    odone += 1;
                    center += step_num as usize;
                } else {
                    let p_usize = phase as usize;
                    if ch_count == 2 {
                        let (yl, yr) = self.filter.evaluate_phase_stereo(
                            &self.in_buf[0],
                            &self.in_buf[1],
                            center,
                            p_usize,
                        );
                        self.out_scratch[0][odone] = yl;
                        self.out_scratch[1][odone] = yr;
                    } else {
                        for ch in 0..ch_count {
                            self.out_scratch[ch][odone] =
                                self.filter
                                    .evaluate_phase(&self.in_buf[ch], center, p_usize);
                        }
                    }
                    odone += 1;

                    center += step_int;
                    phase += step_frac;
                    if phase >= den {
                        phase -= den;
                        center += 1;
                    }
                }
            }
            self.poly_center = center;
            self.poly_phase = phase;
            self.read_pos = center as f64 + (phase as f64 / den as f64);

            self.output_frames_total += odone as u64;

            if center > left_pad {
                let shift = center - left_pad;
                let remaining = self.buf_len.saturating_sub(shift);
                for ch_buf in &mut self.in_buf {
                    ch_buf.copy_within(shift..self.buf_len, 0);
                }
                self.buf_len = remaining;
                self.poly_center -= shift;
                self.read_pos = self.poly_center as f64 + (phase as f64 / den as f64);
            }

            return odone;
        }

        while odone < limit_out {
            let center = self.read_pos.floor() as usize;
            if !self.flushing {
                if center + right_pad >= self.buf_len {
                    break;
                }
            } else if center + right_pad >= self.buf_len {
                // Append more zero padding if flush target still needs frames.
                let extra = right_pad + 64;
                self.ensure_in_capacity(extra);
                for ch_buf in &mut self.in_buf {
                    for slot in &mut ch_buf[self.buf_len..self.buf_len + extra] {
                        *slot = 0.0;
                    }
                }
                self.buf_len += extra;
            }

            let frac = self.read_pos - center as f64;
            for ch in 0..self.channels {
                self.out_scratch[ch][odone] = self.filter.evaluate(&self.in_buf[ch], center, frac);
            }
            odone += 1;

            self.read_pos += self.io_ratio;
            if self.slew_remaining > 0 {
                self.slew_remaining -= 1;
                if self.slew_remaining == 0 {
                    self.io_ratio = self.target_ratio;
                    self.ratio_step = 0.0;
                } else {
                    self.io_ratio += self.ratio_step;
                }
            }
        }

        self.output_frames_total += odone as u64;

        // Compact consumed input history while retaining `left_pad` samples.
        let center_after = self.read_pos.floor() as usize;
        if center_after > left_pad {
            let shift = center_after - left_pad;
            let remaining = self.buf_len.saturating_sub(shift);
            for ch_buf in &mut self.in_buf {
                ch_buf.copy_within(shift..self.buf_len, 0);
            }
            self.buf_len = remaining;
            self.read_pos -= shift as f64;
        }

        odone
    }

    fn process_twostage_output(&mut self, olen: usize) -> usize {
        if olen == 0 {
            return 0;
        }
        self.ensure_out_scratch(olen);
        let limit_out = if let Some(target) = self.flush_target_out {
            olen.min(target.saturating_sub(self.output_frames_total) as usize)
        } else {
            olen
        };
        let odone = if let Some(ts) = &mut self.twostage {
            ts.generate(&mut self.out_scratch, limit_out, self.flushing)
        } else {
            0
        };
        self.output_frames_total += odone as u64;
        odone
    }

    fn prepare_twostage_flush(&mut self) {
        if !self.flushing {
            self.flushing = true;
            let total_expected = (self.input_frames_total as f64 / self.io_ratio).round() as u64;
            self.flush_target_out = Some(total_expected.max(self.output_frames_total));
        }
        if !self.flush_padded {
            if let Some(ts) = &mut self.twostage {
                ts.flush_stage1();
            }
            self.flush_padded = true;
        }
    }

    /// Process interleaved byte buffers. Pass `ibuf = None` to flush remaining output.
    pub fn process_interleaved(
        &mut self,
        ibuf: Option<&[u8]>,
        ilen: usize,
        obuf: &mut [u8],
        olen: usize,
    ) -> ProcessResult {
        if self.twostage.is_some() {
            let mut idone = 0usize;
            if let Some(src) = ibuf {
                if ilen > 0 {
                    self.ensure_in_capacity(ilen);
                    read_interleaved(
                        src,
                        self.io_spec.itype,
                        self.channels,
                        ilen,
                        &mut self.in_buf,
                        0,
                    );
                    if let Some(ts) = &mut self.twostage {
                        ts.push_input(&self.in_buf, 0, ilen);
                    }
                    self.input_frames_total += ilen as u64;
                    idone = ilen;
                }
            } else {
                self.prepare_twostage_flush();
            }
            let odone = self.process_twostage_output(olen);
            if odone > 0 {
                let clips = write_interleaved(
                    &self.out_scratch,
                    0,
                    self.io_spec.otype,
                    self.channels,
                    odone,
                    self.io_spec.scale,
                    obuf,
                );
                self.num_clips += clips;
            }
            return ProcessResult { idone, odone };
        }

        let mut idone = 0usize;
        if let Some(src) = ibuf {
            if ilen > 0 {
                self.ensure_in_capacity(ilen);
                read_interleaved(
                    src,
                    self.io_spec.itype,
                    self.channels,
                    ilen,
                    &mut self.in_buf,
                    self.buf_len,
                );
                self.buf_len += ilen;
                self.input_frames_total += ilen as u64;
                idone = ilen;
            }
        } else {
            self.prepare_flush();
        }

        let odone = self.generate_output(olen);
        if odone > 0 {
            let clips = write_interleaved(
                &self.out_scratch,
                0,
                self.io_spec.otype,
                self.channels,
                odone,
                self.io_spec.scale,
                obuf,
            );
            self.num_clips += clips;
        }

        ProcessResult { idone, odone }
    }

    /// Process split/planar byte buffers. Pass `ibuf = None` to flush remaining output.
    pub fn process_split(
        &mut self,
        ibuf: Option<&[&[u8]]>,
        ilen: usize,
        obuf: &mut [&mut [u8]],
        olen: usize,
    ) -> ProcessResult {
        if self.twostage.is_some() {
            let mut idone = 0usize;
            if let Some(src_planes) = ibuf {
                if ilen > 0 {
                    self.ensure_in_capacity(ilen);
                    read_split(src_planes, self.io_spec.itype, ilen, &mut self.in_buf, 0);
                    if let Some(ts) = &mut self.twostage {
                        ts.push_input(&self.in_buf, 0, ilen);
                    }
                    self.input_frames_total += ilen as u64;
                    idone = ilen;
                }
            } else {
                self.prepare_twostage_flush();
            }
            let odone = self.process_twostage_output(olen);
            if odone > 0 {
                let clips = write_split(
                    &self.out_scratch,
                    0,
                    self.io_spec.otype,
                    odone,
                    self.io_spec.scale,
                    obuf,
                );
                self.num_clips += clips;
            }
            return ProcessResult { idone, odone };
        }

        let mut idone = 0usize;
        if let Some(src_planes) = ibuf {
            if ilen > 0 {
                self.ensure_in_capacity(ilen);
                read_split(
                    src_planes,
                    self.io_spec.itype,
                    ilen,
                    &mut self.in_buf,
                    self.buf_len,
                );
                self.buf_len += ilen;
                self.input_frames_total += ilen as u64;
                idone = ilen;
            }
        } else {
            self.prepare_flush();
        }

        let odone = self.generate_output(olen);
        if odone > 0 {
            let clips = write_split(
                &self.out_scratch,
                0,
                self.io_spec.otype,
                odone,
                self.io_spec.scale,
                obuf,
            );
            self.num_clips += clips;
        }

        ProcessResult { idone, odone }
    }

    /// Convenience helper for processing `f32` interleaved slices directly.
    /// Uses the SIMD-friendly 8-way unrolled `f32` polyphase fast path for `LQ`/`MQ`/`HQ`.
    pub fn process_f32(&mut self, input: Option<&[f32]>, output: &mut [f32]) -> ProcessResult {
        if self.twostage.is_some() {
            let ilen = input.map_or(0, |s| s.len() / self.channels);
            let olen = output.len() / self.channels;
            let mut idone = 0usize;
            if let Some(src) = input {
                if ilen > 0 {
                    self.ensure_in_capacity(ilen);
                    for f in 0..ilen {
                        let base = f * self.channels;
                        for ch in 0..self.channels {
                            self.in_buf[ch][f] = src[base + ch] as f64;
                        }
                    }
                    if let Some(ts) = &mut self.twostage {
                        ts.push_input(&self.in_buf, 0, ilen);
                    }
                    self.input_frames_total += ilen as u64;
                    idone = ilen;
                }
            } else {
                self.prepare_twostage_flush();
            }
            let odone = self.process_twostage_output(olen);
            let scale = self.io_spec.scale;
            for f in 0..odone {
                let base = f * self.channels;
                for ch in 0..self.channels {
                    output[base + ch] = (self.out_scratch[ch][f] * scale) as f32;
                }
            }
            return ProcessResult { idone, odone };
        }
        if self.filter.has_f32 {
            if let Some((step_num, den)) = self.rational {
                let ch_count = self.channels;
                let ilen = input.map_or(0, |s| s.len() / ch_count);
                let olen = output.len() / ch_count;
                let mut idone = 0usize;
                if let Some(src) = input {
                    if ilen > 0 {
                        let needed = self.buf_len + ilen;
                        for ch_buf in &mut self.in_buf_f32 {
                            if ch_buf.len() < needed {
                                ch_buf.resize(needed, 0.0);
                            }
                        }
                        for f in 0..ilen {
                            let base = f * ch_count;
                            for ch in 0..ch_count {
                                self.in_buf_f32[ch][self.buf_len + f] = src[base + ch];
                            }
                        }
                        self.buf_len += ilen;
                        self.input_frames_total += ilen as u64;
                        idone = ilen;
                    }
                } else {
                    if !self.flushing {
                        self.flushing = true;
                        let total_expected =
                            (self.input_frames_total as f64 / self.io_ratio).round() as u64;
                        self.flush_target_out = Some(total_expected.max(self.output_frames_total));
                    }
                    if !self.flush_padded {
                        let extra = self.right_pad() + 8;
                        let needed = self.buf_len + extra;
                        for ch_buf in &mut self.in_buf_f32 {
                            if ch_buf.len() < needed {
                                ch_buf.resize(needed, 0.0);
                            }
                            for slot in &mut ch_buf[self.buf_len..self.buf_len + extra] {
                                *slot = 0.0;
                            }
                        }
                        self.buf_len += extra;
                        self.flush_padded = true;
                    }
                }

                let right_pad = self.right_pad();
                let left_pad = self.left_pad();
                let limit_out = if let Some(target) = self.flush_target_out {
                    olen.min(target.saturating_sub(self.output_frames_total) as usize)
                } else {
                    olen
                };
                let scale = self.io_spec.scale as f32;
                let mut center = self.poly_center;
                let mut phase = self.poly_phase;
                let mut odone = 0usize;
                while odone < limit_out {
                    if !self.flushing {
                        if center + right_pad >= self.buf_len {
                            break;
                        }
                    } else if center + right_pad >= self.buf_len {
                        let extra = right_pad + 64;
                        let needed = self.buf_len + extra;
                        for ch_buf in &mut self.in_buf_f32 {
                            if ch_buf.len() < needed {
                                ch_buf.resize(needed, 0.0);
                            }
                            for slot in &mut ch_buf[self.buf_len..self.buf_len + extra] {
                                *slot = 0.0;
                            }
                        }
                        self.buf_len += extra;
                    }

                    let out_base = odone * ch_count;
                    let p_usize = phase as usize;
                    for ch in 0..ch_count {
                        output[out_base + ch] =
                            self.filter
                                .evaluate_phase_f32(&self.in_buf_f32[ch], center, p_usize)
                                * scale;
                    }
                    odone += 1;

                    let next = phase + step_num;
                    center += (next / den) as usize;
                    phase = next % den;
                }
                self.poly_center = center;
                self.poly_phase = phase;
                self.read_pos = center as f64 + (phase as f64 / den as f64);
                self.output_frames_total += odone as u64;

                if center > left_pad {
                    let shift = center - left_pad;
                    let remaining = self.buf_len.saturating_sub(shift);
                    for ch_buf in &mut self.in_buf_f32 {
                        ch_buf.copy_within(shift..self.buf_len, 0);
                    }
                    self.buf_len = remaining;
                    self.poly_center -= shift;
                    self.read_pos = self.poly_center as f64 + (phase as f64 / den as f64);
                }

                return ProcessResult { idone, odone };
            }
        }

        let ilen = input.map_or(0, |s| s.len() / self.channels);
        let olen = output.len() / self.channels;
        let mut idone = 0usize;
        if let Some(src) = input {
            if ilen > 0 {
                self.ensure_in_capacity(ilen);
                for f in 0..ilen {
                    let base = f * self.channels;
                    for ch in 0..self.channels {
                        self.in_buf[ch][self.buf_len + f] = src[base + ch] as f64;
                    }
                }
                self.buf_len += ilen;
                self.input_frames_total += ilen as u64;
                idone = ilen;
            }
        } else {
            self.prepare_flush();
        }

        let odone = self.generate_output(olen);
        let scale = self.io_spec.scale;
        for f in 0..odone {
            let base = f * self.channels;
            for ch in 0..self.channels {
                output[base + ch] = (self.out_scratch[ch][f] * scale) as f32;
            }
        }
        ProcessResult { idone, odone }
    }

    /// Convenience helper for processing `f64` interleaved slices directly.
    pub fn process_f64(&mut self, input: Option<&[f64]>, output: &mut [f64]) -> ProcessResult {
        if self.twostage.is_some() {
            let ilen = input.map_or(0, |s| s.len() / self.channels);
            let olen = output.len() / self.channels;
            let mut idone = 0usize;
            if let Some(src) = input {
                if ilen > 0 {
                    self.ensure_in_capacity(ilen);
                    for f in 0..ilen {
                        let base = f * self.channels;
                        for ch in 0..self.channels {
                            self.in_buf[ch][f] = src[base + ch];
                        }
                    }
                    if let Some(ts) = &mut self.twostage {
                        ts.push_input(&self.in_buf, 0, ilen);
                    }
                    self.input_frames_total += ilen as u64;
                    idone = ilen;
                }
            } else {
                self.prepare_twostage_flush();
            }
            let odone = self.process_twostage_output(olen);
            let scale = self.io_spec.scale;
            for f in 0..odone {
                let base = f * self.channels;
                for ch in 0..self.channels {
                    output[base + ch] = self.out_scratch[ch][f] * scale;
                }
            }
            return ProcessResult { idone, odone };
        }
        let ilen = input.map_or(0, |s| s.len() / self.channels);
        let olen = output.len() / self.channels;
        let mut idone = 0usize;
        if let Some(src) = input {
            if ilen > 0 {
                self.ensure_in_capacity(ilen);
                for f in 0..ilen {
                    let base = f * self.channels;
                    for ch in 0..self.channels {
                        self.in_buf[ch][self.buf_len + f] = src[base + ch];
                    }
                }
                self.buf_len += ilen;
                self.input_frames_total += ilen as u64;
                idone = ilen;
            }
        } else {
            self.prepare_flush();
        }

        let odone = self.generate_output(olen);
        let scale = self.io_spec.scale;
        for f in 0..odone {
            let base = f * self.channels;
            for ch in 0..self.channels {
                output[base + ch] = self.out_scratch[ch][f] * scale;
            }
        }
        ProcessResult { idone, odone }
    }

    /// Access configured input sample rate.
    pub fn input_rate(&self) -> f64 {
        self.input_rate
    }

    /// Access configured output sample rate.
    pub fn output_rate(&self) -> f64 {
        self.output_rate
    }

    /// Verify sample type helper for callers.
    pub fn sample_type_bytes(st: SampleType) -> usize {
        st.sample_size_bytes()
    }
}

/// One-shot resampling of an interleaved byte buffer.
#[allow(clippy::too_many_arguments)]
pub fn oneshot_interleaved(
    input_rate: f64,
    output_rate: f64,
    num_channels: usize,
    ibuf: &[u8],
    ilen: usize,
    obuf: &mut [u8],
    olen: usize,
    io_spec: IoSpec,
    quality_spec: QualitySpec,
    runtime_spec: RuntimeSpec,
) -> Result<ProcessResult> {
    let mut r = Resampler::new(
        input_rate,
        output_rate,
        num_channels,
        io_spec,
        quality_spec,
        runtime_spec,
    )?;
    let frame_bytes = num_channels * io_spec.otype.sample_size_bytes();
    let res1 = r.process_interleaved(Some(ibuf), ilen, obuf, olen);
    let rem_out = olen.saturating_sub(res1.odone);
    let res2 = if rem_out > 0 {
        let out_off = res1.odone * frame_bytes;
        r.process_interleaved(None, 0, &mut obuf[out_off..], rem_out)
    } else {
        ProcessResult::default()
    };
    Ok(ProcessResult {
        idone: res1.idone + res2.idone,
        odone: res1.odone + res2.odone,
    })
}
