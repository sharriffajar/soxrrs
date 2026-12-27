# Desain Arsitektur `soxrrs`: Pure-Rust Drop-In `libsoxr.so.0`

Status: **Draft Awal (2026-12-27)**
Target SONAME: **`libsoxr.so.0`**
Konsumen utama: FFmpeg (`libswresample/soxr_resample.c`, `--enable-libsoxr`), `mpv`, PipeWire, dan aplikasi audio Rust native.

## 1. Tujuan & Batas Ruang Lingkup

`soxrrs` adalah reimplementasi dan pembungkus C ABI **pure-Rust** untuk `libsoxr` (SoX Resampler Library) yang:

1. Mengekspor penuh **18 simbol `soxr_*`** yang dikunci di [../abi_symbols_lock.txt](../abi_symbols_lock.txt) dengan `SONAME libsoxr.so.0`.
2. Menjaga seluruh inti DSP dan manajemen buffer di **`soxrrs-core`** dengan `#![forbid(unsafe_code)]`.
3. Menghilangkan ketergantungan C `libsoxr` dan **`libgomp.so.1`** (OpenMP runtime) dari `DT_NEEDED`, sehingga aman di-`LD_PRELOAD` ke FFmpeg/mpv maupun di-embed ke binary statis / WASM.
4. Memanfaatkan ekosistem pure-Rust yang sudah teruji (`rubato`) sebagai fondasi DSP dan menyediakan lapisan kompatibilitas presisi untuk preset kualitas, variable-rate (`io_ratio`), dan sample-format conversion.

Di luar ruang lingkup v0.1:

- Tidak menyediakan backend OpenMP (`libgomp`).
- Tidak menggantikan seluruh `libswresample` (hanya jalur resampler `soxr`).

## 2. Struktur Workspace (4 Crate)

Mengikuti pola yang sudah terbukti di `subrs` (`libass.so.9`) dan `vmafrs` (`libvmaf.so.3`):

| Crate | Trust Boundary | Tanggung Jawab |
| --- | --- | --- |
| `crates/soxrrs` | `#![forbid(unsafe_code)]` | Facade publik Rust yang idiomatik (re-export `soxrrs-core`). |
| `crates/soxrrs-core` | `#![forbid(unsafe_code)]` | Mesin resampling pure-Rust, konversi format sampel (`f32`/`f64`/`i32`/`i16`, interleaved/split), preset kualitas SoX, delay/clipping tracking, dan scratch pool. |
| `crates/soxrrs-capi` | `unsafe` terkarantina | `cdylib` + `rlib` dengan `SONAME libsoxr.so.0`, layout `#[repr(C)]`, dan seluruh 18 simbol `soxr_*` tanpa panic melintasi batas FFI. |
| `crates/soxrrs-diff-test` | Dev-only CLI | Differential test harness melawan `/lib/x86_64-linux-gnu/libsoxr.so.0`, analisis FFT (SNR, THD+N, passband ripple, alias rejection), dan generator `report.html`. |

## 3. Kontrak ABI & 18 Simbol Terkunci

Hasil audit langsung `/lib/x86_64-linux-gnu/libsoxr.so.0` di VPS hanya memuat **18 simbol** dengan `DT_NEEDED`: `[libm.so.6, libgomp.so.1, libc.so.6]`.

Kelompok simbol:

1. **Info & Error (4):** `soxr_version`, `soxr_engine`, `soxr_error`, `soxr_set_error`
2. **Spec Builders (3):** `soxr_io_spec`, `soxr_quality_spec`, `soxr_runtime_spec`
3. **Lifecycle (3):** `soxr_create`, `soxr_clear`, `soxr_delete`
4. **Kontrol & Introspeksi (4):** `soxr_delay`, `soxr_num_clips`, `soxr_set_io_ratio`, `soxr_set_num_channels`
5. **Processing (4):** `soxr_process`, `soxr_set_input_fn`, `soxr_output`, `soxr_oneshot`

### Catatan Layout `#[repr(C)]`

Tiga struct value passed-by-value wajib dicocokkan byte-for-byte terhadap `soxr.h` resmi pada `x86_64-unknown-linux-gnu` sebelum rilis Fase 2:

- `soxr_io_spec_t`: `itype`, `otype`, `scale`, `e`, `flags`
- `soxr_quality_spec_t`: `precision`, `phase_response`, `passband_end`, `stopband_begin`, `e`, `flags`
- `soxr_runtime_spec_t`: `log2_min_dft_size`, `log2_large_dft_size`, `coef_size_kbytes`, `num_threads`, `e`, `flags`

