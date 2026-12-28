#![forbid(unsafe_code)]

//! Pure-Rust audio resampling engine for `soxrrs`.

pub mod convert;
pub mod dsp;
pub mod fft;
pub mod resampler;
pub mod spec;
pub mod twostage;

pub use resampler::{oneshot_interleaved, Error, ProcessResult, Resampler, Result};
pub use spec::{qflags, recipe, IoSpec, QualityPreset, QualitySpec, RuntimeSpec, SampleType};

/// Version string reported by `soxrrs`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn sine_44100_to_48000_hq_snr() {
        let in_rate = 44100.0;
        let out_rate = 48000.0;
        let freq = 997.0;
        let n_in = 8192;
        let input: Vec<f64> = (0..n_in)
            .map(|i| 0.8 * (2.0 * PI * freq * i as f64 / in_rate).sin())
            .collect();

        let mut r = Resampler::new(
            in_rate,
            out_rate,
            1,
            IoSpec::new(SampleType::Float64I, SampleType::Float64I),
            QualitySpec::from_preset(QualityPreset::High),
            RuntimeSpec::default(),
        )
        .unwrap();

        let n_out = ((n_in as f64 * out_rate / in_rate).ceil() as usize) + 64;
        let mut out = vec![0.0_f64; n_out];
        let p1 = r.process_f64(Some(&input), &mut out);
        let p2 = r.process_f64(None, &mut out[p1.odone..]);
        let total = p1.odone + p2.odone;

        // Ignore filter startup/tail edges (512 samples each side).
        let start = 512;
        let end = total.saturating_sub(512);
        let mut sig_pow = 0.0;
        let mut err_pow = 0.0;
        for (idx, &y) in out[start..end].iter().enumerate() {
            let n = start + idx;
            let expected = 0.8 * (2.0 * PI * freq * n as f64 / out_rate).sin();
            sig_pow += expected * expected;
            let e = y - expected;
            err_pow += e * e;
        }
        let snr_db = 10.0 * (sig_pow / err_pow).log10();
        assert!(
            snr_db >= 115.0,
            "expected HQ SNR >= 115 dB, got {snr_db:.2} dB"
        );
    }

    #[test]
    fn sine_44100_to_48000_vhq_snr() {
        let in_rate = 44100.0;
        let out_rate = 48000.0;
        let freq = 997.0;
        let n_in = 8192;
        let input: Vec<f64> = (0..n_in)
            .map(|i| 0.8 * (2.0 * PI * freq * i as f64 / in_rate).sin())
            .collect();

        let mut r = Resampler::new(
            in_rate,
            out_rate,
            1,
            IoSpec::new(SampleType::Float64I, SampleType::Float64I),
            QualitySpec::from_preset(QualityPreset::VeryHigh),
            RuntimeSpec::default(),
        )
        .unwrap();

        let n_out = ((n_in as f64 * out_rate / in_rate).ceil() as usize) + 64;
        let mut out = vec![0.0_f64; n_out];
        let p1 = r.process_f64(Some(&input), &mut out);
        let p2 = r.process_f64(None, &mut out[p1.odone..]);
        let total = p1.odone + p2.odone;

        let start = 512;
        let end = total.saturating_sub(512);
        let mut sig_pow = 0.0;
        let mut err_pow = 0.0;
        for (idx, &y) in out[start..end].iter().enumerate() {
            let n = start + idx;
            let expected = 0.8 * (2.0 * PI * freq * n as f64 / out_rate).sin();
            sig_pow += expected * expected;
            let e = y - expected;
            err_pow += e * e;
        }
        let snr_db = 10.0 * (sig_pow / err_pow).log10();
        assert!(
            snr_db >= 140.0,
            "expected VHQ SNR >= 140 dB, got {snr_db:.2} dB"
        );
    }

    #[test]
    fn downsample_alias_rejection_hq() {
        let in_rate = 96000.0;
        let out_rate = 48000.0;
        let freq = 32000.0; // above output Nyquist (24 kHz)
        let n_in = 8192;
        let input: Vec<f64> = (0..n_in)
            .map(|i| 0.8 * (2.0 * PI * freq * i as f64 / in_rate).sin())
            .collect();

        let mut r = Resampler::new(
            in_rate,
            out_rate,
            1,
            IoSpec::new(SampleType::Float64I, SampleType::Float64I),
            QualitySpec::from_preset(QualityPreset::High),
            RuntimeSpec::default(),
        )
        .unwrap();

        let n_out = n_in / 2 + 64;
        let mut out = vec![0.0_f64; n_out];
        let p1 = r.process_f64(Some(&input), &mut out);
        let p2 = r.process_f64(None, &mut out[p1.odone..]);
        let total = p1.odone + p2.odone;

        let start = 512;
        let end = total.saturating_sub(512);
        let max_alias = out[start..end]
            .iter()
            .fold(0.0_f64, |acc, &v| acc.max(v.abs()));
        let alias_db = 20.0 * (max_alias / 0.8).log10();
        assert!(
            alias_db <= -115.0,
            "expected alias <= -115 dB, got {alias_db:.2} dB"
        );
    }

    #[test]
    fn clipping_counter_int16() {
        let mut r = Resampler::new(
            48000.0,
            48000.0,
            1,
            IoSpec {
                itype: SampleType::Float32I,
                otype: SampleType::Int16I,
                scale: 2.0,
                flags: 0,
            },
            QualitySpec::from_preset(QualityPreset::Quick),
            RuntimeSpec::default(),
        )
        .unwrap();

        let inp: [f32; 8] = [0.9, -0.9, 0.2, -0.2, 0.8, 0.0, -0.8, 0.1];
        let ibytes: Vec<u8> = inp.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let mut obytes = vec![0u8; 32];
        let _ = r.process_interleaved(Some(&ibytes), 8, &mut obytes, 8);
        let _ = r.process_interleaved(None, 0, &mut obytes, 8);
        assert!(
            r.num_clips() >= 2,
            "expected clips >= 2, got {}",
            r.num_clips()
        );
    }

    #[test]
    fn multithread_matches_singlethread_bit_exact() {
        let ch = 6usize;
        let frames = 4096usize;
        let input: Vec<f64> = (0..frames * ch)
            .map(|i| {
                let c = (i % ch) as f64 + 1.0;
                0.5 * (2.0 * PI * (400.0 * c) * (i / ch) as f64 / 44100.0).sin()
            })
            .collect();

        let out_frames = 5000usize;
        let mut r1 = Resampler::new(
            44100.0,
            48000.0,
            ch,
            IoSpec::new(SampleType::Float64I, SampleType::Float64I),
            QualitySpec::from_preset(QualityPreset::High),
            RuntimeSpec::new(1),
        )
        .unwrap();
        let mut out1 = vec![0.0_f64; out_frames * ch];
        let p1a = r1.process_f64(Some(&input), &mut out1);
        let p1b = r1.process_f64(None, &mut out1[p1a.odone * ch..]);

        let mut r4 = Resampler::new(
            44100.0,
            48000.0,
            ch,
            IoSpec::new(SampleType::Float64I, SampleType::Float64I),
            QualitySpec::from_preset(QualityPreset::High),
            RuntimeSpec::new(4),
        )
        .unwrap();
        let mut out4 = vec![0.0_f64; out_frames * ch];
        let p4a = r4.process_f64(Some(&input), &mut out4);
        let p4b = r4.process_f64(None, &mut out4[p4a.odone * ch..]);

        assert_eq!(p1a, p4a);
        assert_eq!(p1b, p4b);
        let total = (p1a.odone + p1b.odone) * ch;
        assert_eq!(out1[..total], out4[..total]);
    }
}
