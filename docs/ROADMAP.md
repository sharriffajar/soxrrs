# Roadmap soxrrs

Status per 2026-12-27. Versi workspace target awal `0.1.0` (pra-rilis).

Legenda:

- `[x]` selesai dan sudah diverifikasi
- `[ ]` belum selesai atau sengaja ditunda

## Fase 0: Fondasi, Kontrak ABI & Differential Test Harness

- [x] **Audit simbol sistem `libsoxr.so.0`**: seluruh **18 simbol `soxr_*`** dari `/lib/x86_64-linux-gnu/libsoxr.so.0` dikunci di [abi_symbols_lock.txt](abi_symbols_lock.txt). FFmpeg lokal terkonfirmasi built dengan `--enable-libsoxr`.
- [x] **Dokumen arsitektur & desain**: [soxr_pure_rust_resampler.md](designs/soxr_pure_rust_resampler.md) mendefinisikan batas keamanan crate, kontrak `#[repr(C)]`, pemetaan kualitas, dan strategi parity numerik.
- [x] **Skeleton workspace 4 crate inti**: `soxrrs-core` (`#![forbid(unsafe_code)]`), `soxrrs-capi` (`cdylib` + `rlib`, target `SONAME libsoxr.so.0`), `soxrrs-diff-test` (harness parity vs `libsoxr.so.0` sistem), dan facade `soxrrs`.
- [x] **Verifikasi layout `#[repr(C)]` & probe `dlopen`**: ukuran/offset `soxr_io_spec_t` (32 B), `soxr_quality_spec_t` (48 B), dan `soxr_runtime_spec_t` (32 B) serta nilai preset `QQ..BIT28` terverifikasi langsung via `dlopen` terhadap `/lib/x86_64-linux-gnu/libsoxr.so.0` (`libsoxr-0.1.3`), tanpa `libgomp.so.1` dan `libstdc++`.

## Fase 1: Engine Resampling Inti (`soxrrs-core`)

- [x] **Format sampel & layout kanal**: dukungan penuh `float32`, `float64`, `int32`, dan `int16` untuk layout *interleaved* (`I`) maupun *split/planar* (`S`) dengan clipping counter (`num_clips`).
- [x] **Filter bank pure-Rust & preset kualitas SoX**: implementasi zero-dependency Kaiser-windowed sinc (`bessel_i0`) dengan interpolasi kubik Lagrange antar sub-fase (`SOXR_QQ` Catmull-Rom; `LQ/MQ/HQ/VHQ` tersinkronisasi dengan `libsoxr-0.1.3`).
- [x] **Variable-rate resampling (`set_io_ratio`) & delay accounting**: dukungan perubahan rasio dinamis halus (`slew_len`), flush akhir stream (`ibuf = NULL`), inisialisasi `num_channels = 0` untuk FFmpeg, serta `soxr_delay` dalam satuan sampel output.
- [x] **Mode streaming callback (`soxr_set_input_fn` + `soxr_output`)** dan **`soxr_oneshot`**.

## Fase 2: Drop-In `libsoxr.so.0` & Validasi FFmpeg `LD_PRELOAD`

- [x] **Ekspor penuh 18 simbol terkunci** di `crates/soxrrs-capi` (`SONAME libsoxr.so.0`, seluruh `unsafe` terkarantina di `soxrrs-capi`, `DT_NEEDED` hanya `libgcc_s.so.1`/`libm.so.6`/`libc.so.6`/`ld-linux-x86-64.so.2`, tanpa `libgomp.so.1`).
- [x] **Corpus parity & uji akustik (`soxrrs-diff-test`)**: 12/12 lulus — sine (`HQ` 153.02 dB, `VHQ` 191.19 dB, `MQ` 133.36 dB), alias rejection (`-151.78 dB`), passband ripple (`0.000 dB`), 4-tone IMD (`156.10 dB`), chirp sweep 20 Hz–16 kHz (`152.02 dB`), unit impulse DC gain (`1.000x`), dan white noise RMS delta (`-0.205 dB`).
- [x] **Laporan diff HTML interaktif**: generator `--json target/report.json --html target/report.html` dengan tabel metrik akustik, grafik SVG passband response HQ, dan tabel benchmark throughput.
- [x] **Smoke test live FFmpeg `LD_PRELOAD`**: lulus 6 kasus (`44.1k->48k`, `48k->44.1k`, `96k->48k`, `48k->16k`, mono `f32`, stereo `s16`/`s32`, `precision=20/28`) dengan panjang sampel identik dan SNR 108.95 dB (`s16`) s.d. 182.22 dB (`s32`).
- [x] **Hardening & edge cases C ABI**: 6 unit test di `soxrrs-capi` mencakup null handle seluruh fungsi `soxr_*`, lazy `num_channels = 0`, flush probe `(NULL, 0, NULL, 0)`, rasio ekstrem (`1:64` & `64:1`), `set_io_ratio` slew, `soxr_clear`, callback streaming (`soxr_set_input_fn` + `soxr_output`), dan `soxr_oneshot`.

## Fase 3: Performa CPU, Real-Time & Zero-Alloc Hot Path

- [x] **Zero-allocation hot path (<= 8 kanal)** pada `soxr_process` menggunakan buffer pra-alokasi di `soxrrs-core` dan stack fast path `[&[u8]; 8]` untuk split I/O (`mono`, `stereo`, `5.1`, `7.1`).
- [x] **Benchmark throughput multi-channel** (`soxrrs-diff-test --bench` + komparasi C `dlopen`): setelah fast path **exact rational polyphase** (`gcd` + 4-way unrolled `evaluate_phase`), `soxrrs` HQ naik ~3–3.8x ke **`4.4–10.8 MS/s`** (`27–141x RT`, `0.23–0.32x` vs C pada `44.1k↔48k`), QQ **`27.0 MS/s`** (`0.45x` vs C 59.6 MS/s), dan VHQ SNR naik ke **`217.89 dB`**. Optimasi lanjutan: half-band/FFT overlap-add untuk rasio besar (`96k->48k`).
- [x] **Multi-thread opsional** (via `std::thread::scope` zero-dependency di `soxrrs-core`, menghormati `num_threads >= 2` di `soxr_runtime_spec_t` untuk stream multi-channel besar) tanpa menarik `libgomp.so.1` atau crate tambahan; parity bit-exact terverifikasi (`multithread_matches_singlethread_bit_exact`).

## Opsional & Rilis (`crates.io` / `nvm.web.id`)

- [x] **WASM Audio Playground (`crates/soxrrs-web`, `web/`)**: binding zero-dependency `wasm32-unknown-unknown` (`55 KB` `.wasm`) + UI browser (`web/index.html`: sine/chirp generator, upload audio, resample `QQ..VHQ`, waveform canvas, playback Web Audio, download WAV).
- [x] **CI GitHub Actions (`.github/workflows/ci.yml`)**: clippy `-D warnings`, workspace tests, ABI probe (`SONAME`/`libgomp`/`libstdc++`/18 simbol), corpus akustik + artifact `report.json`/`report.html`. (Publikasi biner prebuilt & `crates.io` masih menunggu rilis.)
- [ ] **Integrasi ke ekosistem NVM**: tampilkan di `nvm.web.id/soxrrs/` dan perbarui node `swr-soxr` pada `/notes/ffmpeg-rust-rewrite-map/` dari *Partial* ke *NVM Lab Shipped [C-ABI Drop-In]*.
