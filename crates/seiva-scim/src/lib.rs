//! SCIM 2.0 provisioning for Delonix Seiva (ADR 0039).
//!
//! An identity provider (Entra ID, Okta, Google Workspace) pushes users and
//! groups at a service and expects the push to **converge**: the same resource
//! sent twice must land once, and a resource sent again after a change must
//! update rather than duplicate. This crate is that convergence, without a
//! transport and without a data layer.
//!
//! # No mapping table
//!
//! The internal [`Id`] is **derived** from the provider's `externalId` with
//! [`seiva_core::ports::external_id`], the same deterministic FNV-1a the seed loader
//! uses. There is therefore no `scim_external_ids` table to keep in step, no row
//! to lose, and no divergence between pods: the same `externalId` derives the
//! same id everywhere, forever.
//!
//! ```
//! use seiva_scim::{ScimUser, user_id};
//!
//! let a = user_id("alice@acme.example");
//! let b = user_id("alice@acme.example");
//! assert_eq!(a, b, "the derivation is the mapping table");
//! assert_ne!(a, user_id("bob@acme.example"));
//!
//! let user = ScimUser::new("alice@acme.example", "alice@acme.example");
//! assert_eq!(user.id(), a, "the id is computed, never stored or sent");
//! assert!(user.active, "SCIM users arrive active unless the IdP says otherwise");
//! ```
//!
//! # What this slice does not do
//!
//! The `/Users` and `/Groups` endpoints have landed, behind the `http` feature,
//! and with them the SCIM `filter` query (`eq` over an allowlisted attribute),
//! `startIndex` / `count` pagination and `PATCH` (RFC 7644): see
//! `http::users_router` and `http::groups_router`. Written as plain text and not
//! as intra-doc links on purpose: the module is behind the `http` feature, and a
//! link into it dangles — with `-D warnings`, red — whenever the docs are built
//! without that feature.
//!
//! `/Bulk` is still a later slice, and so are the persistent [`DirectorySink`]
//! adapter and the `AdminResource` registration. The ADR's implementation status
//! says which is which.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use serde::{Deserialize, Serialize};

pub use seiva_core::ports::Id;

pub mod patch;
pub mod query;
mod sink;
mod sync;

#[cfg(feature = "http")]
pub mod http;

#[cfg(feature = "testing")]
pub mod testing;

pub use patch::{
    Applied, PatchError, PatchOp, PatchOperation, PatchPath, PatchSyncError, PatchVerb,
};
pub use query::{
    paginate, ListQuery, ListResponse, QueryError, ResourceKind, ScimFilter, DEFAULT_PAGE_SIZE,
    MAX_PAGE_SIZE,
};
pub use sink::{DirectorySink, SyncOutcome};
pub use sync::{ProvisionError, Provisioner};

/// The SCIM 2.0 schema URN of a user resource.
pub const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";

/// The SCIM 2.0 schema URN of a group resource.
pub const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";

/// The derivation scope for a user's id. Separate from [`GROUP_SCOPE`] so a user
/// and a group that share an `externalId` never derive the same id.
pub const USER_SCOPE: &str = "scim.user";

/// The derivation scope for a group's id.
pub const GROUP_SCOPE: &str = "scim.group";

/// The internal id a user's `externalId` derives to.
#[must_use]
pub fn user_id(external_id: &str) -> Id {
    seiva_core::ports::external_id(USER_SCOPE, external_id)
}

/// The internal id a group's `externalId` derives to.
#[must_use]
pub fn group_id(external_id: &str) -> Id {
    seiva_core::ports::external_id(GROUP_SCOPE, external_id)
}

/// Renders an [`Id`] as the lowercase-hex string SCIM carries over the wire.
#[must_use]
pub fn id_to_string(id: Id) -> String {
    let mut s = String::with_capacity(32);
    for b in id.0 {
        s.push(char::from_digit(u32::from(b >> 4), 16).expect("nibble is a hex digit"));
        s.push(char::from_digit(u32::from(b & 0x0f), 16).expect("nibble is a hex digit"));
    }
    s
}

/// Reads back the [`Id`] [`id_to_string`] wrote, or `None` if the text is not one.
///
/// The exact inverse, and only that: thirty-two lowercase hex digits. A SCIM `id`
/// arrives in a URL path, so a transport has to turn it back into an `Id` before
/// it can ask the directory anything — and must not *guess*. Upper-case hex, a
/// `urn:` prefix, a UUID with dashes and a truncated id are all refused rather
/// than coerced, because each would resolve to a different row or to none while
/// looking like the caller's own id in the log.
///
/// This is not the reverse of the `externalId` derivation, which does not run
/// backwards and which ADR 0039 records as an open question. It only undoes the
/// hex rendering.
#[must_use]
pub fn id_from_string(text: &str) -> Option<Id> {
    if text.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    let raw = text.as_bytes();
    for (i, byte) in bytes.iter_mut().enumerate() {
        let hi = nibble(raw[i * 2])?;
        let lo = nibble(raw[i * 2 + 1])?;
        *byte = (hi << 4) | lo;
    }
    Some(Id(bytes))
}

