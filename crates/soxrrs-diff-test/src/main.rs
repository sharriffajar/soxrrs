//! Differential parity harness, acoustic corpus, throughput benchmarks, and
//! JSON/HTML report generator for `soxrrs`.

use std::f64::consts::PI;
use std::fs;
use std::process::Command;
use std::time::Instant;

use soxrrs_core::{IoSpec, QualityPreset, QualitySpec, Resampler, RuntimeSpec, SampleType};

#[derive(Debug, Clone)]
struct MetricRow {
    name: String,
    category: &'static str,
    value: f64,
    unit: &'static str,
    target: String,
    pass: bool,
}

#[derive(Debug, Clone)]
struct BenchRow {
    name: String,
    channels: usize,
    in_rate: f64,
    out_rate: f64,
    preset: &'static str,
    msamples_per_sec: f64,
    realtime_factor: f64,
}

fn resample_f64_mono(
    in_rate: f64,
    out_rate: f64,
    preset: QualityPreset,
    input: &[f64],
) -> Vec<f64> {
    let mut r = Resampler::new(
        in_rate,
        out_rate,
        1,
        IoSpec::new(SampleType::Float64I, SampleType::Float64I),
        QualitySpec::from_preset(preset),
        RuntimeSpec::default(),
    )
    .expect("resampler init");

    let n_out = ((input.len() as f64 * out_rate / in_rate).ceil() as usize) + 128;
    let mut out = vec![0.0_f64; n_out];
    let p1 = r.process_f64(Some(input), &mut out);
    let p2 = r.process_f64(None, &mut out[p1.odone..]);
    out.truncate(p1.odone + p2.odone);
    out
}

fn sine_snr_db(in_rate: f64, out_rate: f64, freq: f64, preset: QualityPreset) -> (f64, usize) {
    let n_in = 16384;
    let input: Vec<f64> = (0..n_in)
        .map(|i| 0.8 * (2.0 * PI * freq * i as f64 / in_rate).sin())
        .collect();
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let edge = 512.min(out.len() / 8);
    let mut sig = 0.0_f64;
    let mut err = 0.0_f64;
    for (idx, &y) in out[edge..out.len() - edge].iter().enumerate() {
        let n = edge + idx;
        let expected = 0.8 * (2.0 * PI * freq * n as f64 / out_rate).sin();
        sig += expected * expected;
        let d = y - expected;
        err += d * d;
    }
    let snr = if err > 0.0 {
        10.0 * (sig / err).log10()
    } else {
        300.0
    };
    (snr, out.len())
}

fn alias_rejection_db(in_rate: f64, out_rate: f64, stop_freq: f64, preset: QualityPreset) -> f64 {
    let n_in = 16384;
    let amp = 0.8;
    let input: Vec<f64> = (0..n_in)
        .map(|i| amp * (2.0 * PI * stop_freq * i as f64 / in_rate).sin())
        .collect();
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let edge = 512.min(out.len() / 8);
    let max_abs = out[edge..out.len() - edge]
        .iter()
        .fold(0.0_f64, |acc, &v| acc.max(v.abs()));
    if max_abs > 0.0 {
        20.0 * (max_abs / amp).log10()
    } else {
        -300.0
    }
}

