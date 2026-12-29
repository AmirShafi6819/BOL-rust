# CONTRIBUTING.md — BOL-rust Engineering Workflow

All human contributors and AI agents MUST follow these rules.

## Branching & Integration

- Never commit directly to `main` after the initial bootstrap commit.
- Create one branch per task using the convention:
  - `research/<task-id>-<short-slug>`
  - `arch/<task-id>-<short-slug>`
  - `feat/<task-id>-<short-slug>`
  - `fix/<task-id>-<short-slug>`
  - `perf/<task-id>-<short-slug>`
  - `test/<task-id>-<short-slug>`
  - `docs/<task-id>-<short-slug>`
- Respect task file ownership recorded in `docs/project/task-registry.md`.
- Integrate into `main` only after review, checks, and explicit integration verification.

## Commit & Push Discipline

1. Inspect `git status` and active branch before editing.
2. Make atomic, descriptive commits (`<type>(<scope>): <summary> [TASK-ID]`).
3. Run `cargo fmt --all -- --check`, `cargo clippy`, and relevant tests before marking ready.
4. Push meaningful milestones and clearly labeled checkpoints promptly.
5. Verify remote commit hashes; never claim a push succeeded without verifying.

## Forbidden Without Explicit Owner Approval

- Force pushing (`git push --force`)
- Destructive resets (`git reset --hard`) or cleans (`git clean -fdx`)
- Deleting unmerged branches
- Committing secrets, tokens, keys, credentials, or proprietary assets
- Making the repository public

## Evidence & Anti-Shortcut Standards

- Every technical claim in `docs/research/` must carry an evidence tag:
  `[VERIFIED]`, `[STRONG]`, `[HYPOTHESIS]`, or `[UNKNOWN]`.
- Never replace an unimplemented subsystem with fake/hardcoded behavior and call it complete.
- Never suppress errors or disable failing tests to obtain green CI.
