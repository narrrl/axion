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
  settings, mail, hidden albums. None of it is part of Proton's API, and
  Proton answers those paths with an error.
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

## Hidden albums

Capability `hidden-albums`. Proton has no way to hide photos: there is no
hidden tag, and `AlbumDto.Hidden` is reported but cannot be set. What the
Proton API does have is the album-only photo, one whose parent is an album
instead of the photos root. The timeline lists only the root's children,
so such a photo is in the album but not in the timeline. Hidden albums are
built on that.

**A hidden photo is a photo whose parent is a hidden album.**

On Axion:

- `PUT axion/v1/photos/volumes/{vid}/albums/{lid}/hidden` with
  `{"Hidden": true}` hides an album. In one transaction, each photo of the
  album moves out of the timeline into it, under the name and passphrase
  its album entry already holds (encrypted to the album key by
  `add-multiple`). Nothing is re-encrypted on the server. The photo's
  timeline entry is kept, so `{"Hidden": false}` puts it back exactly.
- Without more, hiding is all or nothing: one shared photo, or one that
  cannot move (another photo in the album holds its name, or it has no
  name hash in the timeline), refuses the whole request. With
  `{"Hidden": true, "SkipBlocked": true}` the album is hidden anyway: such
  photos are taken out of the album, stay in the timeline, and come back
  in the reply as `{"Skipped": [{"LinkID", "Reason"}]}`, `Reason` being
  `shared`, `name-conflict` or `no-timeline-name`. Apps should send it and
  tell the user what stayed visible. A shared album, or a shared photo
  that lives in the album itself, still refuses.
- Adding a photo to a hidden album (`add-multiple`) hides it the same way,
  and removing it (`remove-multiple`) shows it again, unless another hidden
  album holds it.
- Deleting a hidden album (`DELETE …/albums/{lid}` without
  `DeleteAlbumPhotos=1`) first takes its photos out of it as
  `remove-multiple` would, so they go back to the timeline or to another
  hidden album that holds them. Only a photo with no timeline entry, or
  whose timeline name another photo took meanwhile, still refuses the
  delete with `200302`.
- **Hidden wins.** A hidden photo leaves every album that is shown, and
  cannot be added to one. Showing it again returns it to the timeline, not
  to those albums.
- No Proton listing returns a hidden album or photo: not the album list,
  folder children, the trash listing (emptying the trash keeps them), or
  events, where they read as deleted. Official Proton apps on Axion
  therefore show them nowhere. By ID they still open through the album's
  key, so Axion apps list them with `GET axion/v1/photos/volumes/{vid}/albums/hidden`
  and `GET axion/v1/volumes/{vid}/trash/hidden`, then use the ordinary
  Proton calls.
- `duplicates` still finds a hidden photo under its timeline name, so a
  backup does not upload it into the timeline again.
- A hidden album or photo cannot be shared, and a shared album, or one
  holding a shared photo, cannot be hidden.
- The server learns which IDs are hidden, as it already knows tags and
  album membership. It learns nothing about their content.

On Proton (proton.me), apps get as close as the API allows:

1. Keep the hidden flag in the app's own synced settings, since Proton
   stores none.
2. Add the photo to the album, then `transfer-multiple` it into the album
   (re-encrypted for the album) so it leaves the timeline.
3. Remove it from albums that are shown.

The photo then appears in no timeline, but official Proton apps still show
the album and the photos in it, and favouriting one there moves it back to
the timeline.

If Proton makes `Hidden` settable, Axion implements Proton's request on the
same flag. `axion/v1/…/hidden` becomes a deprecated alias, and apps on
Proton copy their flags into the native field once. The photos are already
album-only photos, so none of them has to move.

## Names

- **Axion**: the product, its web app and the name the apps show.
- **`psh`**: the command, and the prefix of this repository's crates.
- `proton-drive-selfhosted` was the working name; servers before
  `axion/v1` still report it in `x/v1/capabilities`, and axion-client still
  recognises it.
