# Disaster Recovery & Backup Runbook

## Rules

1. Never run `git push --force`, `git reset --hard`, `git clean -fdx`, or delete unmerged branches without explicit owner approval.
2. Push every meaningful checkpoint promptly and verify remote commit hashes via `git ls-remote origin`.
3. Before risky refactors or branch integrations, inspect `git status --short --branch` and ensure working trees are clean or checkpointed.

## Verification of Remote Recovery

```bash
git ls-remote origin
git fetch origin --prune
```

## Independent Local Backup (Outside GitHub)

Create a self-contained portable backup bundle containing all refs and history (no secrets, no ignored proprietary files):

```bash
mkdir -p ../BOL-rust-backups
git bundle create "../BOL-rust-backups/BOL-rust-$(date -u +%Y%m%dT%H%M%SZ).bundle" --all
git bundle verify "../BOL-rust-backups/"*.bundle
```

To restore from a bundle into a fresh directory:

```bash
git clone /path/to/BOL-rust-YYYYMMDDTHHMMSSZ.bundle BOL-rust-restored
```
