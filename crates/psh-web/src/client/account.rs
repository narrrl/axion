//! Authentication and account DTO fields follow psh-wire::{auth, core},
//! proton-sdk src/session.rs and src/account.rs.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::api::{DATA, Error, Result, Session, array, field, json_request};
use crate::crypto::{self, PrivateKey};

pub struct Pending {
    session: Session,
    secret: KeySecret,
    trusted_modulus: Vec<String>,
    pub totp: bool,
}

/// What unlocks the user keys: the password at sign-in, or the passphrases
/// derived from it when a saved session resumes.
enum KeySecret {
    Password(Zeroizing<String>),
    Passphrases(Vec<(String, Zeroizing<Vec<u8>>)>),
}

pub struct Address {
    pub id: String,
    pub key_id: String,
    pub email: String,
    pub key: PrivateKey,
}

pub struct Account {
    pub session: Session,
    /// The instance's own SRP modulus signer, if it has one, trusted besides
    /// Proton's key. Public link passwords are sealed against the same
    /// modulus as sign-in.
    pub trusted_modulus: Vec<String>,
    pub addresses: Vec<Address>,
    pub primary: usize,
    /// Every user key with its ID, kept to re-lock them on a password change.
    user_keys: Vec<(String, PrivateKey)>,
    /// The passphrase of each unlocked user key, kept so the session can be
    /// saved for a reload without the password.
    key_passphrases: Vec<(String, Zeroizing<Vec<u8>>)>,
    /// Whether every user key unlocked at sign-in.
    all_user_keys: bool,
    username: String,
    display_name: String,
    used: u64,
    quota: u64,
    totp: bool,
}

pub(super) fn decode(value: &str) -> Result<Vec<u8>> {
    BASE64.decode(value).map_err(|_| DATA)
}

impl Pending {
    pub async fn begin(
        username: &str,
        password: Zeroizing<String>,
        modulus_key: Option<&str>,
    ) -> Result<Self> {
        let username = username.trim();
        let info = json_request(
            "POST",
            "/auth/v4/info",
            Some(&json!({"Username": username})),
            None,
            None,
        )
        .await?;
        let trusted = modulus_key
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect::<Vec<_>>();
        let proofs = crypto::generate_proofs_trusting(
            info["Version"]
                .as_i64()
                .ok_or(DATA)?
                .try_into()
                .map_err(|_| DATA)?,
            password.as_bytes(),
            &decode(field(&info, "Salt")?)?,
            field(&info, "Modulus")?,
            &decode(field(&info, "ServerEphemeral")?)?,
            crypto::DEFAULT_BIT_LENGTH,
            &trusted,
        )
        .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;
        let auth = json_request(
            "POST",
            "/auth/v4",
            Some(&json!({
                "Username": username,
                "ClientEphemeral": BASE64.encode(proofs.client_ephemeral),
                "ClientProof": BASE64.encode(proofs.client_proof),
                "SRPSession": field(&info, "SRPSession")?,
            })),
            None,
            None,
        )
        .await
        .map_err(|error| {
            if error.code(8002) {
                Error::Message("Check your username and password and try again.")
            } else {
                error
            }
        })?;
        let proof = decode(field(&auth, "ServerProof")?)?;
        if !bool::from(proof.ct_eq(&proofs.expected_server_proof)) {
            return Err(Error::Message("The instance could not prove its identity."));
        }
        Ok(Self {
            session: Session::from_json(&auth)?,
            secret: KeySecret::Password(password),
            trusted_modulus: trusted,
            totp: auth["2FA"]["TOTP"].as_u64() == Some(1),
        })
    }

    pub async fn second_factor(self, code: &str) -> Result<Self> {
        if let Err(error) = self
            .session
            .locked(
                "POST",
                "/auth/v4/2fa",
                Some(&json!({"TwoFactorCode": code})),
            )
            .await
        {
            self.cancel().await;
            return Err(if error.status(422) || error.status(401) {
                Error::Message("The code was rejected. Start sign-in again.")
            } else {
                error
            });
        }
        Ok(self)
    }

