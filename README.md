# `wells`

A macOS-first, agent-native persistent terminal runtime and CLI written in Rust (inspired by `herdr-core` / `hc`).

## Documents
- **Agent & Engineering Operating Manual**: [AGENTS.md](AGENTS.md)
- **Architecture & Diagrams**: [docs/architecture.md](docs/architecture.md)
- **Architecture Decision Records (ADRs)**: [docs/adr/README.md](docs/adr/README.md)
- **Feature Board & Claimable Items**: [features/README.md](features/README.md)

## Quick Setup (macOS)
```bash
# Enable version-controlled pre-commit & pre-push git hooks
./scripts/install-hooks.sh

# Run full verification gate
./scripts/verify.sh
```

## Workflow
1. Write/update an ADR in `docs/adr/` for any architectural or protocol decision.
2. Claim the next unblocked item from `features/README.md` (`F01` → `F02` → ...).
3. Implement with cost-appropriate Unit & Integration tests (see `AGENTS.md`).
4. Commit & push through `.githooks/pre-commit` and `.githooks/pre-push`.
