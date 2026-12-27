# soxrrs

**Pure-Rust audio resampling engine** targeting drop-in `libsoxr.so.0` C ABI compatibility for FFmpeg (`libswresample`), `mpv`, and PipeWire, with zero C DSP or OpenMP (`libgomp.so.1`) dependencies.

- **Design Doc:** [docs/designs/soxr_pure_rust_resampler.md](docs/designs/soxr_pure_rust_resampler.md)
- **Roadmap:** [docs/ROADMAP.md](docs/ROADMAP.md)
- **Locked ABI Symbols:** [docs/abi_symbols_lock.txt](docs/abi_symbols_lock.txt) (18 `soxr_*` symbols audited from `/lib/x86_64-linux-gnu/libsoxr.so.0`)
- **License:** Dual-licensed under MIT or Apache-2.0.

## Workspace Structure

- **`crates/soxrrs`**: Public facade crate (`#![forbid(unsafe_code)]`).
- **`crates/soxrrs-core`**: Pure-Rust resampling engine (`#![forbid(unsafe_code)]`), sample-format conversion, quality presets, delay & clip accounting.
- **`crates/soxrrs-capi`**: Drop-in `libsoxr.so.0` C ABI layer (`cdylib` + `rlib`, `SONAME libsoxr.so.0`). All `unsafe` code in the workspace is strictly isolated here.
- **`crates/soxrrs-diff-test`**: Dev-only differential test harness comparing `soxrrs` against system `libsoxr.so.0`.

## Status

Initial scaffold and architecture docs (`v0.1.0` pre-release). See [docs/ROADMAP.md](docs/ROADMAP.md) for current milestones.