    pub async fn cancel(self) {
        let _ = self.session.locked("DELETE", "/auth/v4", None).await;
    }

    pub async fn unlock(self) -> Result<Account> {
        let result = self.unlock_keys().await;
        match result {
            Ok((addresses, primary, user, (user_keys, key_passphrases), all_user_keys)) => {
                Ok(Account {
                    session: self.session,
                    trusted_modulus: self.trusted_modulus,
                    addresses,
                    primary,
                    user_keys,
                    key_passphrases,
                    all_user_keys,
                    totp: self.totp,
                    username: user["Name"].as_str().unwrap_or_default().into(),
                    display_name: user["DisplayName"].as_str().unwrap_or_default().into(),
                    used: user["UsedSpace"].as_u64().unwrap_or(0),
                    quota: user["MaxSpace"].as_u64().unwrap_or(0),
                })
            }
            Err(error) => {
                self.cancel().await;
                Err(error)
            }
        }
    }

    #[allow(clippy::type_complexity)]
    async fn unlock_keys(
        &self,
    ) -> Result<(
        Vec<Address>,
        usize,
        Value,
        (Vec<(String, PrivateKey)>, Vec<(String, Zeroizing<Vec<u8>>)>),
        bool,
    )> {
        let salts = match self.secret {
            KeySecret::Password(_) => {
                self.session
                    .locked("GET", "/core/v4/keys/salts", None)
                    .await?
            }
            KeySecret::Passphrases(_) => Value::Null,
        };
        let mut user = self.session.locked("GET", "/core/v4/users", None).await?["User"].take();
        let address_data = self
            .session
            .locked("GET", "/core/v4/addresses", None)
            .await?;
        let mut user_keys = Vec::new();
        let mut passphrases = Vec::new();
        let mut all_user_keys = true;
        for key in array(&user, "Keys")? {
            let id = field(key, "ID")?;
            let passphrase = match &self.secret {
                KeySecret::Password(password) => salts["KeySalts"]
                    .as_array()
                    .and_then(|list| list.iter().find(|salt| salt["ID"].as_str() == Some(id)))
                    .and_then(|salt| salt["KeySalt"].as_str())
                    .map(|salt| -> Result<_> {
                        Ok(crypto::derive_key_passphrase(
                            password.as_bytes(),
                            &decode(salt)?,
                        )?)
                    })
                    .transpose()?,
                KeySecret::Passphrases(known) => known
                    .iter()
                    .find(|(known, _)| known == id)
                    .map(|(_, passphrase)| passphrase.clone()),
            };
            if let Some(passphrase) = passphrase
                && let Ok(unlocked) =
                    PrivateKey::from_armored(field(key, "PrivateKey")?, &passphrase)
            {
                user_keys.push((id.to_owned(), unlocked));
                passphrases.push((id.to_owned(), passphrase));
                continue;
            }
            all_user_keys = false;
        }
        user["Keys"] = Value::Null;
        let mut addresses = Vec::new();
        let mut primary = None;
        let mut sorted = array(&address_data, "Addresses")?
            .iter()
            .collect::<Vec<_>>();
        sorted.sort_by_key(|address| address["Order"].as_u64().unwrap_or(0));
        for address in sorted {
            for key in array(address, "Keys")? {
                let token = field(key, "Token")?;
                let signature = field(key, "Signature")?;
                let unlocked = user_keys.iter().find_map(|(_, user_key)| {
                    let passphrase = Zeroizing::new(user_key.decrypt_armored_message(token).ok()?);
                    user_key
                        .verify_detached_signature(signature, &passphrase)
                        .ok()?;
                    PrivateKey::from_armored(key["PrivateKey"].as_str()?, &passphrase).ok()
                });
                if let Some(unlocked) = unlocked {
                    if primary.is_none()
                        && address["Status"].as_u64() == Some(1)
                        && key["Primary"].as_u64() == Some(1)
                    {
                        primary = Some(addresses.len());
                    }
                    addresses.push(Address {
                        id: field(address, "ID")?.into(),
                        key_id: field(key, "ID")?.into(),
                        email: field(address, "Email")?.into(),
                        key: unlocked,
                    });
                }
            }
        }
        Ok((
            addresses,
            primary.ok_or(Error::Message(
                "Could not unlock the account’s primary address key.",
            ))?,
            user,
            (user_keys, passphrases),
            all_user_keys,
        ))
    }
}

