# Roadmap soxrrs

Status per 2026-12-27. Versi workspace target awal `0.1.0` (pra-rilis).

Legenda:

- `[x]` selesai dan sudah diverifikasi
- `[ ]` belum selesai atau sengaja ditunda

## Fase 0: Fondasi, Kontrak ABI & Differential Test Harness

- [x] **Audit simbol sistem `libsoxr.so.0`**: seluruh **18 simbol `soxr_*`** dari `/lib/x86_64-linux-gnu/libsoxr.so.0` dikunci di [abi_symbols_lock.txt](abi_symbols_lock.txt). FFmpeg lokal terkonfirmasi built dengan `--enable-libsoxr`.
- [x] **Dokumen arsitektur & desain**: [soxr_pure_rust_resampler.md](designs/soxr_pure_rust_resampler.md) mendefinisikan batas keamanan crate, kontrak `#[repr(C)]`, pemetaan kualitas, dan strategi parity numerik.
- [x] **Skeleton workspace 4 crate inti**: `soxrrs-core` (`#![forbid(unsafe_code)]`), `soxrrs-capi` (`cdylib` + `rlib`, target `SONAME libsoxr.so.0`), `soxrrs-diff-test` (harness parity vs `libsoxr.so.0` sistem), dan facade `soxrrs`.
- [ ] **Verifikasi layout `#[repr(C)]` & probe `dlopen`**: uji ukuran/offset `soxr_io_spec_t`, `soxr_quality_spec_t`, dan `soxr_runtime_spec_t` terhadap `soxr.h` (GCC probe) + `scripts/dlopen_probe.c` (`/proc/self/maps`, tanpa `libgomp.so.1` dan `libstdc++`).

## Fase 1: Engine Resampling Inti (`soxrrs-core`)

- [ ] **Format sampel & layout kanal**: dukungan penuh `float32`, `float64`, `int32`, dan `int16` untuk layout *interleaved* (`I`) maupun *split/planar* (`S`) dengan clipping counter (`num_clips`).
- [ ] **Integrasi `rubato` & preset kualitas SoX**: pemetaan `SOXR_QQ` / `SOXR_LQ` / `SOXR_MQ` / `SOXR_HQ` / `SOXR_VHQ` (linear-phase & minimum-phase, stopband attenuation, passband width, steep filter) ke kernel sinc/FFT pure-Rust.
- [ ] **Variable-rate resampling (`set_io_ratio`) & delay accounting**: dukungan perubahan rasio dinamis halus (`slew_len`), flush akhir stream (`ibuf = NULL`), serta `soxr_delay` akurat dalam satuan sampel output.
- [ ] **Mode streaming callback (`soxr_set_input_fn` + `soxr_output`)** dan **`soxr_oneshot`**.

## Fase 2: Drop-In `libsoxr.so.0` & Validasi FFmpeg `LD_PRELOAD`

- [ ] **Ekspor penuh 18 simbol terkunci** di `crates/soxrrs-capi` (`SONAME libsoxr.so.0`, seluruh `unsafe` terkarantina di `soxrrs-capi`, `DT_NEEDED` hanya `libc`/`libm`/`libgcc_s`, tanpa `libgomp.so.1`).
- [ ] **Corpus parity & uji akustik (`soxrrs-diff-test`)**: sine sweep, multitone, impulse response, white noise, konversi `44.1k <-> 48k`, `48k <-> 96k`, `48k -> 16k`, dan edge case silence/clipping. Target: SNR >= 115 dB (HQ) / >= 140 dB (VHQ), alias rejection <= -120 dB (HQ), passband ripple <= 0.01 dB.
- [ ] **Laporan diff HTML interaktif**: `report.json` + `report.html` menampilkan grafik respons frekuensi, THD+N, impulse response, dan perbandingan C vs Rust.
- [ ] **Smoke test live FFmpeg `LD_PRELOAD`**: `LD_PRELOAD=./target/release/libsoxr.so.0 ffmpeg -i in.wav -af aresample=resampler=soxr:precision=28 -ar 48000 out.wav` terverifikasi berjalan mulus dan cocok dengan `libsoxr` C sistem.
- [ ] **Hardening & fuzzing**: uji null pointer seluruh fungsi C ABI, rasio ekstrem (`1:64` s.d. `64:1`), buffer nol, `num_channels = 0` / besar, double `delete`/`clear`, tanpa panic/OOM.

## Fase 3: Performa CPU, Real-Time & Zero-Alloc Hot Path

- [ ] **Zero-allocation hot path** pada `soxr_process` menggunakan scratch buffer yang dialokasikan saat `soxr_create`.
- [ ] **Benchmark throughput multi-channel** (`1ch`, `2ch`, `6ch`, `8ch`) pada `44.1k -> 48k`, `48k -> 44.1k`, dan `96k -> 48k` dibandingkan langsung terhadap `/lib/x86_64-linux-gnu/libsoxr.so.0`.
- [ ] **Multi-thread opsional** (via `rayon` terisolasi / `num_threads` di `soxr_runtime_spec_t`) tanpa menarik `libgomp.so.1`.

## Opsional & Rilis (`crates.io` / `nvm.web.id`)

- [ ] **WASM Audio Playground (`crates/soxrrs-web`, `web/`)**: upload WAV/sweep di browser, bandingkan respons frekuensi/aliasing langsung di `https://nvm.web.id/soxrrs/studio/`.
- [ ] **CI & rilis lintas platform**: GitHub Actions (tests, clippy `-D warnings`, ABI probe `SONAME`/`NEEDED`/`dlopen`, `cargo-deny`), biner prebuilt Linux/macOS/Windows (`libsoxr.so.0`), dan publikasi ke **crates.io**.
- [ ] **Integrasi ke ekosistem NVM**: tampilkan di `nvm.web.id/soxrrs/` dan perbarui node `swr-soxr` pada `/notes/ffmpeg-rust-rewrite-map/` dari *Partial* ke *NVM Lab Shipped [C-ABI Drop-In]*.
