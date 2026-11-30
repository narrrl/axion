//! Response codes. Values match `ResponseCode` in proton-sdk-rs
//! (`crates/proton-sdk/src/api.rs`) and the upstream SDKs.

use serde::Serialize;

/// The `Code` field of a response envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Code(pub u32);

impl Code {
    pub const UNAUTHORIZED: Self = Self(401);
    pub const FORBIDDEN: Self = Self(403);
    pub const NOT_FOUND: Self = Self(404);
    pub const TOO_MANY_REQUESTS: Self = Self(429);
    pub const INTERNAL: Self = Self(500);
    pub const SERVICE_UNAVAILABLE: Self = Self(503);

    pub const SUCCESS: Self = Self(1000);
    pub const MULTIPLE_RESPONSES: Self = Self(1001);
    pub const INVALID_REQUIREMENTS: Self = Self(2000);
    pub const INVALID_VALUE: Self = Self(2001);
    /// Upstream `delete_drive-shares-{shareID}`: the share still has
    /// members, invitations or URLs.
    pub const SHARE_NOT_EMPTY: Self = Self(2005);
    pub const NOT_ENOUGH_PERMISSIONS: Self = Self(2011);
    pub const ALREADY_EXISTS: Self = Self(2500);
    pub const DOES_NOT_EXIST: Self = Self(2501);
    pub const INCOMPATIBLE_STATE: Self = Self(2511);
    pub const INVALID_APP: Self = Self(5002);
    pub const INCORRECT_LOGIN_CREDENTIALS: Self = Self(8002);
    pub const INSUFFICIENT_SCOPE: Self = Self(9101);
    pub const ACCOUNT_DISABLED: Self = Self(10_003);
    pub const INVALID_REFRESH_TOKEN: Self = Self(10_013);
    pub const INSUFFICIENT_QUOTA: Self = Self(200_001);
    /// An album delete refused because photos live only in the album.
    pub const ALBUM_CONTAINS_PHOTOS_NOT_IN_TIMELINE: Self = Self(200_302);
}
