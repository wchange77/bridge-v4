# Contributing to Bridge v4

Thank you for your interest in contributing!

## Principles

1. **Zero GPL/AGPL in Main Binaries**: All Cargo and npm dependencies must pass `cd desktop && node scripts/release-preflight.mjs --offline`.
2. **Zero Unsafe DOM Sinks**: All frontend code (`desktop/src/**` and `static/views/pod*.js`) must use safe DOM APIs (`document.createElement`, `textContent`) with zero `innerHTML` / `outerHTML` / `insertAdjacentHTML` / `eval`.
3. **Compliance First**: Never add code that reads CLI OAuth credentials, proxies personal subscriptions across users/machines, or bypasses fixed-egress / confirmation gates.
4. **Minimal Dependencies**: Prefer standard library and existing locked workspace dependencies over adding new crates or npm packages.

## Running Tests Locally

```bash
# Rust server workspace (bridge-kernel + vessel-intel)
cargo test --locked --manifest-path rust/Cargo.toml --workspace

# Desktop Rust backend (Tauri 2 core)
cargo test --locked --manifest-path desktop/src-tauri/Cargo.toml --lib --test vessel_contract --test bridge_mcp

# Desktop TypeScript frontend & scripts
cd desktop
npm ci
npm test
npm run build
node scripts/release-preflight.mjs --offline
node --test scripts/*.test.mjs
```
