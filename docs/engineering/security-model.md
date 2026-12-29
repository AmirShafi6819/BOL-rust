# Engineering Standards & Security Model (Bootstrap)

## Core Principles

1. Safe Rust by default; any `unsafe` requires isolation, justification, safety invariants, independent review, and targeted tests.
2. Treat all network packets, world files, resource packs, and external inputs as untrusted.
3. Never commit or log secrets, OAuth tokens, XBL/XSTS tokens, or private keys.
4. Keep core/protocol/world/auth crates headless (zero GUI/audio/window dependencies) for fast low-RAM testing and CI.
5. Never disable tests or silence errors to pass CI.
