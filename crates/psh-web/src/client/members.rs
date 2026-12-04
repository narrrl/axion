//! Sharing with other users. The flow follows proton-drive-rs `share_node`,
//! `list_share_members`, `update_member_role`, `accept_invitation` and
//! `unshare_node`; request shapes follow psh-wire::sharing.

use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, Session, array, component, field, value};
use crate::crypto::{self, PrivateKey, PublicKey};

use super::account::Account;
use super::drive::{Drive, Folder, Link, listed};

/// Upstream `MemberRole` permission masks.
const VIEWER: u8 = 4;
const EDITOR: u8 = 6;
const ADMIN: u8 = 22;

/// The role name the page shows for a permission mask.
fn role(permissions: u64) -> &'static str {
    match permissions {
        22 => "admin",
        6 => "editor",
        _ => "viewer",
    }
}

fn permissions(role: &str) -> Result<u8> {
    match role {
        "viewer" => Ok(VIEWER),
        "editor" => Ok(EDITOR),
        "admin" => Ok(ADMIN),
        _ => Err(DATA),
    }
}

/// Unlocks a standard share's key with whichever address key can read its
/// passphrase: the owner's, or a member's, whose key packet the server
/// splices in.
async fn unlock_share(account: &mut Account, share: &str) -> Result<(Value, PrivateKey)> {
    let details = account
        .session
        .call("GET", &format!("/drive/shares/{}", component(share)), None)
        .await?;
    let address = details["AddressID"].as_str().unwrap_or_default();
    let passphrase = field(&details, "Passphrase")?;
    let mut candidates: Vec<_> = account.addresses.iter().collect();
    candidates.sort_by_key(|candidate| candidate.id != address);
    let key = candidates
        .iter()
        .find_map(|candidate| {
            let secret = Zeroizing::new(candidate.key.decrypt_armored_message(passphrase).ok()?);
            PrivateKey::from_armored(details["Key"].as_str()?, &secret).ok()
        })
        .ok_or(Error::Message("This share’s key could not be unlocked."))?;
    Ok((details, key))
}

/// The share's root link details, read through the share's volume.
async fn root_entry(session: &mut Session, details: &Value) -> Result<Value> {
    let path = format!(
        "/drive/v2/volumes/{}/links",
        component(field(details, "VolumeID")?)
    );
    let mut list = session
        .call(
            "POST",
            &path,
            Some(&json!({"LinkIDs": [field(details, "LinkID")?]})),
        )
        .await?;
    list["Links"]
        .as_array_mut()
        .and_then(|links| links.pop())
        .ok_or(Error::Message("This shared item is no longer available."))
}

/// Opens a standard share as a drive of its own.
pub async fn open_share(account: &mut Account, share: &str) -> Result<Drive> {
    let (details, key) = unlock_share(account, share).await?;
    let entry = root_entry(&mut account.session, &details).await?;
    let link: Link = value(&entry["Link"])?;
    let name = link.name(&key)?;
    let volume = field(&details, "VolumeID")?.to_owned();
    let address = details["AddressID"].as_str().unwrap_or_default().to_owned();
    if link.kind == 1 {
        let root = Folder::open(&entry, &key, name)?;
        return Ok(Drive::shared(volume, share.to_owned(), address, root, None));
    }
    let root = Folder {
        id: String::new(),
        name,
        key,
        hash_key: Zeroizing::new(Vec::new()),
    };
    Ok(Drive::shared(
        volume,
        share.to_owned(),
        address,
        root,
        Some((link.id, entry)),
    ))
}

/// The account's computers (`drive/devices`): each one's synced root, by
/// share, named by decrypting the root link with the share key. A device
/// whose share cannot be opened is listed without a name.
pub async fn devices(account: &mut Account) -> Result<Value> {
    let listed_devices = account.session.call("GET", "/drive/devices", None).await?;
    let mut rows = Vec::new();
    for item in array(&listed_devices, "Devices")? {
        let device = &item["Device"];
        let share = field(&item["Share"], "ShareID")?.to_owned();
        let name = match unlock_share(account, &share).await {
            Ok((details, key)) => root_entry(&mut account.session, &details)
                .await
                .ok()
                .and_then(|entry| value::<Link>(&entry["Link"]).ok())
                .and_then(|link| link.name(&key).ok()),
            Err(_) => None,
        };
        rows.push(json!({
            "id": device["DeviceID"], "share": share, "name": name,
            "type": device["Type"], "created": device["CreateTime"],
            "synced": device["LastSyncTime"],
        }));
    }
    Ok(json!({"items": rows}))
}

