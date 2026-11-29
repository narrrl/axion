# API coverage

Endpoints the SDK (`proton-sdk` / `proton-drive-rs` 0.12.x) calls, and their
state here. Paths are relative to the base URL. ✅ implemented and covered by
conformance tests, ⬜ not yet.

## Auth — M1

| Endpoint | State |
|---|---|
| `POST auth/v4/info` | ✅ |
| `POST auth/v4` | ✅ |
| `POST auth/v4/2fa` (TOTP) | ✅ |
| `GET auth/v4/scopes` | ✅ |
| `POST auth/v4/refresh` | ✅ |
| `DELETE auth/v4` | ✅ |
| `GET auth/v4/modulus` | ✅ |

## Core — M1

| Endpoint | State |
|---|---|
| `GET core/v4/users` | ✅ |
| `GET core/v4/addresses` | ✅ |
| `GET core/v4/addresses/{id}` | ✅ |
| `GET core/v4/keys/salts` (`locked` scope) | ✅ |
| `GET core/v4/keys/all?Email=` | ✅ |

## Drive tree and events — M2

| Endpoint | State |
|---|---|
| `GET drive/volumes`, `POST drive/volumes`, `GET drive/volumes/{vid}` | ✅ |
| `GET drive/v2/shares/my-files`, `GET drive/shares/{id}` | ✅ |
| `GET drive/volumes/{vid}/links/{lid}/context` | ✅ |
| `POST drive/v2/volumes/{vid}/links` (batch details) | ✅ |
| `GET drive/v2/volumes/{vid}/folders/{lid}/children` | ✅ |
| `POST drive/v2/volumes/{vid}/folders` | ✅ |
| `POST drive/v2/volumes/{vid}/links/{lid}/checkAvailableHashes` | ✅ |
| `PUT …/links/{lid}/rename`, `PUT …/links/{lid}/move`, `PUT drive/volumes/{vid}/links/move-multiple` | ✅ |
| `GET drive/volumes/{vid}/events/latest`, `GET drive/v2/volumes/{vid}/events/{cursor}` | ✅ |

Notes:

- Sibling names are unique per folder by `Hash` among drafts and active
  links; a clash is `2500` with `Details.ConflictLinkID`.
- A stale `OriginalHash` on rename or move is `2000`, which makes the SDK
  refetch and retry. Moving a folder into its own subtree is `2511`.
- Events: every change is written in the same transaction as its event.
  Create is `1`, move is `2`, rename is `3`. An unknown cursor answers
  `Refresh: true` with the latest `EventID`.
- Moving between shares (`NewShareID`) waits for sharing (M7).

## Files, revisions, blocks — M3

| Endpoint | State |
|---|---|
| `POST drive/v2/volumes/{vid}/files`, `…/files/small` (multipart) | ⬜ |
| `GET/POST …/files/{lid}/revisions`, `…/revisions/small` | ⬜ |
| `GET/PUT/DELETE …/revisions/{rid}`, `POST …/revisions/{rid}/restore` | ⬜ |
| `GET …/revisions/{rid}/verification` | ⬜ |
| `POST drive/blocks`, storage `BareURL` upload/download (`pm-storage-token`) | ⬜ |
| `POST drive/volumes/{vid}/links/{lid}/copy` | ⬜ |
| `POST drive/volumes/{vid}/thumbnails` | ⬜ |
| `GET drive/volumes/{vid}/folders/{lid}/calculate-descendents-size` | ⬜ |

## Trash and devices — M4

| Endpoint | State |
|---|---|
| `POST drive/v2/volumes/{vid}/trash_multiple`, `PUT …/trash/restore_multiple`, `POST …/trash/delete_multiple` | ⬜ |
| `GET drive/volumes/{vid}/trash`, `DELETE drive/volumes/{vid}/trash` | ⬜ |
| `POST drive/v2/volumes/{vid}/delete_multiple` | ⬜ |
| `GET/POST drive/devices`, `PUT/DELETE drive/devices/{id}` | ⬜ |

## Photos — M6, Sharing and public links — M7

See the endpoint list in the project plan; all ⬜.

## Extensions

| Endpoint | State |
|---|---|
| `GET x/v1/capabilities` | ✅ |
| `GET healthz` | ✅ |
