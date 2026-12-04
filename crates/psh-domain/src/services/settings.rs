//! Product settings the operator changes at runtime: the instance's name,
//! an announcement for every user, the default quota of new accounts, and
//! how long the trash keeps items. The configuration file gives the
//! defaults; a stored override wins while it is set.

use std::sync::Arc;
use std::time::Duration;

use crate::ports::SettingsStore;
use crate::{Error, Result};

const NAME: &str = "name";
const ANNOUNCEMENT: &str = "announcement";
const DEFAULT_QUOTA: &str = "default_quota";
const TRASH_RETENTION_DAYS: &str = "trash_retention_days";

/// Longest instance name.
pub const MAX_NAME: usize = 40;
/// Longest announcement.
pub const MAX_ANNOUNCEMENT: usize = 500;
/// Largest default quota: 1 PiB.
pub const MAX_QUOTA: i64 = 1 << 50;
/// Longest trash retention: ten years.
pub const MAX_RETENTION_DAYS: u32 = 3650;

/// What the configuration file says.
#[derive(Debug, Clone)]
pub struct SettingDefaults {
    pub name: String,
    pub default_quota: i64,
    /// `None`: the trash keeps items until the user deletes them.
    pub trash_retention: Option<Duration>,
}

/// Stored overrides. `None` falls back to the default; for the trash,
/// `Some(0)` means keep forever whatever the file says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingOverrides {
    pub name: Option<String>,
    pub announcement: Option<String>,
    pub default_quota: Option<i64>,
    pub trash_retention_days: Option<u32>,
}

/// The settings in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSettings {
    pub name: String,
    pub announcement: Option<String>,
    pub default_quota: i64,
    pub trash_retention: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct SettingsService {
    store: Arc<dyn SettingsStore>,
    defaults: Arc<SettingDefaults>,
}

impl SettingsService {
    pub fn new(store: Arc<dyn SettingsStore>, defaults: SettingDefaults) -> Self {
        Self {
            store,
            defaults: Arc::new(defaults),
        }
    }

    pub fn defaults(&self) -> &SettingDefaults {
        &self.defaults
    }

    /// The stored overrides. Values that no longer parse are ignored.
    pub async fn overrides(&self) -> Result<SettingOverrides> {
        let mut overrides = SettingOverrides::default();
        for (key, value) in self.store.settings().await? {
            match key.as_str() {
                NAME => overrides.name = Some(value),
                ANNOUNCEMENT => overrides.announcement = Some(value),
                DEFAULT_QUOTA => overrides.default_quota = value.parse().ok(),
                TRASH_RETENTION_DAYS => overrides.trash_retention_days = value.parse().ok(),
                _ => {}
            }
        }
        Ok(overrides)
    }

    pub async fn effective(&self) -> Result<EffectiveSettings> {
        let overrides = self.overrides().await?;
        Ok(EffectiveSettings {
            name: overrides.name.unwrap_or_else(|| self.defaults.name.clone()),
            announcement: overrides.announcement,
            default_quota: overrides
                .default_quota
                .unwrap_or(self.defaults.default_quota),
            trash_retention: match overrides.trash_retention_days {
                Some(0) => None,
                Some(days) => Some(Duration::from_secs(u64::from(days) * 24 * 60 * 60)),
                None => self.defaults.trash_retention,
            },
        })
    }

    /// Replace every override at once. Blank text clears it.
    pub async fn replace(&self, overrides: SettingOverrides) -> Result<EffectiveSettings> {
        let overrides = validate(overrides)?;
        self.store
            .put_settings(&[
                (NAME.into(), overrides.name),
                (ANNOUNCEMENT.into(), overrides.announcement),
                (
                    DEFAULT_QUOTA.into(),
                    overrides.default_quota.map(|q| q.to_string()),
                ),
                (
                    TRASH_RETENTION_DAYS.into(),
                    overrides.trash_retention_days.map(|d| d.to_string()),
                ),
            ])
            .await?;
        self.effective().await
    }
}