FFmpeg (`libswresample/soxr_resample.c`) terutama memanggil:

- `soxr_quality_spec`
- `soxr_io_spec`
- `soxr_create`
- `soxr_process`
- `soxr_delay`
- `soxr_delete`
- `soxr_clear`
- `soxr_error`

Seluruh simbol lain tetap diekspor agar kompatibel penuh dengan `mpv`, PipeWire, dan test suite `libsoxr`.

## 4. Strategi DSP & Pemetaan Preset Kualitas

`libsoxr` mendefinisikan preset kualitas berbasis bit presisi (`recipe`):

| Preset | Precision (bit) | Target SNR | Karakter Filter | Pemetaan `soxrrs-core` |
| --- | ---: | ---: | --- | --- |
| `SOXR_QQ` | ~12 (cubic/fast) | ~70 dB | Cepat, latensi sangat rendah | Cubic / low-tap linear interpolation |
| `SOXR_LQ` | 16 | >= 96 dB | Stopband cepat | Sinc/FFT window pendek (`BlackmanHarris4`) |
| `SOXR_MQ` | 16 | >= 96 dB | Seimbang | Sinc sedang (`BlackmanHarris4` / Kaiser) |
| `SOXR_HQ` | 20 | >= 120 dB | Default studio / FFmpeg | Async sinc panjang / FFT oversampled (`precision >= 20`) |
| `SOXR_VHQ` | 28 | >= 168 dB (f64) | Mastering / archival | `f64` internal precision, window panjang & alias suppression ketat |

### Variable-Rate (`soxr_set_io_ratio`)

- Untuk rasio tetap (`SOXR_HI_PREC_CLOCK` / fixed ratio): jalur FFT / polyphase sinc cepat dengan alokasi nol pada hot path.
- Untuk rasio dinamis (`SOXR_VR` / `soxr_set_io_ratio(io_ratio, slew_len)`): interpolasi asinkron (`rubato` `SincFixedIn` / `SincFixedOut` dengan update rasio halus `set_resample_ratio_relative`).

### Penanganan Flush & Delay

- Saat `ibuf == NULL` atau `ilen == 0` (setelah end-of-stream), `soxr_process` memompa sampel padding untuk menguras filter tail hingga `soxr_delay()` mencapai `0.0`.
- `soxr_delay` mengembalikan estimasi grup delay dalam satuan sampel **output** (konsisten dengan `libswresample`).

## 5. Rencana Verifikasi Parity & Performa

1. **ABI Layout Test (`soxrrs-diff-test --abi`):** verifikasi `sizeof` dan `offsetof` ketiga struct `#[repr(C)]` terhadap header C `soxr.h`.
2. **Symbol & Dependency Gate:** `readelf -d target/release/libsoxr.so.0` hanya menampilkan `SONAME [libsoxr.so.0]` dan library runtime OS (`libgcc_s.so.1`, `libm.so.6`, `libc.so.6`). Probe `dlopen` memastikan seluruh 18 simbol resolve.
3. **Differential Acoustic Harness:**
   - Sine sweep (20 Hz s.d. Nyquist), 1 kHz / 997 Hz single-tone, dual-tone IMD, unit impulse, dan pink/white noise.
   - Metrik perbandingan C vs Rust: **SNR (dB)**, **THD+N (dB)**, **passband ripple (dB)**, **alias rejection (dB)**, dan **group delay delta (sampel)**.
4. **Live FFmpeg `LD_PRELOAD` Smoke Test:**
   ```bash
   LD_PRELOAD=./target/release/libsoxr.so.0 ffmpeg -y -f lavfi -i "sine=frequency=997:duration=2:sample_rate=44100" \
     -af "aresample=resampler=soxr:precision=28" -ar 48000 /tmp/soxrrs_out.wav
   ```
   Bandingkan langsung SNR / spektrum output terhadap run FFmpeg tanpa `LD_PRELOAD`.

## 6. Mitigasi Risiko

- **Panic di batas C ABI:** seluruh `extern "C"` entrypoint di `soxrrs-capi` dibungkus `std::panic::catch_unwind` dan mengembalikan pesan error lewat `soxr_error`.
- **Alokasi ulang saat hot path:** seluruh scratch buffer (input/output planar `f64`/`f32`, staging interleaved) dipra-alokasi saat `soxr_create`.
- **Kompatibilitas integer rounding & dithering/clipping:** `soxr_num_clips` menghitung tepat setiap sampel integer yang di-clamp ke batas `i16`/`i32` setelah dikalikan `io_spec.scale`.