/// One row of a shared listing: the item, its share, and what the caller
/// may do with it.
async fn shared_row(account: &mut Account, share: &str) -> Result<Value> {
    let (details, key) = unlock_share(account, share).await?;
    let entry = root_entry(&mut account.session, &details).await?;
    let mut item = listed(&entry, &key).ok_or(DATA)?;
    item["share"] = share.into();
    let membership = &entry["Membership"];
    if membership.is_object() {
        item["role"] = role(membership["Permissions"].as_u64().unwrap_or(0)).into();
        item["inviter"] = membership["InviterEmail"].clone();
        item["membership"] = membership["MembershipID"].clone();
        item["since"] = membership["InviteTime"].clone();
    }
    Ok(item)
}

/// Every page of an `AnchorID` listing.
async fn pages(session: &mut Session, base: &str, key: &str) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    let mut path = base.to_owned();
    loop {
        let mut page = session.call("GET", &path, None).await?;
        array(&page, key)?;
        rows.extend(
            page[key]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default(),
        );
        match page["AnchorID"].as_str() {
            Some(anchor) if page["More"].as_bool() == Some(true) => {
                let separator = if base.contains('?') { '&' } else { '?' };
                path = format!("{base}{separator}AnchorID={}", component(anchor));
            }
            _ => return Ok(rows),
        }
    }
}

/// Items other users shared with this account. Items that can no longer be
/// opened are left out rather than failing the list.
pub async fn shared_with_me(account: &mut Account) -> Result<Value> {
    let links = pages(&mut account.session, "/drive/v2/sharedwithme", "Links").await?;
    let mut items = Vec::with_capacity(links.len());
    for link in &links {
        if let Some(share) = link["ShareID"].as_str()
            && let Ok(item) = shared_row(account, share).await
        {
            items.push(item);
        }
    }
    Ok(json!({"items": items}))
}

/// Items in this drive's volume that have members, invitations or a link,
/// each with `people`: how many members and pending invitations it has.
pub async fn shared_by_me(account: &mut Account, drive: &Drive) -> Result<Value> {
    let base = format!("/drive/v2/volumes/{}/shares", component(&drive.volume));
    let links = pages(&mut account.session, &base, "Links").await?;
    let mut items = Vec::with_capacity(links.len());
    for link in &links {
        if let Some(share) = link["ShareID"].as_str()
            && let Ok(mut item) = shared_row(account, share).await
        {
            if let Ok(people) = people(account, share).await {
                item["people"] = people.into();
            }
            items.push(item);
        }
    }
    Ok(json!({"items": items}))
}

/// Members and pending invitations of `share`.
async fn people(account: &mut Account, share: &str) -> Result<usize> {
    let base = format!("/drive/v2/shares/{}", component(share));
    let mut count = 0;
    for (path, key) in [("members", "Members"), ("invitations", "Invitations")] {
        let list = account
            .session
            .call("GET", &format!("{base}/{path}"), None)
            .await?;
        count += list[key].as_array().map_or(0, Vec::len);
    }
    Ok(count)
}

/// Pending invitations to this account, with the item names decrypted.
pub async fn invitations(account: &mut Account) -> Result<Value> {
    let list = pages(
        &mut account.session,
        "/drive/v2/shares/invitations",
        "Invitations",
    )
    .await?;
    let mut rows = Vec::with_capacity(list.len());
    for listed in &list {
        let Some(id) = listed["InvitationID"].as_str() else {
            continue;
        };
        let path = format!("/drive/v2/shares/invitations/{}", component(id));
        let Ok(details) = account.session.call("GET", &path, None).await else {
            continue;
        };
        let invitation = &details["Invitation"];
        let name = invitation_name(account, &details).ok();
        rows.push(json!({
            "id": id, "name": name, "folder": details["Link"]["Type"].as_u64() == Some(1),
            "mime": details["Link"]["MIMEType"], "inviter": invitation["InviterEmail"],
            "role": role(invitation["Permissions"].as_u64().unwrap_or(0)),
            "created": invitation["CreateTime"],
        }));
    }
    Ok(json!({"invitations": rows}))
}

