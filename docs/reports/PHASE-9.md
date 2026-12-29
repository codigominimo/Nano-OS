# Phase 9 — AI inference

**English** · [Castellano](PHASE-9.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Delivered

- `nano-ai`: GGUF reader and Llama models in `f32`, on CPU. `no_std`, without `unsafe`, memory allocations or dependencies; it brings its own exponential, square root, sine and cosine.
- SentencePiece-style tokenizer and choice of the most likely token (no sampling).
- `MODEL_OPEN` call: copies the model from the boot medium to read-only pages of a single process (ABI version 4).
- `storyteller` program outside the kernel and `ai` macromodule (`logger` + `storyteller`). The installer copies the model to disk.

## Model

It is not distributed with the code. Download [`stories260K.gguf`](https://huggingface.co/ggml-org/models/tree/main/tinyllamas) (1,185,376 bytes) into `models/`. SHA-256: `270cba1bd5109f42d03350f60406024560464db173c0e387d91f0426d3bd256d`. Its license has not been checked.

It is a tiny model that continues stories in English. It does not answer questions.

## Usage

```powershell
cargo xtask ai
```

## Tests run (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test`: exit code 0. `cargo clippy -- -D warnings` (host and UEFI): no warnings.

| Test | Checks |
|---|---|
| `nano-ai` (4) | Minimal GGUF, tokenizer, limits; truncated or altered files without panic; the real model |
| `ai::installs-with-its-model` | Installs the macromodule and the model on an empty disk |
| `ai::same-story-as-the-host` | From that disk, the text equals the one the host generates |
| `ai::without-model` | Without a model, the program says so and the boot finishes |

Without the model file, the tests that need it are skipped and say so. The output has not been compared with another implementation (llama.cpp).

## Measured budget

| Item | Bytes |
|---|---|
| Model file | 1,185,376 |
| Copies in RAM while generating (loader and process) | 2,370,752 |
| Working memory used, 80 positions | 107,856 |
| Working memory reserved in the program | 196,608 |
| `storyteller` program | 20,992 |

The 80 positions take about 0.7 s on TCG (`model.elapsed_ms` between 700 and 740). Not measured on hardware or with virtualization.

Without AI: EFI 147,968 bytes (phase 8: 146,944), ISO 206,848, free RAM 254,468 KiB (same), `boot.kernel_us` median 56,795 (50,274–60,186). Identical ISO after `cargo clean` (SHA-256 `32ED638F…91C884`).

## Changes that affect everything

- Each process's stack goes from 16 to 32 KiB.
- The process that opens the model may use 60 s of CPU instead of 1 s.

## Limits

- The start of the story is fixed: there is no text input.
- Llama in `f32` only, up to 8 layers; no quantized weights.
- The UEFI loader rejects files over 4 MiB and the FAT12 volume is around 2 MiB: a larger model requires reading it from disk.
- The model is not signed, unlike packages.
