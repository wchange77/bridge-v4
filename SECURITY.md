# Security Policy

## Security & Compliance Boundaries

Bridge v4 is built around strict isolation and provider-Terms-of-Service compliance:

1. **Zero Credential Proxying**: Bridge never reads, copies, relays, or extracts OAuth tokens or API keys from local AI coding CLIs. Personal subscriptions stay strictly local to the user's own machine.
2. **Machine-Wide Single-Slot Personal Lock**: Personal subscription slots enforce an OS-level exclusive machine lock (`personal.lock`) preventing concurrent multi-session slot sharing.
3. **Fixed-Egress Circuit Breaker**: Isolated Claude slots verify outbound IP and ASN consistency and freeze immediately on proxy loss or egress drift.
4. **B-Tier Vessel Isolation**: The LAN collaboration server (`bridge --profile vessel`) runs under a dedicated unprivileged account with `ProtectHome=tmpfs`, nftables outbound denial (`tools/company/bridge-co.nft`), Rust SSH branch gating (`git-gate`), and scoped tokens (`bm_` / `bvl_` / `brf_`).
5. **Explicit Host-Confirmed Local Cleanup**: Remote cleanup is default-off; every file move requires an Ed25519-signed manifest verified via BLAKE2b-512, explicit local operator confirmation, same-volume atomic move (no symlink/hardlink/NTFS junction following), and 30-day undo quarantine.
6. **Multi-Step Guard & Audit Timeline**: `vessel-intel` correlates cross-project probes, bulk reads, and sensitive path attempts into `work_id`-scoped Calls timelines with explicit human confirmation gates.

## Reporting a Vulnerability

Please open a private security advisory on GitHub (`Security -> Advisories -> Report a vulnerability`) rather than filing a public issue with exploit details. Include reproduction steps, affected component (`rust/kernel`, `rust/vessel-intel`, `desktop/src-tauri`, or `desktop/src`), and impact.