/// The invited item's name: the key packet opens the share passphrase, the
/// share key opens the name.
fn invitation_name(account: &Account, details: &Value) -> Result<String> {
    let share = &details["Share"];
    let passphrase = account
        .addresses
        .iter()
        .find_map(|address| {
            address
                .key
                .decrypt_armored_message(share["Passphrase"].as_str()?)
                .ok()
        })
        .map(Zeroizing::new)
        .ok_or(DATA)?;
    let key = PrivateKey::from_armored(field(share, "ShareKey")?, &passphrase)?;
    let name = key.decrypt_armored_message(field(&details["Link"], "Name")?)?;
    String::from_utf8(name).map_err(|_| DATA)
}

/// Accepts an invitation by signing its session key with the invited
/// address's key.
pub async fn accept(account: &mut Account, id: &str) -> Result<()> {
    let path = format!("/drive/v2/shares/invitations/{}", component(id));
    let details = account.session.call("GET", &path, None).await?;
    let invitation = &details["Invitation"];
    let invitee = field(invitation, "InviteeEmail")?.to_lowercase();
    let address = account
        .addresses
        .iter()
        .find(|address| address.email.to_lowercase() == invitee)
        .ok_or(Error::Message(
            "This invitation is for an address this account cannot unlock.",
        ))?;
    let keys: Vec<&PrivateKey> = account.addresses.iter().map(|a| &a.key).collect();
    let signature =
        crypto::accept_invitation(field(invitation, "KeyPacket")?, &keys, &address.key)?;
    account
        .session
        .call(
            "POST",
            &format!("{path}/accept"),
            Some(&json!({"SessionKeySignature": signature})),
        )
        .await?;
    Ok(())
}

pub async fn reject(account: &mut Account, id: &str) -> Result<()> {
    let path = format!("/drive/v2/shares/invitations/{}/reject", component(id));
    account.session.call("POST", &path, None).await?;
    Ok(())
}

/// Leaves a share this account is a member of.
pub async fn leave(account: &mut Account, share: &str, membership: &str) -> Result<()> {
    let path = format!(
        "/drive/v2/shares/{}/members/{}",
        component(share),
        component(membership)
    );
    account.session.call("DELETE", &path, None).await?;
    Ok(())
}

impl Drive {
    /// Who the item is shared with: members, pending invitations and
    /// whether editors may share it further. `null` when it is not shared.
    pub async fn members(&self, account: &mut Account, data: &Value) -> Result<Value> {
        let Some(share) = self.item_share(account, data).await? else {
            return Ok(json!({"members": [], "invitations": [], "editorsCanShare": false}));
        };
        member_listing(account, &share).await
    }

    /// Invites addresses on this instance to the item, sharing it first
    /// when needed. Addresses already invited or members are skipped.
    pub async fn invite(&self, account: &mut Account, data: &Value) -> Result<Value> {
        let emails: Vec<String> = serde_json::from_value(data["emails"].clone())?;
        let permissions = permissions(field(data, "role")?)?;
        let (share, session_key) = self
            .share_for(account, field(data, "id")?, data["share"].as_str())
            .await?;
        let existing = member_listing(account, &share).await?;
        let taken: Vec<String> = ["members", "invitations"]
            .iter()
            .flat_map(|key| existing[*key].as_array().cloned().unwrap_or_default())
            .filter_map(|row| row["email"].as_str().map(str::to_lowercase))
            .collect();
        let inviter = self.signing_address(account)?;
        let (inviter_email, inviter_key) = (inviter.email.clone(), inviter.key.clone());
        let mut skipped = Vec::new();
        let mut invited = 0;
        for email in &emails {
            let email = email.trim();
            if email.is_empty() {
                continue;
            }
            if taken.contains(&email.to_lowercase())
                || account
                    .addresses
                    .iter()
                    .any(|address| address.email.eq_ignore_ascii_case(email))
            {
                skipped.push(email.to_owned());
                continue;
            }
            let lookup = format!("/core/v4/keys/all?Email={}", component(email));
            let keys = match account.session.call("GET", &lookup, None).await {
                Ok(keys) => keys,
                Err(error) if error.code(2501) || error.code(33102) => {
                    return Err(Error::Owned(format!(
                        "{email} has no account on this instance."
                    )));
                }
                Err(error) => return Err(error),
            };
            let armored = keys["Address"]["Keys"]
                .as_array()
                .and_then(|keys| {
                    keys.iter()
                        .find(|key| key["Primary"].as_u64() == Some(1))
                        .or_else(|| keys.first())
                })
                .and_then(|key| key["PublicKey"].as_str())
                .ok_or_else(|| Error::Owned(format!("{email} has no account on this instance.")))?;
            let public = PublicKey::from_armored(armored)?;
            let (key_packet, signature) =
                crypto::encrypt_invitation(&session_key, &inviter_key, &public)?;
            let body = json!({
                "Invitation": {
                    "InviterEmail": inviter_email, "InviteeEmail": email,
                    "Permissions": permissions, "KeyPacket": key_packet,
                    "KeyPacketSignature": signature,
                },
                "EmailDetails": {},
            });
            account
                .session
                .call(
                    "POST",
                    &format!("/drive/v2/shares/{}/invitations", component(&share)),
                    Some(&body),
                )
                .await?;
            invited += 1;
        }
        Ok(json!({"invited": invited, "skipped": skipped}))
    }

