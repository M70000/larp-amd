## Summary
<!-- Concise explanation of what this PR changes and why. -->

## Problem & Root Cause
<!-- Evidence from play.log, profiling, or code audit. -->

## Changes Made
<!-- Bullet list of exact files, structs, and invariants preserved. -->

## Expected Gains (Analytical)
<!-- Theoretical CPU/GPU/VRAM/latency impact before running the A/B test. -->
- **Raw FPS / Frame Time:**
- **Stutters / 1% Lows:**
- **VRAM / Host RAM:**
- **Shader Cache Impact:** None (`crates/larp-shader` untouched) / Recompile required

## Experimental Gains (A/B Benchmark)
<!-- Generated via `tools\compare-logs.ps1 -Baseline <before.log> -Candidate <after.log>` -->
- **Hardware:** AMD Ryzen 7 5700X (8C/16T, Zen 3) · AMD Radeon RX 6800 XT 16 GB (RDNA 2) · 32 GB RAM · Windows 11 Pro
- **Test Scene:**

| Metric | Baseline | Candidate | Delta |
|---|---:|---:|---:|
| **Raw FPS (avg)** | | | |
| **Raw FPS (median)** | | | |
| **Displayed FPS (FG 2x)** | | | |
| `larp` Prep (CPU) | | | |
| Title / Recording CPU | | | |
| GPU wait | | | |
| Stutters > 100 ms | | | |

## Verification
- [ ] `cargo test -p larp-gpu --lib` passed
- [ ] `cargo test -p larp-formats --lib` passed
- [ ] `cargo build --release -p larp` succeeded with zero new warnings
- [ ] Verified shader cache invariance (`git diff v2026.12.06-amd-4.5.1 -- crates/larp-shader shaders/` empty)