fn validate(overrides: SettingOverrides) -> Result<SettingOverrides> {
    let text = |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let name = text(overrides.name);
    if let Some(name) = &name
        && (name.chars().count() > MAX_NAME || name.chars().any(char::is_control))
    {
        return Err(Error::invalid(format!(
            "The name must be at most {MAX_NAME} characters on one line."
        )));
    }
    let announcement = text(overrides.announcement);
    if let Some(text) = &announcement
        && (text.chars().count() > MAX_ANNOUNCEMENT
            || text.chars().any(|c| c.is_control() && c != '\n'))
    {
        return Err(Error::invalid(format!(
            "The announcement must be at most {MAX_ANNOUNCEMENT} characters."
        )));
    }
    if let Some(quota) = overrides.default_quota
        && !(1..=MAX_QUOTA).contains(&quota)
    {
        return Err(Error::invalid(
            "The default quota must be between 1 byte and 1 PiB.",
        ));
    }
    if let Some(days) = overrides.trash_retention_days
        && days > MAX_RETENTION_DAYS
    {
        return Err(Error::invalid(format!(
            "Trash retention must be at most {MAX_RETENTION_DAYS} days."
        )));
    }
    Ok(SettingOverrides {
        name,
        announcement,
        ..overrides
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MemoryStore;

    fn service() -> SettingsService {
        SettingsService::new(
            Arc::new(MemoryStore::default()),
            SettingDefaults {
                name: "Axion".into(),
                default_quota: 100,
                trash_retention: Some(Duration::from_secs(86_400)),
            },
        )
    }

    #[tokio::test]
    async fn overrides_win_until_cleared() {
        let settings = service();
        let initial = settings.effective().await.unwrap();
        assert_eq!(initial.name, "Axion");
        assert_eq!(initial.default_quota, 100);
        assert_eq!(initial.trash_retention, Some(Duration::from_secs(86_400)));

        let changed = settings
            .replace(SettingOverrides {
                name: Some("  Family drive ".into()),
                announcement: Some("Back up your phones.".into()),
                default_quota: Some(5),
                trash_retention_days: Some(0),
            })
            .await
            .unwrap();
        assert_eq!(changed.name, "Family drive");
        assert_eq!(
            changed.announcement.as_deref(),
            Some("Back up your phones.")
        );
        assert_eq!(changed.default_quota, 5);
        assert_eq!(changed.trash_retention, None, "0 keeps items forever");

        let cleared = settings
            .replace(SettingOverrides {
                name: Some("   ".into()),
                trash_retention_days: Some(30),
                ..SettingOverrides::default()
            })
            .await
            .unwrap();
        assert_eq!(cleared.name, "Axion");
        assert_eq!(cleared.announcement, None);
        assert_eq!(cleared.default_quota, 100);
        assert_eq!(
            cleared.trash_retention,
            Some(Duration::from_secs(30 * 86_400))
        );
    }

    #[tokio::test]
    async fn bad_values_are_refused_and_change_nothing() {
        let settings = service();
        for bad in [
            SettingOverrides {
                name: Some("x".repeat(MAX_NAME + 1)),
                ..SettingOverrides::default()
            },
            SettingOverrides {
                name: Some("two\nlines".into()),
                ..SettingOverrides::default()
            },
            SettingOverrides {
                default_quota: Some(0),
                ..SettingOverrides::default()
            },
            SettingOverrides {
                trash_retention_days: Some(MAX_RETENTION_DAYS + 1),
                ..SettingOverrides::default()
            },
        ] {
            assert!(matches!(
                settings.replace(bad).await,
                Err(Error::InvalidValue(_))
            ));
        }
        assert_eq!(
            settings.overrides().await.unwrap(),
            SettingOverrides::default()
        );
    }
}