fn passband_ripple_db(
    in_rate: f64,
    out_rate: f64,
    preset: QualityPreset,
) -> (f64, Vec<(f64, f64)>) {
    let freqs = [
        100.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 15000.0, 18000.0,
    ];
    let n_in = 8192;
    let mut curve = Vec::with_capacity(freqs.len());
    let mut min_db = f64::INFINITY;
    let mut max_db = f64::NEG_INFINITY;

    for &f in &freqs {
        let input: Vec<f64> = (0..n_in)
            .map(|i| 0.5 * (2.0 * PI * f * i as f64 / in_rate).sin())
            .collect();
        let out = resample_f64_mono(in_rate, out_rate, preset, &input);
        let edge = 512.min(out.len() / 8);
        let slice = &out[edge..out.len() - edge];
        // Measure gain via exact quadrature projection onto the known output tone frequency
        // to eliminate non-integer-cycle RMS truncation error at low frequencies.
        let mut s_sin = 0.0_f64;
        let mut s_cos = 0.0_f64;
        let mut n_ss = 0.0_f64;
        let mut n_cc = 0.0_f64;
        for (idx, &y) in slice.iter().enumerate() {
            let phase = 2.0 * PI * f * (edge + idx) as f64 / out_rate;
            let sv = phase.sin();
            let cv = phase.cos();
            s_sin += y * sv;
            s_cos += y * cv;
            n_ss += sv * sv;
            n_cc += cv * cv;
        }
        let a = s_sin / n_ss;
        let b = s_cos / n_cc;
        let measured_amp = (a * a + b * b).sqrt();
        let db = 20.0 * (measured_amp / 0.5).log10();
        min_db = min_db.min(db);
        max_db = max_db.max(db);
        curve.push((f, db));
    }
    ((max_db - min_db).abs(), curve)
}

fn multitone_snr_db(in_rate: f64, out_rate: f64, preset: QualityPreset) -> f64 {
    let freqs = [440.0, 997.0, 3137.0, 7001.0];
    let amp = 0.18;
    let n_in = 16384;
    let input: Vec<f64> = (0..n_in)
        .map(|i| {
            let t = i as f64 / in_rate;
            freqs.iter().map(|&f| amp * (2.0 * PI * f * t).sin()).sum()
        })
        .collect();
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let edge = 512.min(out.len() / 8);
    let mut sig = 0.0_f64;
    let mut err = 0.0_f64;
    for (idx, &y) in out[edge..out.len() - edge].iter().enumerate() {
        let t = (edge + idx) as f64 / out_rate;
        let expected: f64 = freqs.iter().map(|&f| amp * (2.0 * PI * f * t).sin()).sum();
        sig += expected * expected;
        let d = y - expected;
        err += d * d;
    }
    if err > 0.0 {
        10.0 * (sig / err).log10()
    } else {
        300.0
    }
}

fn impulse_dc_gain(in_rate: f64, out_rate: f64, preset: QualityPreset) -> f64 {
    let n_in = 2048;
    let mut input = vec![0.0_f64; n_in];
    input[n_in / 2] = 1.0;
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let sum: f64 = out.iter().sum();
    // Impulse sum scales by out_rate / in_rate.
    sum * (in_rate / out_rate)
}

fn run_sweep_snr_db(in_rate: f64, out_rate: f64, preset: QualityPreset) -> f64 {
    // Log-free linear chirp from 20 Hz to 16 kHz.
    let f0 = 20.0;
    let f1 = 16000.0;
    let dur = 0.5;
    let n_in = (in_rate * dur) as usize;
    let k = (f1 - f0) / dur;
    let input: Vec<f64> = (0..n_in)
        .map(|i| {
            let t = i as f64 / in_rate;
            0.7 * (2.0 * PI * (f0 * t + 0.5 * k * t * t)).sin()
        })
        .collect();
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let edge = 512.min(out.len() / 8);
    let mut sig = 0.0_f64;
    let mut err = 0.0_f64;
    for (idx, &y) in out[edge..out.len() - edge].iter().enumerate() {
        let t = (edge + idx) as f64 / out_rate;
        let expected = 0.7 * (2.0 * PI * (f0 * t + 0.5 * k * t * t)).sin();
        sig += expected * expected;
        let d = y - expected;
        err += d * d;
    }
    if err > 0.0 {
        10.0 * (sig / err).log10()
    } else {
        300.0
    }
}

