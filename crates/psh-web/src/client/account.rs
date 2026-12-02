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
    password: Zeroizing<String>,
    trusted_modulus: Vec<String>,
    pub totp: bool,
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
            password,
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
            Ok((addresses, primary, user)) => Ok(Account {
                session: self.session,
                trusted_modulus: self.trusted_modulus,
                addresses,
                primary,
                totp: self.totp,
                username: user["Name"].as_str().unwrap_or_default().into(),
                display_name: user["DisplayName"].as_str().unwrap_or_default().into(),
                used: user["UsedSpace"].as_u64().unwrap_or(0),
                quota: user["MaxSpace"].as_u64().unwrap_or(0),
            }),
            Err(error) => {
                self.cancel().await;
                Err(error)
            }
        }
    }

    async fn unlock_keys(&self) -> Result<(Vec<Address>, usize, Value)> {
        let salts = self
            .session
            .locked("GET", "/core/v4/keys/salts", None)
            .await?;
        let mut user = self.session.locked("GET", "/core/v4/users", None).await?["User"].take();
        let address_data = self
            .session
            .locked("GET", "/core/v4/addresses", None)
            .await?;
        let mut user_keys = Vec::new();
        for key in array(&user, "Keys")? {
            let id = field(key, "ID")?;
            if let Some(salt) = array(&salts, "KeySalts")?
                .iter()
                .find(|salt| salt["ID"].as_str() == Some(id))
                .and_then(|salt| salt["KeySalt"].as_str())
            {
                let passphrase = Zeroizing::new(crypto::derive_key_passphrase(
                    self.password.as_bytes(),
                    &decode(salt)?,
                )?);
                if let Ok(unlocked) =
                    PrivateKey::from_armored(field(key, "PrivateKey")?, &passphrase)
                {
                    user_keys.push(unlocked);
                }
            }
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
                let unlocked = user_keys.iter().find_map(|user_key| {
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
        ))
    }
}

impl Account {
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
                "/x/v1/account/profile",
                Some(&json!({"DisplayName": name})),
            )
            .await?;
        self.display_name = field(&reply, "DisplayName")?.to_owned();
        Ok(())
    }

    pub fn profile(&self) -> Value {
        json!({
            "username": self.username, "displayName": if self.display_name.is_empty() { &self.username } else { &self.display_name },
            "email": self.primary().email, "used": self.used, "quota": self.quota, "totp": self.totp,
        })
    }
}
