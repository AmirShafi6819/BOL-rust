# Agent Registry

Active engineering hierarchy for **BOL-rust**.

## Level 1 — Principal Orchestrator

| ID | Role | Scope |
| :--- | :--- | :--- |
| `ORCH-00` | Principal Engineering Orchestrator | Global architecture, task scheduling, integration, Git governance, quality gates, risk management |

## Level 2/3 — Active Research Agents (Wave 1)

| Agent ID | Conversation ID | Task ID | Division | Status | Owned Output |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `AGT-RES-001` | `35e1a5fa-f537-4ff9-bd35-d3919b5050a5` | `RES-001` | Reverse Engineering & Architecture | RESEARCHING | Report -> `docs/research/horizon-and-refs.md` |
| `AGT-RES-002` | `3b2c0938-4021-442b-af8b-99e2f92b1798` | `RES-002` | Bedrock Protocol | RESEARCHING | Report -> `docs/research/bedrock-protocol-1.21.5x.md` |
| `AGT-RES-003` | `904ef9cf-8063-4a12-a28e-d0571a9a295d` | `RES-003` | RakNet Networking | RESEARCHING | Report -> `docs/research/raknet-transport.md` |
| `AGT-RES-004` | `b547f75d-d606-44f6-9a84-1b1d9dadd40f` | `RES-004` | Authentication & Security | RESEARCHING | Report -> `docs/research/authentication.md` |
| `AGT-RES-005` | `caf8414d-3e33-4ae8-ac91-a37c87fdc428` | `RES-005` | World, Storage & Registries | RESEARCHING | Report -> `docs/research/world-and-formats.md` |
| `AGT-RES-006` | `78e1286a-bec4-4a43-8bc4-396ef29a6a84` | `RES-006` | Rendering, Assets, UI, Audio & Linux | RESEARCHING | Report -> `docs/research/rendering-and-platform.md` |

> Wave 1 agents are read-only researchers returning cited reports to `ORCH-00` to prevent concurrent file conflicts during repository bootstrap. Subsequent implementation/review agents will receive dedicated git branches and isolated file ownership.