fn white_noise_energy_delta_db(in_rate: f64, out_rate: f64, preset: QualityPreset) -> f64 {
    // Deterministic xorshift64 white noise bandlimited by averaging slightly? Use raw uniform noise.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let n_in = 16384;
    let input: Vec<f64> = (0..n_in)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state as f64) / (u64::MAX as f64)) * 2.0 - 1.0
        })
        .collect();
    let out = resample_f64_mono(in_rate, out_rate, preset, &input);
    let in_rms = (input.iter().map(|v| v * v).sum::<f64>() / input.len() as f64).sqrt();
    let edge = 512.min(out.len() / 8);
    let slice = &out[edge..out.len() - edge];
    let out_rms = (slice.iter().map(|v| v * v).sum::<f64>() / slice.len() as f64).sqrt();
    // Upsampling preserves full white noise energy.
    20.0 * (out_rms / in_rms).log10()
}

fn bench_throughput(
    name: &str,
    channels: usize,
    in_rate: f64,
    out_rate: f64,
    preset: QualityPreset,
    preset_label: &'static str,
) -> BenchRow {
    let frames = (in_rate * 2.0) as usize; // 2 seconds of audio
    let input: Vec<f32> = (0..frames * channels)
        .map(|i| ((i as f32) * 0.013).sin() * 0.5)
        .collect();
    let out_frames = ((frames as f64 * out_rate / in_rate).ceil() as usize) + 128;
    let mut output = vec![0.0_f32; out_frames * channels];

    let mut r = Resampler::new(
        in_rate,
        out_rate,
        channels,
        IoSpec::new(SampleType::Float32I, SampleType::Float32I),
        QualitySpec::from_preset(preset),
        RuntimeSpec::default(),
    )
    .expect("bench resampler init");

    let start = Instant::now();
    let p1 = r.process_f32(Some(&input), &mut output);
    let _ = r.process_f32(None, &mut output[p1.odone * channels..]);
    let elapsed = start.elapsed().as_secs_f64().max(1e-9);

    let total_samples = (frames * channels) as f64;
    let msps = (total_samples / elapsed) / 1e6;
    let rt = 2.0 / elapsed;
    BenchRow {
        name: name.to_string(),
        channels,
        in_rate,
        out_rate,
        preset: preset_label,
        msamples_per_sec: msps,
        realtime_factor: rt,
    }
}

fn write_json(path: &str, metrics: &[MetricRow], benches: &[BenchRow], curve: &[(f64, f64)]) {
    let mut s = String::from("{\n  \"version\": \"");
    s.push_str(soxrrs_core::VERSION);
    s.push_str("\",\n  \"metrics\": [\n");
    for (i, m) in metrics.iter().enumerate() {
        let comma = if i + 1 == metrics.len() { "" } else { "," };
        s.push_str(&format!(
            "    {{\"name\":\"{}\",\"category\":\"{}\",\"value\":{:.4},\"unit\":\"{}\",\"target\":\"{}\",\"pass\":{}}}{comma}\n",
            m.name, m.category, m.value, m.unit, m.target, m.pass
        ));
    }
    s.push_str("  ],\n  \"passband_curve_hq\": [\n");
    for (i, (f, db)) in curve.iter().enumerate() {
        let comma = if i + 1 == curve.len() { "" } else { "," };
        s.push_str(&format!("    {{\"hz\":{f:.1},\"db\":{db:.6}}}{comma}\n"));
    }
    s.push_str("  ],\n  \"benchmarks\": [\n");
    for (i, b) in benches.iter().enumerate() {
        let comma = if i + 1 == benches.len() { "" } else { "," };
        s.push_str(&format!(
            "    {{\"name\":\"{}\",\"channels\":{},\"in_rate\":{:.0},\"out_rate\":{:.0},\"preset\":\"{}\",\"msamples_per_sec\":{:.3},\"realtime_factor\":{:.2}}}{comma}\n",
            b.name, b.channels, b.in_rate, b.out_rate, b.preset, b.msamples_per_sec, b.realtime_factor
        ));
    }
    s.push_str("  ]\n}\n");
    fs::write(path, s).expect("write json report");
}