/// One lowercase hex digit, or `None`. Upper case is refused: `id_to_string`
/// never writes it, so accepting it would mean two spellings of one id.
fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// The SCIM `meta` envelope: what kind of resource this is and where it lives.
///
/// `version` is the resource's ETag, which an identity provider may send back as
/// `If-Match`; it changes whenever the resource does, so a sink that reports
/// [`SyncOutcome::Unchanged`] leaves it alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimMeta {
    /// `"User"` or `"Group"`.
    #[serde(rename = "resourceType")]
    pub resource_type: String,
    /// The resource's ETag, if the sink keeps one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A user's name, as SCIM breaks it up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimName {
    /// The display form the provider sent.
    #[serde(default, rename = "formatted", skip_serializing_if = "Option::is_none")]
    pub formatted: Option<String>,
    /// Family name.
    #[serde(
        default,
        rename = "familyName",
        skip_serializing_if = "Option::is_none"
    )]
    pub family_name: Option<String>,
    /// Given name.
    #[serde(default, rename = "givenName", skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
}

/// One of a user's email addresses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimEmail {
    /// The address.
    pub value: String,
    /// `"work"`, `"home"`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    /// Whether the provider marks this as the primary address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

/// A SCIM user resource.
///
/// `id` is **derived**, never supplied by the provider: see [`user_id`].
/// `external_id` is the provider's own key and the only thing the derivation
/// reads, so two providers pushing the same `externalId` collide on purpose —
/// one directory, one identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimUser {
    /// The SCIM schema URNs this resource claims.
    pub schemas: Vec<String>,
    /// The identity provider's own key for this user.
    #[serde(rename = "externalId")]
    pub external_id: String,
    /// The SCIM `userName`: the login the provider asserts.
    #[serde(rename = "userName")]
    pub user_name: String,
    /// The user's name, broken up.
    #[serde(default, skip_serializing_if = "is_default_name")]
    pub name: ScimName,
    /// A human-readable display name.
    #[serde(
        default,
        rename = "displayName",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<String>,
    /// The user's email addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<ScimEmail>,
    /// Whether the account is active. De-provisioning sets this to `false`
    /// instead of deleting the row, so the audit trail survives (ADR 0039).
    pub active: bool,
    /// The tenant the resource is scoped to, set by the caller from the
    /// provisioning token — never read from the request body.
    #[serde(skip)]
    pub tenant: Option<String>,
    /// Attributes the product declares beyond the core schema (a seat, a branch,
    /// a role claim). Carried through untouched: this crate does not interpret
    /// them, the [`DirectorySink`] does.
    ///
    /// **Flattened**, because that is where SCIM puts them. RFC 7643 §3 gives an
    /// extension its own schema URN and a provider sends it as a *top-level*
    /// member keyed on that URN —
    /// `"urn:ietf:params:scim:schemas:extension:enterprise:2.0:User": {…}` beside
    /// `userName`, not nested under a key called `extensions`, which no provider
    /// sends because SCIM does not define it. Until 2026-12-19 this field was not
    /// flattened, so every extension a provider pushed was **silently dropped**:
    /// Entra ID's `department` and `employeeNumber` arrived, matched no field,
    /// and serde discarded them without a word, and the [`DirectorySink`] this
    /// documentation says "decides what its product does with them" never saw
    /// them at all.
    ///
    /// Only a member whose key is a **schema URN** is collected; every other
    /// top-level member is dropped, exactly as an unrecognised member was dropped
    /// before. Flattening alone would take them all, and that is not a lenient
    /// reading of SCIM — it is a hole. `tenant` is the one that proves it:
    /// [`ScimUser::tenant`] is `#[serde(skip)]` precisely so a body cannot name
    /// its own tenant (ADR 0019), and a bare flatten would put the body's
    /// `"tenant": "other"` straight back into the resource, echo it in the
    /// response, and hand it to the [`DirectorySink`] as an extension called
    /// `tenant` for an adapter to map onto a column. A member keyed on a URN
    /// cannot collide with a core attribute, which is exactly why RFC 7643 keys
    /// extensions that way.
    ///
    /// Dropped and not refused, because ADR 0019's property is that a body
    /// naming its tenant is *structurally ignored* — there is nothing for a
    /// handler to compare and therefore nothing to get wrong — and a `400` would
    /// replace that with a rule somebody has to keep. A misspelled core
    /// attribute is therefore still ignored rather than reported; turning it into
    /// a `400` that names the attribute is a tightening the owner can ask for,
    /// and it costs the structural refusal above.
    #[serde(default, flatten, deserialize_with = "extensions_from_wire")]
    pub extensions: serde_json::Map<String, serde_json::Value>,
    /// The SCIM envelope.
    ///
    /// Server-assigned and read-only (RFC 7644 §3.1), so a provider does not send
    /// it: an absent `meta` deserialises to this resource's own kind rather than
    /// failing. Microsoft Entra's `POST /Users` body carries no `meta` at all.
    #[serde(default = "user_meta")]
    pub meta: ScimMeta,
}

