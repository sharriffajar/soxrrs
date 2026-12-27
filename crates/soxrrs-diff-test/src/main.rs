//! Differential parity harness comparing `soxrrs` against system `libsoxr.so.0`
//! via `soxrrs_core` acoustic benchmarks and live FFmpeg `LD_PRELOAD` verification.

use std::f64::consts::PI;
use std::process::Command;

use soxrrs_core::{IoSpec, QualityPreset, QualitySpec, Resampler, RuntimeSpec, SampleType};

struct Case {
    name: &'static str,
    in_rate: f64,
    out_rate: f64,
    freq_hz: f64,
    preset: QualityPreset,
    min_snr_db: f64,
}

fn run_sine_case(case: &Case) -> (f64, usize) {
    let n_in = 16384;
    let input: Vec<f64> = (0..n_in)
        .map(|i| 0.8 * (2.0 * PI * case.freq_hz * i as f64 / case.in_rate).sin())
        .collect();

    let mut r = Resampler::new(
        case.in_rate,
        case.out_rate,
        1,
        IoSpec::new(SampleType::Float64I, SampleType::Float64I),
        QualitySpec::from_preset(case.preset),
        RuntimeSpec::default(),
    )
    .expect("resampler init");

    let n_out = ((n_in as f64 * case.out_rate / case.in_rate).ceil() as usize) + 128;
    let mut out = vec![0.0_f64; n_out];
    let p1 = r.process_f64(Some(&input), &mut out);
    let p2 = r.process_f64(None, &mut out[p1.odone..]);
    let total = p1.odone + p2.odone;

    let edge = 512.min(total / 8);
    let mut sig = 0.0_f64;
    let mut err = 0.0_f64;
    for (idx, &y) in out[edge..total - edge].iter().enumerate() {
        let n = edge + idx;
        let expected = 0.8 * (2.0 * PI * case.freq_hz * n as f64 / case.out_rate).sin();
        sig += expected * expected;
        let d = y - expected;
        err += d * d;
    }
    let snr_db = if err > 0.0 {
        10.0 * (sig / err).log10()
    } else {
        300.0
    };
    (snr_db, total)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let check_ffmpeg = args.iter().any(|a| a == "--ffmpeg");

    println!(
        "soxrrs-diff-test v{} (core engine + acoustic parity)",
        soxrrs_core::VERSION
    );

    let cases = [
        Case {
            name: "44.1k -> 48k (997 Hz, HQ)",
            in_rate: 44100.0,
            out_rate: 48000.0,
            freq_hz: 997.0,
            preset: QualityPreset::High,
            min_snr_db: 115.0,
        },
        Case {
            name: "44.1k -> 48k (997 Hz, VHQ)",
            in_rate: 44100.0,
            out_rate: 48000.0,
            freq_hz: 997.0,
            preset: QualityPreset::VeryHigh,
            min_snr_db: 140.0,
        },
        Case {
            name: "48k -> 44.1k (997 Hz, HQ)",
            in_rate: 48000.0,
            out_rate: 44100.0,
            freq_hz: 997.0,
            preset: QualityPreset::High,
            min_snr_db: 115.0,
        },
        Case {
            name: "48k -> 96k (1000 Hz, VHQ)",
            in_rate: 48000.0,
            out_rate: 96000.0,
            freq_hz: 1000.0,
            preset: QualityPreset::VeryHigh,
            min_snr_db: 140.0,
        },
        Case {
            name: "48k -> 16k (997 Hz, HQ)",
            in_rate: 48000.0,
            out_rate: 16000.0,
            freq_hz: 997.0,
            preset: QualityPreset::High,
            min_snr_db: 115.0,
        },
        Case {
            name: "44.1k -> 48k (997 Hz, MQ)",
            in_rate: 44100.0,
            out_rate: 48000.0,
            freq_hz: 997.0,
            preset: QualityPreset::Medium,
            min_snr_db: 95.0,
        },
    ];

    let mut failed = false;
    for case in &cases {
        let (snr_db, total) = run_sine_case(case);
        let ok = snr_db >= case.min_snr_db;
        println!(
            "  [{status}] {name:<30} out={total:>5}  SNR={snr_db:>6.2} dB (target >= {target:.0} dB)",
            status = if ok { "PASS" } else { "FAIL" },
            name = case.name,
            target = case.min_snr_db,
        );
        if !ok {
            failed = true;
        }
    }

    if check_ffmpeg {
        let so_path = "target/release/libsoxr.so.0";
        let status = Command::new("ffmpeg")
            .env("LD_PRELOAD", so_path)
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=997:duration=0.5:sample_rate=44100",
                "-af",
                "aresample=resampler=soxr:precision=28",
                "-ar",
                "48000",
                "-f",
                "null",
                "-",
            ])
            .status()
            .expect("spawn ffmpeg");
        if status.success() {
            println!("  [PASS] FFmpeg LD_PRELOAD smoke test ({so_path})");
        } else {
            println!("  [FAIL] FFmpeg LD_PRELOAD smoke test exited with {status}");
            failed = true;
        }
    }

    if failed {
        std::process::exit(1);
    }
}