impl Account {
    /// What a reload needs to resume this session without the password:
    /// the session's refresh token and the user keys' passphrases. The
    /// worker encrypts it before it leaves the WebAssembly client.
    pub fn saved(&self) -> Zeroizing<String> {
        self.saved_as(&self.session.uid, self.session.refresh_token())
    }

    /// [`saved`](Self::saved) for another session of this account.
    fn saved_as(&self, uid: &str, refresh: &str) -> Zeroizing<String> {
        let keys: Vec<Value> = self
            .key_passphrases
            .iter()
            .map(|(id, passphrase)| json!([id, BASE64.encode(passphrase.as_slice())]))
            .collect();
        Zeroizing::new(
            json!({
                "uid": uid, "refresh": refresh,
                "modulus": self.trusted_modulus, "totp": self.totp, "keys": keys,
            })
            .to_string(),
        )
    }

    /// A session this browser keeps to sign in new tabs: forked from this
    /// one and never called with, so tabs that fork their own sessions from
    /// it never rotate each other's tokens. Saved like [`saved`](Self::saved).
    pub async fn keep(&self) -> Result<Zeroizing<String>> {
        let kept = Session::fork(&self.session.uid, self.session.refresh_token()).await?;
        Ok(self.saved_as(&kept.uid, kept.refresh_token()))
    }

    /// Ends a session saved by [`keep`](Self::keep).
    pub async fn forget(saved: &Value) -> Result<()> {
        let mut session = Session::resumed(
            field(saved, "uid")?.to_owned(),
            Zeroizing::new(field(saved, "refresh")?.to_owned()),
        );
        session.refresh().await?;
        session.call("DELETE", "/auth/v4", None).await?;
        Ok(())
    }

