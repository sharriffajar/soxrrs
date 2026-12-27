# soxrrs

**Pure-Rust audio resampling engine** targeting drop-in `libsoxr.so.0` C ABI compatibility for FFmpeg (`libswresample`), `mpv`, and PipeWire, with zero C DSP or OpenMP (`libgomp.so.1`) dependencies.

- **Design Doc:** [docs/designs/soxr_pure_rust_resampler.md](docs/designs/soxr_pure_rust_resampler.md)
- **Roadmap:** [docs/ROADMAP.md](docs/ROADMAP.md)
- **Locked ABI Symbols:** [docs/abi_symbols_lock.txt](docs/abi_symbols_lock.txt) (18 `soxr_*` symbols audited from `/lib/x86_64-linux-gnu/libsoxr.so.0`)
- **License:** Dual-licensed under MIT or Apache-2.0.

## Workspace Structure

- **`crates/soxrrs`**: Public facade crate (`#![forbid(unsafe_code)]`).
- **`crates/soxrrs-core`**: Pure-Rust resampling engine (`#![forbid(unsafe_code)]`, zero external deps), Kaiser-windowed sinc filter bank with cubic Lagrange sub-phase interpolation, sample-format conversion (`f32`/`f64`/`i32`/`i16`, interleaved & split), delay & clip accounting.
- **`crates/soxrrs-capi`**: Drop-in `libsoxr.so.0` C ABI layer (`cdylib` + `rlib`, `SONAME libsoxr.so.0`, all 18 symbols). All `unsafe` code in the workspace is strictly isolated here.
- **`crates/soxrrs-diff-test`**: Dev-only acoustic parity corpus, throughput benchmark suite, FFmpeg `LD_PRELOAD` smoke test, and JSON/HTML report generator.

## Quick Start

```bash
# Build drop-in libsoxr.so.0
cargo build --release -p soxrrs-capi
ln -sf libsoxr.so target/release/libsoxr.so.0

# Run FFmpeg with soxrrs via LD_PRELOAD
LD_PRELOAD=./target/release/libsoxr.so.0 \
  ffmpeg -i input.wav -af "aresample=resampler=soxr:precision=28" -ar 48000 output.wav

# Run tests, acoustic corpus, benchmarks, and HTML report
cargo test --workspace
cargo run --release -p soxrrs-diff-test -- --bench --ffmpeg \
  --json target/report.json --html target/report.html
```

## Verified Status (`v1.0.0`)

- **ABI:** All 18 locked `soxr_*` symbols exported with `SONAME [libsoxr.so.0]`. `DT_NEEDED`: `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `ld-linux-x86-64.so.2` (no `libgomp.so.1`, no `libstdc++`).
- **Acoustic corpus (12/12 PASS):** HQ SNR `153.07 dB`, VHQ SNR `217.89 dB`, alias rejection `-151.78 dB`, passband ripple `0.000 dB` (`0.1–18 kHz`), 4-tone IMD `154.16 dB`, chirp sweep `152.50 dB`.
- **Live FFmpeg `LD_PRELOAD` parity vs system `libsoxr.so.0` (6/6 PASS, exact sample counts):** `140.12 dB` (`f32 p28`), `108.95 dB` (`s16 p20`), `182.22 dB` (`s32 p28`).
- **Single-threaded throughput (pure-Rust exact rational polyphase):** HQ **`11.9–21.1 MS/s`** (`57–270x RT`, `5.3–7.4x` faster than initial baseline), QQ **`39.9 MS/s`** (`452x RT`). VHQ keeps full `f64` precision (`217.89 dB`).
