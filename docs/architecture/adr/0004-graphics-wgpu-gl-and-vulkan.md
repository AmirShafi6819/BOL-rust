# ADR-0004: `wgpu` Rendering with Hardware GL/GLES Fallback + Vulkan

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`ENV-001` verified that the development host exposes **hardware-accelerated OpenGL `4.5` Core / GLES `3.2`** (`radeonsi`, `kabini`, `ACO`, `1024 MB` VRAM) while **Vulkan only exposes CPU `llvmpipe`** because both AMD GPUs use the `radeon` kernel module. `RES-006` also showed RenderDragon `.material.bin` files are precompiled bgfx bytecode unsuitable for direct execution.

## Decision
1. Use **`wgpu`** in an isolated `bol-render` crate with **both `vulkan` and `gles` backends enabled**.
2. At startup, enumerate adapters and **prefer hardware GPU backends (including GL) over `DeviceType::Cpu` (`llvmpipe`)**, logging the selected backend and device clearly.
3. Write clean-room WGSL pipelines modeling declarative material states (opaque, cutout, translucent, entity, clouds at `Y=192..196`, fog, particles, UI) — never transpile `.material.bin` bytecode.

## Consequences
- True hardware acceleration on both modern Vulkan Linux systems and legacy `radeon`/OpenGL Linux hosts.
- Heavy `wgpu`/`naga` compile overhead remains isolated in `bol-render`.