    /// Changes or removes a member or invitation of the item's share.
    pub async fn change_member(&self, account: &mut Account, data: &Value) -> Result<()> {
        let share = self.item_share(account, data).await?.ok_or(DATA)?;
        let kind = match field(data, "kind")? {
            "member" => "members",
            "invitation" => "invitations",
            _ => return Err(DATA),
        };
        let path = format!(
            "/drive/v2/shares/{}/{kind}/{}",
            component(&share),
            component(field(data, "target")?)
        );
        match data["role"].as_str() {
            Some(role) => {
                let body = json!({"Permissions": permissions(role)?});
                account.session.call("PUT", &path, Some(&body)).await?;
            }
            None => {
                account.session.call("DELETE", &path, None).await?;
            }
        }
        Ok(())
    }

    pub async fn set_editors_can_share(&self, account: &mut Account, data: &Value) -> Result<()> {
        let allowed = data["value"].as_bool().ok_or(DATA)?;
        let share = self.item_share(account, data).await?.ok_or(DATA)?;
        let path = format!("/drive/shares/{}/editors-can-share", component(&share));
        account
            .session
            .call("PUT", &path, Some(&json!({"Value": allowed})))
            .await?;
        Ok(())
    }

    /// Stops sharing the item: members, invitations and its public link go
    /// with the share.
    pub async fn unshare(&self, account: &mut Account, data: &Value) -> Result<()> {
        if let Some(share) = self.item_share(account, data).await? {
            let path = format!("/drive/shares/{}?Force=1", component(&share));
            account.session.call("DELETE", &path, None).await?;
        }
        Ok(())
    }

    /// The share named in `data`, the share of an item in the current
    /// listing, or this drive's own share when `id` is its root.
    async fn item_share(&self, account: &mut Account, data: &Value) -> Result<Option<String>> {
        if let Some(share) = data["share"].as_str() {
            return Ok(Some(share.to_owned()));
        }
        let id = field(data, "id")?;
        if !self.share_id().is_empty() && self.is_share_root(id) {
            return Ok(Some(self.share_id().to_owned()));
        }
        self.node_share(account, id).await
    }
}

async fn member_listing(account: &mut Account, share: &str) -> Result<Value> {
    let base = format!("/drive/v2/shares/{}", component(share));
    let members = account
        .session
        .call("GET", &format!("{base}/members"), None)
        .await?;
    let invitations = account
        .session
        .call("GET", &format!("{base}/invitations"), None)
        .await?;
    let details = account
        .session
        .call("GET", &format!("/drive/shares/{}", component(share)), None)
        .await?;
    let rows = |list: &Value, key: &str, id: &str, email: &str| -> Vec<Value> {
        list[key]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| {
                        json!({
                            "id": row[id], "email": row[email],
                            "role": role(row["Permissions"].as_u64().unwrap_or(0)),
                            "inviter": row["InviterEmail"], "created": row["CreateTime"],
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(json!({
        "share": share,
        "members": rows(&members, "Members", "MemberID", "Email"),
        "invitations": rows(&invitations, "Invitations", "InvitationID", "InviteeEmail"),
        "editorsCanShare": details["EditorsCanShare"].as_bool().unwrap_or(false),
        "owner": details["Creator"],
    }))
}
