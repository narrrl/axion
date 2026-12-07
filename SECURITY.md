# Security policy

Axion stores other people's encrypted files, mail and keys. Please report
security problems privately so they can be fixed before they are public.

## Reporting a vulnerability

Email **contact@narl.io** with the subject `SECURITY: <short summary>`.
Include:

- the version (`psh --version`) or commit, and how it is deployed;
- what an attacker can do, and what they need first (an account, a share,
  a public link, network position);
- steps or a proof of concept that reproduce it.

Do not open a public issue, and do not test against instances you do not
run. Expect an answer within 7 days. Once a fix is released, the report is
credited in the [changelog](CHANGELOG.md) unless you ask otherwise.

## Supported versions

Only the latest release and `main` get security fixes.

## Scope

In scope: the `psh` server, the web app under `/web/`, the operator
dashboard, and the container image built from `deploy/Dockerfile`.

Especially welcome:

- anything that lets the server or another user read plaintext names,
  contents or keys;
- access to another account's files, shares, links or mail;
- bypassing sign-in, two-factor, the operator token or throttling;
- tokens, passphrases, names or raw IDs reaching the logs.

Out of scope: denial of service by volume, missing hardening headers
without a concrete attack, and problems in Proton's own apps or services.

## Design notes for reviewers

The server never receives passwords (SRP) or private keys in the clear.
Bearer tokens are stored only as SHA-256 hashes. The web app decrypts in
the browser; the server holds ciphertext. See
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
