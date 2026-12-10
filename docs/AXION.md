# Axion and Proton: what is whose

Axion is a self-hosted, end-to-end encrypted drive server (this repository,
command `psh`). It is not made by, affiliated with or endorsed by Proton AG.
This page is the one place that says how Axion relates to Proton's API and
to the apps built on it. The apps' READMEs link here.

## Two APIs

| | Paths | Defined by | Called through |
|---|---|---|---|
| **Proton Drive API** | `auth/`, `core/`, `drive/`, the block storage URLs | Proton (upstream SDK schema) | [proton-sdk](https://crates.io/crates/proton-sdk), [proton-drive-rs](https://crates.io/crates/proton-drive-rs) |
| **Axion API** | `/axion/v1/*` | this repository | [axion-client](https://crates.io/crates/axion-client) |

- Axion implements the Proton Drive API so the SDK works unchanged. Its
  answers follow the SDK's DTOs and the upstream schema; `docs/API_COVERAGE.md`
  lists what is covered.
- Everything Axion adds lives under `/axion/v1/`: server identity,
  capabilities, event push, search indexes, invite sign-up, instance
  settings, mail. None of it is part of Proton's API, and Proton answers
  those paths with an error.
- `x/v1/` is the old name of `/axion/v1/` and answers for one more release,
  marked `Deprecation: true`.
- The SDK never calls `/axion/v1`, and axion-client never re-implements a
  Proton endpoint.

## How an app finds out it talks to Axion

1. The user types a server address. `axion_client::Server::parse` treats
   Proton's own domains as Proton.
2. `ServerIdentity::probe` calls `GET axion/v1/server`, which needs no session
   and no app version. It answers `Product: "Axion"`, the version, the
   instance name, the public-link origin and, if the instance has its own SRP
   modulus, the key that signs it.
3. `ServerIdentity::configure` builds the SDK configuration: the server's
   base URL, that key trusted, and no human-verification page (Axion has
   none, and an Axion challenge must never be sent to Proton's).
4. After sign-in, `AxionSession::connect` reads `axion/v1/capabilities` for
   the session's Axion features.

## Trust: the SRP modulus key

Proton's clients accept only an SRP modulus signed by Proton's key. An
instance that runs its own modulus (`psh modulus generate`) signs it with its
own key. Apps take that key from `axion/v1/server` on the first sign-in and
**pin its fingerprint**; a later sign-in that is offered another key, or none,
is refused. Operators print the fingerprint with:

```sh
psh modulus key --fingerprint
```

so users can compare it before they first sign in.

## The apps

proton-drive-linux, Proton Gallery and Proton Stream are Proton apps first.
Their default builds contain no Axion code and talk to Proton only. Each has
an **Axion build**, made with the `axion` cargo feature (and, on Android, the
`axion` product flavour with its own application ID), which adds the server
field, the Axion branding and axion-client. A session made by the Axion build
on an Axion server is never resumed by the Proton build, and the other way
round.

The Axion builds ship as their own packages, installable next to the
Proton ones:

| App | AUR | Android |
| --- | --- | --- |
| proton-drive-linux | `axion-drive-linux-bin` | — |
| Proton Gallery | `axion-gallery-bin` | `io.narl.protongallery.axion` ("Axion Gallery") |
| Proton Stream | `axion-stream-bin` | `io.narl.protonstream.axion` ("Axion Stream") |

## Names

- **Axion**: the product, its web app and the name the apps show.
- **`psh`**: the command, and the prefix of this repository's crates.
- `proton-drive-selfhosted` was the working name; servers before
  `axion/v1` still report it in `x/v1/capabilities`, and axion-client still
  recognises it.