/// Collects the flattened top-level members a `User` carried, keeping only those
/// keyed on a schema URN.
///
/// See [`ScimUser::extensions`] for why the filter is not a strictness
/// preference: without it, `tenant` and every other core attribute name becomes a
/// writable extension, and ADR 0019's structural refusal stops being structural.
fn extensions_from_wire<'de, D>(
    deserializer: D,
) -> Result<serde_json::Map<String, serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut members = serde_json::Map::deserialize(deserializer)?;
    members.retain(|key, _| key.starts_with("urn:"));
    Ok(members)
}

/// The `meta` a `User` carries when the wire did not.
fn user_meta() -> ScimMeta {
    ScimMeta {
        resource_type: "User".to_owned(),
        version: None,
    }
}

/// The `meta` a `Group` carries when the wire did not.
fn group_meta() -> ScimMeta {
    ScimMeta {
        resource_type: "Group".to_owned(),
        version: None,
    }
}

fn is_default_name(name: &ScimName) -> bool {
    name == &ScimName::default()
}

impl ScimUser {
    /// The internal id this resource derives to.
    ///
    /// Computed from `external_id` every time rather than stored, so a resource
    /// deserialized from the wire can never carry a stale or forged id: there is
    /// no field for a provider to set.
    #[must_use]
    pub fn id(&self) -> Id {
        user_id(&self.external_id)
    }

    /// A user resource for the provider's key.
    #[must_use]
    pub fn new(external_id: &str, user_name: &str) -> Self {
        Self {
            schemas: vec![USER_SCHEMA.to_owned()],
            external_id: external_id.to_owned(),
            user_name: user_name.to_owned(),
            name: ScimName::default(),
            display_name: None,
            emails: Vec::new(),
            active: true,
            tenant: None,
            extensions: serde_json::Map::new(),
            meta: ScimMeta {
                resource_type: "User".to_owned(),
                version: None,
            },
        }
    }

    /// Scope the resource to a tenant.
    #[must_use]
    pub fn in_tenant(mut self, tenant: &str) -> Self {
        self.tenant = Some(tenant.to_owned());
        self
    }

    /// The primary email, or the first one if none is marked primary.
    #[must_use]
    pub fn primary_email(&self) -> Option<&str> {
        self.emails
            .iter()
            .find(|e| e.primary)
            .or_else(|| self.emails.first())
            .map(|e| e.value.as_str())
    }
}

/// A member of a [`ScimGroup`]: a user, named by the provider's key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimMember {
    /// The member's `externalId` as the provider sent it.
    #[serde(rename = "externalId")]
    pub external_id: String,
}

impl ScimMember {
    /// A member named by the provider's key.
    #[must_use]
    pub fn user(external_id: &str) -> Self {
        Self {
            external_id: external_id.to_owned(),
        }
    }

    /// The internal id this member derives to.
    #[must_use]
    pub fn id(&self) -> Id {
        user_id(&self.external_id)
    }
}

/// A SCIM group resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScimGroup {
    /// The SCIM schema URNs this resource claims.
    pub schemas: Vec<String>,
    /// The identity provider's own key for this group.
    #[serde(rename = "externalId")]
    pub external_id: String,
    /// A human-readable display name.
    #[serde(rename = "displayName")]
    pub display_name: String,
    /// The group's members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<ScimMember>,
    /// The tenant the resource is scoped to.
    #[serde(skip)]
    pub tenant: Option<String>,
    /// The SCIM envelope.
    #[serde(default = "group_meta")]
    pub meta: ScimMeta,
}

impl ScimGroup {
    /// The internal id this resource derives to. Computed, never stored — see
    /// [`ScimUser::id`].
    #[must_use]
    pub fn id(&self) -> Id {
        group_id(&self.external_id)
    }

    /// A group resource for the provider's key.
    #[must_use]
    pub fn new(external_id: &str, display_name: &str) -> Self {
        Self {
            schemas: vec![GROUP_SCHEMA.to_owned()],
            external_id: external_id.to_owned(),
            display_name: display_name.to_owned(),
            members: Vec::new(),
            tenant: None,
            meta: ScimMeta {
                resource_type: "Group".to_owned(),
                version: None,
            },
        }
    }

    /// Scope the resource to a tenant.
    #[must_use]
    pub fn in_tenant(mut self, tenant: &str) -> Self {
        self.tenant = Some(tenant.to_owned());
        self
    }

    /// Add a member by the provider's `externalId`.
    #[must_use]
    pub fn with_member(mut self, external_id: &str) -> Self {
        self.members.push(ScimMember::user(external_id));
        self
    }
}
