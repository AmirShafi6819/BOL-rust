# ADR-0002: Clean-Room Sans-I/O RakNet v11 Transport

- **Status:** Accepted
- **Date:** 2026-12-29

## Context
`RES-003` evaluated `bedrock-crustaceans/raknet` (`0.1`), `rust-raknet` (`1.4.0`), `raknet-rust` (`0.2.0`), `tokio-raknet` (`0.2.0`), and `rak-rs` (`0.3.3`). None has confirmed battle-testing across all Bedrock `1.21.5x` quirks (`sin6_family = 23 LE`, `10` vs `20` internal addresses, `u16 BE` bit-lengths, `u24 LE` wrap-around, ACK/NACK range DoS caps, split limits), and most couple tightly to a specific async runtime.

## Decision
Build a clean-room **Sans-I/O** `bol-raknet` crate implementing RakNet v11 wire codecs, state machines, reliability, ACK/NACK range coding, and bounded split reassembly with zero async-runtime dependency. A thin non-blocking `std::net` (or optional async) socket driver layers on top for IPv4/IPv6 dual-stack UDP.

## Consequences
- Deterministic unit/fuzz testing with zero sockets or flakiness.
- Full control over DoS bounds (range expansion caps, max split fragments, byte caps, TTLs) and Bedrock quirks.
- Keeps future NetherNet/WebRTC transport pluggable behind a transport trait.