    /// Brings back a session saved by [`saved`](Self::saved), or with
    /// `fork`, a new session forked from one saved by [`keep`](Self::keep).
    pub async fn resume(saved: &Value, fork: bool) -> Result<Account> {
        let (uid, refresh) = (field(saved, "uid")?, field(saved, "refresh")?);
        let session = if fork {
            Session::fork(uid, refresh).await?
        } else {
            let mut session = Session::resumed(uid.to_owned(), Zeroizing::new(refresh.to_owned()));
            session.refresh().await?;
            session
        };
        let keys = array(saved, "keys")?
            .iter()
            .map(|pair| {
                Ok((
                    pair[0].as_str().ok_or(DATA)?.to_owned(),
                    Zeroizing::new(decode(pair[1].as_str().ok_or(DATA)?)?),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let pending = Pending {
            session,
            secret: KeySecret::Passphrases(keys),
            trusted_modulus: serde_json::from_value(saved["modulus"].clone())?,
            totp: saved["totp"].as_bool().unwrap_or(false),
        };
        // A failed resume must not end the session: another tab may hold it.
        let (addresses, primary, user, (user_keys, key_passphrases), all_user_keys) =
            pending.unlock_keys().await?;
        Ok(Account {
            session: pending.session,
            trusted_modulus: pending.trusted_modulus,
            addresses,
            primary,
            user_keys,
            key_passphrases,
            all_user_keys,
            totp: pending.totp,
            username: user["Name"].as_str().unwrap_or_default().into(),
            display_name: user["DisplayName"].as_str().unwrap_or_default().into(),
            used: user["UsedSpace"].as_u64().unwrap_or(0),
            quota: user["MaxSpace"].as_u64().unwrap_or(0),
        })
    }

    /// Writes signed by the primary address.
    pub fn writer(&mut self) -> super::transfer::Writer<'_> {
        super::transfer::Writer {
            session: &mut self.session,
            address: Some(&self.addresses[self.primary]),
        }
    }

    pub fn primary(&self) -> &Address {
        &self.addresses[self.primary]
    }

    pub async fn quota(&mut self) -> Result<()> {
        let response = self.session.call("GET", "/core/v4/users", None).await?;
        self.display_name = field(&response["User"], "DisplayName")?.to_owned();
        self.quota = response["User"]["MaxSpace"].as_u64().ok_or(DATA)?;
        self.used = response["User"]["UsedSpace"].as_u64().ok_or(DATA)?;
        Ok(())
    }

    pub async fn set_display_name(&mut self, name: &str) -> Result<()> {
        if name.chars().any(char::is_control) || name.trim().chars().count() > 80 {
            return Err(Error::Message(
                "Use up to 80 characters without control characters.",
            ));
        }
        let reply = self
            .session
            .call(
                "PUT",
                "/axion/v1/account/profile",
                Some(&json!({"DisplayName": name})),
            )
            .await?;
        self.display_name = field(&reply, "DisplayName")?.to_owned();
        Ok(())
    }

    /// Changes the account password: proves the current one again, then
    /// uploads every user key re-locked under the new one with its SRP
    /// verifier. Address keys open through tokens encrypted to the user key,
    /// so they stay as they are. Other sessions end; this one continues.
    pub async fn change_password(
        &mut self,
        current: &str,
        new: &str,
        code: Option<&str>,
    ) -> Result<()> {
        if new.chars().count() < 8 || new.len() > 1024 {
            return Err(Error::Message(
                "Choose a new password of at least 8 characters.",
            ));
        }
        if !self.all_user_keys {
            return Err(Error::Message(
                "Some account keys could not be unlocked, so the password cannot change here.",
            ));
        }
        self.unlock_password(current, code).await?;

        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|_| DATA)?;
        let passphrase = Zeroizing::new(crypto::derive_key_passphrase(new.as_bytes(), &salt)?);
        let keys = self
            .user_keys
            .iter()
            .map(|(id, key)| Ok(json!({"ID": id, "PrivateKey": key.armored_locked(&passphrase)?})))
            .collect::<Result<Vec<_>>>()?;
        let modulus = self.session.call("GET", "/auth/v4/modulus", None).await?;
        let verifier = crypto::generate_verifier_trusting(
            new.as_bytes(),
            field(&modulus, "Modulus")?,
            crypto::DEFAULT_BIT_LENGTH,
            &self.trusted_modulus,
        )
        .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;
        let body = json!({
            "KeySalt": BASE64.encode(salt),
            "UserKeys": keys,
            "Auth": {
                "Version": 4, "ModulusID": field(&modulus, "ModulusID")?,
                "Salt": verifier.salt, "Verifier": verifier.verifier,
            },
        });
        self.session
            .call("PUT", "/core/v4/keys/private", Some(&body))
            .await?;
        self.key_passphrases = self
            .user_keys
            .iter()
            .map(|(id, _)| (id.clone(), Zeroizing::new(passphrase.to_vec())))
            .collect();
        Ok(())
    }

    /// Proves the password again, with the authenticator code when the
    /// account has one, for the `password` scope that security changes
    /// need.
    async fn unlock_password(&mut self, current: &str, code: Option<&str>) -> Result<()> {
        if self.totp && code.is_none_or(str::is_empty) {
            return Err(Error::Message(
                "Enter the code from your authenticator app.",
            ));
        }
        let info = self
            .session
            .call(
                "POST",
                "/auth/v4/info",
                Some(&json!({"Username": self.username})),
            )
            .await?;
        let proofs = crypto::generate_proofs_trusting(
            info["Version"]
                .as_i64()
                .ok_or(DATA)?
                .try_into()
                .map_err(|_| DATA)?,
            current.as_bytes(),
            &decode(field(&info, "Salt")?)?,
            field(&info, "Modulus")?,
            &decode(field(&info, "ServerEphemeral")?)?,
            crypto::DEFAULT_BIT_LENGTH,
            &self.trusted_modulus,
        )
        .map_err(|_| Error::Message("Could not verify this instance’s sign-in parameters."))?;
        let mut unlock = json!({
            "ClientEphemeral": BASE64.encode(proofs.client_ephemeral),
            "ClientProof": BASE64.encode(proofs.client_proof),
            "SRPSession": field(&info, "SRPSession")?,
        });
        if self.totp {
            unlock["TwoFactorCode"] = code.unwrap_or_default().into();
        }
        let unlocked = self
            .session
            .call("PUT", "/core/v4/users/password", Some(&unlock))
            .await
            .map_err(|error| {
                if error.code(8002) || error.status(422) {
                    Error::Message("The current password or code is wrong.")
                } else {
                    error
                }
            })?;
        let proof = decode(field(&unlocked, "ServerProof")?)?;
        if !bool::from(proof.ct_eq(&proofs.expected_server_proof)) {
            return Err(Error::Message("The instance could not prove its identity."));
        }

        Ok(())
    }

    /// Starts setting up an authenticator app: proves the password and
    /// makes a secret, returned with its `otpauth://` URI and a QR code of
    /// it. Nothing changes until [`enable_totp`](Self::enable_totp).
    pub async fn begin_totp(&mut self, current: &str, issuer: &str) -> Result<Value> {
        if self.totp {
            return Err(Error::Message("An authenticator app is already set up."));
        }
        self.unlock_password(current, None).await?;
        let mut secret = [0u8; 20];
        getrandom::fill(&mut secret).map_err(|_| DATA)?;
        let secret = base32(&secret);
        let issuer = percent(issuer);
        let uri = format!(
            "otpauth://totp/{issuer}:{}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30",
            percent(&self.primary().email)
        );
        let code = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::M)
            .map_err(|_| DATA)?;
        let modules: String = code
            .to_colors()
            .iter()
            .map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' })
            .collect();
        Ok(json!({"secret": secret, "uri": uri, "size": code.width(), "modules": modules}))
    }

    /// Turns on the authenticator app once `code` shows it has `secret`.
    /// Returns the recovery codes.
    pub async fn enable_totp(&mut self, secret: &str, code: &str) -> Result<Value> {
        let reply = self
            .session
            .call(
                "POST",
                "/core/v4/settings/2fa/totp",
                Some(&json!({"TOTPSharedSecret": secret, "TOTPConfirmation": code.trim()})),
            )
            .await
            .map_err(|error| {
                if error.status(422) || error.status(400) {
                    Error::Message(
                        "That code does not match. Check the time on your device and try again.",
                    )
                } else if error.status(403) {
                    Error::Message("Enter your password again to continue.")
                } else {
                    error
                }
            })?;
        self.totp = true;
        Ok(json!({"codes": reply["TwoFactorRecoveryCodes"]}))
    }

    /// Turns the authenticator app off after proving the password and a
    /// code.
    pub async fn disable_totp(&mut self, current: &str, code: &str) -> Result<()> {
        self.unlock_password(current, Some(code)).await?;
        self.session
            .call("PUT", "/core/v4/settings/2fa/totp", Some(&json!({})))
            .await?;
        self.totp = false;
        Ok(())
    }

    /// Two-factor state and recovery codes left.
    pub async fn security(&mut self) -> Result<Value> {
        let reply = self.session.call("GET", "/core/v4/settings", None).await?;
        let two_factor = &reply["UserSettings"]["2FA"];
        self.totp = two_factor["Enabled"].as_u64().unwrap_or(0) & 1 == 1;
        Ok(json!({
            "totp": self.totp,
            "recoveryCodesLeft": two_factor["RecoveryCodesLeft"].as_u64().unwrap_or(0),
        }))
    }

    pub fn profile(&self) -> Value {
        json!({
            "username": self.username, "displayName": if self.display_name.is_empty() { &self.username } else { &self.display_name },
            "email": self.primary().email, "used": self.used, "quota": self.quota, "totp": self.totp,
        })
    }
}

/// RFC 4648 base32 without padding, as `otpauth://` URIs carry secrets.
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// Percent-encoding for an `otpauth://` label or parameter.
fn percent(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'@' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
