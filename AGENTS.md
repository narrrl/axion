# Working on proton-drive-selfhosted

Read `docs/ARCHITECTURE.md` first.

## Rules

- **The SDK is the contract.** Any endpoint change needs a test in
  `crates/psh-conformance/tests/` that drives it through `proton-sdk` /
  `proton-drive-rs`. Update `docs/API_COVERAGE.md` in the same change.
- **Layering is one-way:** `psh-wire` and `psh-domain` never depend on axum
  or sqlx. Handlers in `psh-api` stay thin: extract, call one service, map.
  Rules live in `psh-domain/src/services`.
- **Wire shapes** come from the SDK DTOs (`proton-sdk-rs/crates/*/src/**/dtos.rs`)
  and the upstream schema (`proton-sdk-rs/sdk/client/js/src/internal/apiService/*Types.ts`).
  Cite the source in the type's doc comment.
- **Never log** tokens, passphrases, key material, file or folder names, or
  raw paths with IDs. Log route templates and session UIDs.
- **Store secrets as hashes.** Bearer tokens are stored as SHA-256 only.
- **Migrations** are append-only files in `crates/psh-store/migrations/`.
  Never edit one that has been released.
- Every port method is one atomic operation; services must not assume two
  calls share a transaction.

## Gates

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Commits: Conventional Commits with crate scopes, e.g. `feat(api,domain): …`.

## Findings

Record anything learned that matters beyond this server (SDK behaviour,
performance, changes the apps need) in `FINDINGS.md`.