fn write_html(path: &str, metrics: &[MetricRow], benches: &[BenchRow], curve: &[(f64, f64)]) {
    let mut rows = String::new();
    for m in metrics {
        let badge = if m.pass {
            "<span class=\"pass\">PASS</span>"
        } else {
            "<span class=\"fail\">FAIL</span>"
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{:.2} {}</td><td>{}</td><td>{}</td></tr>\n",
            m.category, m.name, m.value, m.unit, m.target, badge
        ));
    }
    let mut bench_rows = String::new();
    for b in benches {
        bench_rows.push_str(&format!(
            "<tr><td>{}</td><td class=\"num\">{}ch</td><td>{}</td><td class=\"num\">{:.2} MS/s</td><td class=\"num\">{:.1}x RT</td></tr>\n",
            b.name, b.channels, b.preset, b.msamples_per_sec, b.realtime_factor
        ));
    }

    // Build simple SVG polyline for passband ripple (-0.02 dB .. +0.02 dB).
    let w = 640.0;
    let h = 160.0;
    let mut pts = String::new();
    let max_f = curve.last().map(|x| x.0).unwrap_or(18000.0);
    for (f, db) in curve {
        let x = 40.0 + (f / max_f) * (w - 60.0);
        let y = h * 0.5 - (db / 0.02).clamp(-1.0, 1.0) * (h * 0.35);
        pts.push_str(&format!("{x:.1},{y:.1} "));
    }

    let html = format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>soxrrs v{ver} Parity &amp; Benchmark Report</title>
