# Development Environment Assessment (Phase 0)

Verified on `2026-12-29` in `/home/amirhossein/Desktop/BOL-rust`.

## Host Hardware & OS

| Component | Observed Value | Engineering Impact |
| :--- | :--- | :--- |
| OS / Kernel | Linux `7.0.0-56-generic` x86_64 (Ubuntu) | Native Linux target |
| CPU | 4 logical cores | Cap heavy parallel builds (`CARGO_BUILD_JOBS=2`) |
| RAM | `4.8 GiB` total (`~1.8 GiB` available, `7.6 GiB` swap) | **High risk of OOM during link/codegen.** Keep debuginfo minimal, avoid parallel LLVM/wgpu builds, prefer slim crates. |
| Disk | `118 GiB` total, `35 GiB` available (`70%` used) | Watch `target/` growth; clean unused profiles periodically. |
| Display Session | `X11` (`DISPLAY=:0.0`, `WAYLAND_DISPLAY` unset) | Support both X11 and Wayland runtime paths. |
| GPU 0 | AMD/ATI Mullins [Radeon R4/R5 Graphics] (`0x9851`, `kabini`) | Bound to `radeon` kernel module (`amdgpu` loaded with `0` refs) |
| GPU 1 | AMD/ATI Sun XT [Radeon HD 8670A/8670M/8690M / R5 M330 / M430 / Radeon 520 Mobile] | Bound to `radeon` kernel module |
| OpenGL | **Accelerated** — OpenGL `4.5` Core Profile / GLES `3.2` (Mesa `26.2.4`, `radeonsi`, `kabini`, `ACO`), `1024 MB` VRAM (`733 MB` free dedicated, unified memory) | **Primary hardware backend on this host** |
| Vulkan | Instance `1.4.341`, **only `llvmpipe` (CPU)** exposed due to `radeon` driver (`VK_ERROR_INCOMPATIBLE_DRIVER` on `radv`) | **Critical finding:** Renderer MUST support OpenGL/GLES fallback (`wgpu` GL backend via `radeonsi`) and avoid selecting CPU Vulkan over hardware GL! |

## Toolchain

| Tool | Status | Version / Notes |
| :--- | :--- | :--- |
| `rustc` | Installed | `1.101.0` (`4fe83d837 2026-12-22`) |
| `cargo` | Installed | `1.101.0` (`6b5fa4792 2026-12-16`) |
| `rustfmt`, `clippy`, `rust-docs` | Installed | Available via rustup |
| Target | Installed | `x86_64-unknown-linux-gnu` |
| `git` | Installed | `2.53.0` |
| `gh` | Installed & authenticated | Account `AmirShafi6819` (scopes: `repo`, `workflow`, `read:org`, `gist`, `delete_repo`) |
| `gcc`, `g++`, `cmake`, `pkg-config` | Installed | Available |
| `python3`, `node`, `npm` | Installed | Available |
| `vulkaninfo`, `glxinfo` | Installed | Available |
| `clang`, `ninja`, `libtool`, `protoc`, `git-lfs` | **Missing** | Documented; install only if a crate requires them |

## Native Development Headers (`pkg-config`)

- **Present:** `zlib`, `libssl`/`openssl`/`libcrypto`, `libzstd`, `xwayland`, `xkbcomp`.
- **Missing (needed before window/audio/native builds):** Check & install `libwayland-dev`, `libx11-dev`, `libxkbcommon-dev`, `libasound2-dev` (or PipeWire), `libudev-dev`, `libdbus-1-dev` (for `secret-service` keyring if native), `libegl-dev`/`libgl-dev` when graphics/audio crates are introduced.

## Reference Binary Availability

- **Minecraft Bedrock `1.21.51` / `1.21.50` binary:** Not present on this host. Per legal/clean-room constraints, we will not download unauthorized copies. Research proceeds from public specifications, open-source references, and user-supplied legitimate test environments/assets when available.