<style>
  body {{ font-family: system-ui, -apple-system, sans-serif; background: #0f172a; color: #e2e8f0; max-width: 960px; margin: 2rem auto; padding: 0 1rem; }}
  h1, h2 {{ color: #f8fafc; }}
  .card {{ background: #1e293b; border-radius: 10px; padding: 1.25rem; margin: 1rem 0; border: 1px solid #334155; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 0.92rem; }}
  th, td {{ padding: 0.5rem 0.6rem; border-bottom: 1px solid #334155; text-align: left; }}
  th {{ color: #94a3b8; font-weight: 600; }}
  .num {{ text-align: right; font-variant-numeric: tabular-nums; }}
  .pass {{ background: #065f46; color: #6ee7b7; padding: 2px 8px; border-radius: 999px; font-size: 0.78rem; font-weight: 700; }}
  .fail {{ background: #7f1d1d; color: #fca5a5; padding: 2px 8px; border-radius: 999px; font-size: 0.78rem; font-weight: 700; }}
</style>
</head>
<body>
  <h1>soxrrs v{ver} — Acoustic Parity &amp; Benchmark Report</h1>
  <p>Pure-Rust drop-in <code>libsoxr.so.0</code> (zero C DSP, zero <code>libgomp.so.1</code>).</p>
  <div class="card">
    <h2>Acoustic &amp; Parity Metrics</h2>
    <table>
      <thead><tr><th>Category</th><th>Test</th><th class="num">Measured</th><th>Target</th><th>Status</th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
  <div class="card">
    <h2>HQ Passband Response (44.1 kHz &rarr; 48 kHz, &plusmn;0.02 dB scale)</h2>
    <svg viewBox="0 0 {w} {h}" width="100%" height="{h}" style="background:#0f172a;border-radius:6px">
      <line x1="40" y1="80" x2="620" y2="80" stroke="#475569" stroke-dasharray="4 4"/>
      <text x="6" y="84" fill="#94a3b8" font-size="11">0 dB</text>
      <text x="2" y="28" fill="#64748b" font-size="10">+0.02</text>
      <text x="4" y="138" fill="#64748b" font-size="10">-0.02</text>
      <polyline fill="none" stroke="#38bdf8" stroke-width="2.5" points="{pts}"/>
    </svg>
  </div>
  <div class="card">
    <h2>CPU Throughput Benchmarks (f32 interleaved, single-threaded)</h2>
    <table>
      <thead><tr><th>Conversion</th><th class="num">Ch</th><th>Preset</th><th class="num">Throughput</th><th class="num">Speed</th></tr></thead>
      <tbody>{bench_rows}</tbody>
    </table>
  </div>
</body>
</html>
"##,
        ver = soxrrs_core::VERSION,
        rows = rows,
        bench_rows = bench_rows,
        w = w,
        h = h,
        pts = pts,
    );
    fs::write(path, html).expect("write html report");
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let check_ffmpeg = args.iter().any(|a| a == "--ffmpeg");
    let run_bench = args.iter().any(|a| a == "--bench");
    let json_path = flag_value(&args, "--json");
    let html_path = flag_value(&args, "--html");

    println!(
        "soxrrs-diff-test v{} (acoustic corpus + parity + benchmarks)",
        soxrrs_core::VERSION
    );

    let mut metrics = Vec::new();
    let (hq_44_48, _) = sine_snr_db(44100.0, 48000.0, 997.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "44.1k -> 48k (997 Hz, HQ)".into(),
        category: "Sine SNR",
        value: hq_44_48,
        unit: "dB",
        target: ">= 115 dB".into(),
        pass: hq_44_48 >= 115.0,
    });

    let (vhq_44_48, _) = sine_snr_db(44100.0, 48000.0, 997.0, QualityPreset::VeryHigh);
    metrics.push(MetricRow {
        name: "44.1k -> 48k (997 Hz, VHQ)".into(),
        category: "Sine SNR",
        value: vhq_44_48,
        unit: "dB",
        target: ">= 140 dB".into(),
        pass: vhq_44_48 >= 140.0,
    });

    let (hq_48_44, _) = sine_snr_db(48000.0, 44100.0, 997.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "48k -> 44.1k (997 Hz, HQ)".into(),
        category: "Sine SNR",
        value: hq_48_44,
        unit: "dB",
        target: ">= 115 dB".into(),
        pass: hq_48_44 >= 115.0,
    });

    let (vhq_48_96, _) = sine_snr_db(48000.0, 96000.0, 1000.0, QualityPreset::VeryHigh);
    metrics.push(MetricRow {
        name: "48k -> 96k (1000 Hz, VHQ)".into(),
        category: "Sine SNR",
        value: vhq_48_96,
        unit: "dB",
        target: ">= 140 dB".into(),
        pass: vhq_48_96 >= 140.0,
    });

    let (hq_48_16, _) = sine_snr_db(48000.0, 16000.0, 997.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "48k -> 16k (997 Hz, HQ)".into(),
        category: "Sine SNR",
        value: hq_48_16,
        unit: "dB",
        target: ">= 115 dB".into(),
        pass: hq_48_16 >= 115.0,
    });

    let (mq_44_48, _) = sine_snr_db(44100.0, 48000.0, 997.0, QualityPreset::Medium);
    metrics.push(MetricRow {
        name: "44.1k -> 48k (997 Hz, MQ)".into(),
        category: "Sine SNR",
        value: mq_44_48,
        unit: "dB",
        target: ">= 95 dB".into(),
        pass: mq_44_48 >= 95.0,
    });

    let alias_hq = alias_rejection_db(96000.0, 48000.0, 32000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "96k -> 48k (32 kHz stopband, HQ)".into(),
        category: "Alias Rej",
        value: alias_hq,
        unit: "dB",
        target: "<= -120 dB".into(),
        pass: alias_hq <= -120.0,
    });

    let (ripple_hq, curve) = passband_ripple_db(44100.0, 48000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "44.1k -> 48k (0.1–18 kHz, HQ)".into(),
        category: "Passband",
        value: ripple_hq,
        unit: "dB",
        target: "<= 0.01 dB".into(),
        pass: ripple_hq <= 0.01,
    });

    let mt_hq = multitone_snr_db(44100.0, 48000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "4-tone IMD 44.1k -> 48k (HQ)".into(),
        category: "Multitone",
        value: mt_hq,
        unit: "dB",
        target: ">= 115 dB".into(),
        pass: mt_hq >= 115.0,
    });

    let sweep_hq = run_sweep_snr_db(44100.0, 48000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "Chirp 20 Hz–16 kHz (HQ)".into(),
        category: "Sweep",
        value: sweep_hq,
        unit: "dB",
        target: ">= 115 dB".into(),
        pass: sweep_hq >= 115.0,
    });

    let dc_gain = impulse_dc_gain(44100.0, 48000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "Unit impulse DC gain (HQ)".into(),
        category: "Impulse",
        value: dc_gain,
        unit: "x",
        target: "0.999..1.001".into(),
        pass: (dc_gain - 1.0).abs() <= 0.001,
    });

    let noise_delta = white_noise_energy_delta_db(44100.0, 48000.0, QualityPreset::High);
    metrics.push(MetricRow {
        name: "White noise RMS delta (HQ)".into(),
        category: "Noise",
        value: noise_delta,
        unit: "dB",
        target: "|dB| <= 0.5".into(),
        pass: noise_delta.abs() <= 0.5,
    });

    let mut failed = false;
    for m in &metrics {
        println!(
            "  [{status}] {cat:<10} {name:<34} {val:>8.3} {unit:<3} (target {target})",
            status = if m.pass { "PASS" } else { "FAIL" },
            cat = m.category,
            name = m.name,
            val = m.value,
            unit = m.unit,
            target = m.target,
        );
        if !m.pass {
            failed = true;
        }
    }

    let mut benches = Vec::new();
    if run_bench || json_path.is_some() || html_path.is_some() {
        println!("\nThroughput Benchmarks (f32 interleaved, single-threaded):");
        let specs = [
            (
                "44.1k -> 48k",
                1,
                44100.0,
                48000.0,
                QualityPreset::High,
                "HQ",
            ),
            (
                "44.1k -> 48k",
                2,
                44100.0,
                48000.0,
                QualityPreset::High,
                "HQ",
            ),
            (
                "44.1k -> 48k",
                6,
                44100.0,
                48000.0,
                QualityPreset::High,
                "HQ",
            ),
            (
                "48k -> 44.1k",
                2,
                48000.0,
                44100.0,
                QualityPreset::High,
                "HQ",
            ),
            ("96k -> 48k", 2, 96000.0, 48000.0, QualityPreset::High, "HQ"),
            (
                "44.1k -> 48k",
                2,
                44100.0,
                48000.0,
                QualityPreset::Quick,
                "QQ",
            ),
        ];
        for (name, ch, sr_in, sr_out, preset, label) in specs {
            let row = bench_throughput(name, ch, sr_in, sr_out, preset, label);
            println!(
                "  [BENCH] {:<14} {}ch  {:<3}  {:>6.2} MS/s  ({:>6.1}x RT)",
                row.name, row.channels, row.preset, row.msamples_per_sec, row.realtime_factor
            );
            benches.push(row);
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
            println!("\n  [PASS] FFmpeg LD_PRELOAD smoke test ({so_path})");
        } else {
            println!("\n  [FAIL] FFmpeg LD_PRELOAD smoke test exited with {status}");
            failed = true;
        }
    }

    if let Some(p) = &json_path {
        write_json(p, &metrics, &benches, &curve);
        println!("  [INFO] Wrote JSON report: {p}");
    }
    if let Some(p) = &html_path {
        write_html(p, &metrics, &benches, &curve);
        println!("  [INFO] Wrote HTML report: {p}");
    }

    if failed {
        std::process::exit(1);
    }
}
