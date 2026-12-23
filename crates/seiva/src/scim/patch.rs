//! RFC 7644 §3.5.2 `PATCH`: the operation identity providers lean on hardest.
//!
//! An identity provider does not re-`PUT` a whole user when somebody's surname
//! changes, and it certainly does not re-`PUT` a group of forty thousand when one
//! person joins. It sends a `PatchOp`. Entra ID sends one for every group
//! membership change there is; Okta deactivates a user with
//! `replace /active = false` and nothing else.
//!
//! # What this module refuses to get wrong
//!
//! **An operation it does not understand is refused, never ignored.** A SCIM
//! server that answers `200` and applies nothing leaves the provider believing
//! the directory matches, and the drift is invisible on both sides until somebody
//! audits by hand. Every unsupported path, every malformed filter and every
//! operation on an immutable attribute comes back as an error carrying a SCIM
//! `scimType`, ready for the transport slice to render.
//!
//! **`id` and `externalId` cannot be patched.** The internal [`crate::scim::Id`] is
//! *derived*
//! from `externalId` (ADR 0039 has no mapping table), so accepting a patch of
//! `externalId` would silently re-key the resource: the old row would stay behind
//! under the old derivation, orphaned, and the provider would never learn of it.
//!
//! **Converging twice changes nothing twice.** `add` of a member who is already
//! in the group, `replace` of a value that is already the value, and `remove` of
//! a member who is not there all report [`Applied::Unchanged`]. A provider's
//! hourly re-push therefore does not write, does not bump an ETag and does not
//! wake a webhook.
//!
//! # What it does not do
//!
//! There is no transport, so there is no `If-Match`:
//! [`apply_to_user`](PatchOp::apply_to_user) works on a resource the caller read
//! a moment ago, and two patches racing on one resource can lose an update. RFC 7644 §3.14's ETag precondition is the
//! slice that closes it, and it needs the endpoint first.
//!
//! The path grammar is the subset providers actually send — an attribute, a
//! sub-attribute, and a `[attr eq "value"]` filter on a multi-valued attribute.
//! The full filter grammar (`and`, `or`, `pr`, `co`, nested paths) is refused
//! rather than half-implemented, because a filter that is parsed loosely and
//! matched wrongly deletes the wrong member.

use serde::{Deserialize, Serialize};

use crate::scim::{id_to_string, ScimEmail, ScimGroup, ScimMember, ScimUser};

/// The SCIM schema URN of a `PatchOp` request body.
pub const PATCH_OP_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

/// Which of RFC 7644's three operations this is.
///
/// Serialized lowercase, as the RFC spells it, but **deserialized
/// case-insensitively**: Microsoft's SCIM client sends `"Add"` and `"Replace"`
/// with a capital letter, and a server that refuses those refuses every group
/// membership change Entra ID makes. Being strict here buys nothing — there are
/// exactly three operations and no ambiguity about which one `"Add"` means.
///
/// `#[non_exhaustive]`: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum PatchVerb {
    /// Add a value, or append to a multi-valued attribute.
    Add,
    /// Overwrite a value.
    Replace,
    /// Take a value away. RFC 7644 requires a `path`.
    Remove,
}

impl<'de> Deserialize<'de> for PatchVerb {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        match raw.to_ascii_lowercase().as_str() {
            "add" => Ok(PatchVerb::Add),
            "replace" => Ok(PatchVerb::Replace),
            "remove" => Ok(PatchVerb::Remove),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["add", "replace", "remove"],
            )),
        }
    }
}

impl PatchVerb {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            PatchVerb::Add => "add",
            PatchVerb::Replace => "replace",
            PatchVerb::Remove => "remove",
        }
    }
}

/// One operation of a `PatchOp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchOperation {
    /// `add`, `replace` or `remove`.
    pub op: PatchVerb,
    /// The attribute the operation targets. Optional for `add` and `replace`,
    /// which may then carry a whole-resource object; **required** for `remove`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The value, if the operation carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

impl PatchOperation {
    /// An operation on `path`, carrying `value`.
    #[must_use]
    pub fn new(op: PatchVerb, path: &str, value: serde_json::Value) -> Self {
        Self {
            op,
            path: Some(path.to_owned()),
            value: Some(value),
        }
    }

    /// A `remove` of everything at `path`.
    #[must_use]
    pub fn remove(path: &str) -> Self {
        Self {
            op: PatchVerb::Remove,
            path: Some(path.to_owned()),
            value: None,
        }
    }
}

/// An RFC 7644 `PatchOp` request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchOp {
    /// Must contain [`PATCH_OP_SCHEMA`].
    pub schemas: Vec<String>,
    /// The operations, applied in order.
    #[serde(rename = "Operations")]
    pub operations: Vec<PatchOperation>,
}

impl PatchOp {
    /// A body carrying `operations`.
    #[must_use]
    pub fn new(operations: Vec<PatchOperation>) -> Self {
        Self {
            schemas: vec![PATCH_OP_SCHEMA.to_owned()],
            operations,
        }
    }
}

/// Whether applying a patch moved anything.
///
/// A provider re-sends the same change on every sync cycle. Reporting
/// [`Unchanged`](Self::Unchanged) honestly is what keeps a converged re-push from
/// writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// The resource now differs from what it was.
    Changed,
    /// Every operation was a no-op.
    Unchanged,
}

impl Applied {
    /// Whether the resource moved.
    #[must_use]
    pub fn changed(self) -> bool {
        matches!(self, Applied::Changed)
    }

    fn merge(self, other: Applied) -> Applied {
        if self.changed() || other.changed() {
            Applied::Changed
        } else {
            Applied::Unchanged
        }
    }
}

/// Why a patch was refused.
///
/// Every variant maps to a SCIM `scimType` and an HTTP status, so the transport
/// slice renders the error without deciding anything.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatchError {
    /// `schemas` does not carry [`PATCH_OP_SCHEMA`].
    WrongSchema(String),
    /// The body carried no operations. RFC 7644 requires at least one.
    NoOperations,
    /// A `remove` with no `path`.
    MissingPath,
    /// A `path` this implementation does not support, or cannot parse.
    InvalidPath(String),
    /// An operation on `id` or `externalId`, which are immutable here because the
    /// internal id is derived from `externalId`.
    ImmutableAttribute(String),
    /// A `value` of the wrong shape for the attribute — a string where a boolean
    /// belongs, an object where an array belongs.
    InvalidValue {
        /// The attribute the value was for.
        path: String,
        /// What was expected.
        expected: &'static str,
    },
    /// `add` or `replace` with no `value` at all.
    MissingValue(String),
    /// A member named only by its SCIM `id`, which this module cannot turn back
    /// into an `externalId`: the derivation is one-way and ADR 0039 keeps no
    /// mapping table. Removal by SCIM `id` does work — matching runs the
    /// derivation forward over the members the group already holds — but adding
    /// does not, and ADR 0039's implementation status records the open decision.
    UnresolvableMember(String),
}

impl PatchError {
    /// The SCIM `scimType` (RFC 7644 §3.12).
    #[must_use]
    pub fn scim_type(&self) -> &'static str {
        match self {
            PatchError::WrongSchema(_) | PatchError::NoOperations => "invalidSyntax",
            PatchError::MissingPath | PatchError::InvalidPath(_) => "invalidPath",
            PatchError::ImmutableAttribute(_) => "mutability",
            PatchError::InvalidValue { .. }
            | PatchError::MissingValue(_)
            | PatchError::UnresolvableMember(_) => "invalidValue",
        }
    }

    /// The HTTP status the transport slice should answer with.
    ///
    /// Always `400`: every refusal in this enum is the provider's to correct,
    /// and RFC 7644 §3.12 puts *which* mistake it made in `scimType` rather than
    /// in the status line. A method rather than a constant because the transport
    /// slice should ask the error, not hard-code the number.
    #[must_use]
    pub fn status(&self) -> u16 {
        400
    }
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchError::WrongSchema(got) => {
                write!(f, "a PatchOp must declare {PATCH_OP_SCHEMA}, not {got:?}")
            }
            PatchError::NoOperations => f.write_str("a PatchOp carried no operations"),
            PatchError::MissingPath => {
                f.write_str("a remove operation must name a path (RFC 7644 §3.5.2)")
            }
            PatchError::InvalidPath(path) => {
                write!(f, "unsupported or malformed path {path:?}")
            }
            PatchError::ImmutableAttribute(attr) => {
                write!(f, "{attr} is immutable: the internal id is derived from it")
            }
            PatchError::InvalidValue { path, expected } => {
                write!(f, "the value for {path:?} must be {expected}")
            }
            PatchError::MissingValue(path) => {
                write!(f, "the operation on {path:?} carried no value")
            }
            PatchError::UnresolvableMember(id) => write!(
                f,
                "member {id:?} is named only by its SCIM id, which cannot be \
                 turned back into an externalId"
            ),
        }
    }
}

impl std::error::Error for PatchError {}

/// The outcome of applying a patch.
pub type PatchResult<T> = Result<T, PatchError>;

/// A parsed `path`: an attribute, an optional sub-attribute, and an optional
/// `[attr eq "value"]` filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchPath {
    attribute: String,
    filter: Option<(String, String)>,
    sub_attribute: Option<String>,
}

impl PatchPath {
    /// The attribute name, lowercased: SCIM attribute names are
    /// case-insensitive, and providers disagree about `userName` versus
    /// `username`.
    #[must_use]
    pub fn attribute(&self) -> &str {
        &self.attribute
    }

    /// The sub-attribute, lowercased, if the path named one.
    #[must_use]
    pub fn sub_attribute(&self) -> Option<&str> {
        self.sub_attribute.as_deref()
    }

    /// The `[attr eq "value"]` filter, if the path carried one. The attribute is
    /// lowercased; the value is **not**, because an `externalId` is the
    /// provider's own key and case matters in it.
    #[must_use]
    pub fn filter(&self) -> Option<(&str, &str)> {
        self.filter
            .as_ref()
            .map(|(attr, value)| (attr.as_str(), value.as_str()))
    }

    /// Parses an RFC 7644 attribute path.
    ///
    /// Accepts `attr`, `attr.sub`, `attr[sub eq "value"]` and
    /// `attr[sub eq "value"].sub2`. Anything else is
    /// [`PatchError::InvalidPath`] — including every other filter operator,
    /// because a filter matched loosely removes the wrong member.
    ///
    /// # Errors
    ///
    /// [`PatchError::InvalidPath`] for a path outside that grammar, and
    /// [`PatchError::ImmutableAttribute`] for `id` or `externalId`.
    pub fn parse(path: &str) -> PatchResult<Self> {
        let raw = path.trim();
        if raw.is_empty() {
            return Err(PatchError::InvalidPath(path.to_owned()));
        }
        let invalid = || PatchError::InvalidPath(path.to_owned());

        let (head, tail) = match raw.find('[') {
            None => (raw, None),
            Some(open) => {
                let close = raw.find(']').ok_or_else(invalid)?;
                if close < open {
                    return Err(invalid());
                }
                (
                    &raw[..open],
                    Some((&raw[open + 1..close], &raw[close + 1..])),
                )
            }
        };

        let (attribute, filter, rest) = match tail {
            None => (head, None, ""),
            Some((inner, rest)) => {
                let mut words = inner.splitn(3, ' ');
                let (attr, operator, value) = (
                    words.next().ok_or_else(invalid)?,
                    words.next().ok_or_else(invalid)?,
                    words.next().ok_or_else(invalid)?,
                );
                if !operator.eq_ignore_ascii_case("eq") {
                    // `pr`, `co`, `sw`, `and`, `or`: refused, not approximated.
                    return Err(invalid());
                }
                let value = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .ok_or_else(invalid)?;
                if value.contains('"') {
                    return Err(invalid());
                }
                (
                    head,
                    Some((attr.to_ascii_lowercase(), value.to_owned())),
                    rest,
                )
            }
        };

        // Whatever follows the bracket, or the attribute itself, may carry one
        // `.sub`. Two dots is a nested path, which this subset refuses.
        let (attribute, sub_from_head) = split_once_dot(attribute).ok_or_else(invalid)?;
        let sub_from_tail = match rest {
            "" => None,
            rest => Some(rest.strip_prefix('.').ok_or_else(invalid)?),
        };
        let sub_attribute = match (sub_from_head, sub_from_tail) {
            (Some(_), Some(_)) => return Err(invalid()),
            (Some(sub), None) | (None, Some(sub)) => {
                if sub.is_empty() || sub.contains('.') || sub.contains('[') {
                    return Err(invalid());
                }
                Some(sub.to_ascii_lowercase())
            }
            (None, None) => None,
        };

        if attribute.is_empty() {
            return Err(invalid());
        }
        let attribute = attribute.to_ascii_lowercase();
        if attribute == "id" || attribute == "externalid" {
            return Err(PatchError::ImmutableAttribute(attribute));
        }

        Ok(Self {
            attribute,
            filter,
            sub_attribute,
        })
    }
}

/// `("a", None)` for `a`, `("a", Some("b"))` for `a.b`, `None` for `a.b.c`.
fn split_once_dot(text: &str) -> Option<(&str, Option<&str>)> {
    match text.split_once('.') {
        None => Some((text, None)),
        Some((head, tail)) if !tail.contains('.') => Some((head, Some(tail))),
        Some(_) => None,
    }
}

// ---------------------------------------------------------------------------
// Applying to a user.
// ---------------------------------------------------------------------------

impl PatchOp {
    /// Checks the envelope: the right schema and at least one operation.
    ///
    /// # Errors
    ///
    /// [`PatchError::WrongSchema`] or [`PatchError::NoOperations`].
    pub fn check_envelope(&self) -> PatchResult<()> {
        if !self
            .schemas
            .iter()
            .any(|schema| schema.eq_ignore_ascii_case(PATCH_OP_SCHEMA))
        {
            return Err(PatchError::WrongSchema(self.schemas.join(", ")));
        }
        if self.operations.is_empty() {
            return Err(PatchError::NoOperations);
        }
        Ok(())
    }

    /// Applies every operation to `user`, in order.
    ///
    /// All-or-nothing: the operations are applied to a copy, and `user` is only
    /// overwritten once every one of them succeeded. A provider that sends four
    /// operations and gets an error on the third must not find the first two
    /// applied — RFC 7644 §3.5.2 says a failed `PATCH` leaves the resource as it
    /// was, and a half-applied patch is drift neither side can see.
    ///
    /// # Errors
    ///
    /// Any [`PatchError`].
    pub fn apply_to_user(&self, user: &mut ScimUser) -> PatchResult<Applied> {
        self.check_envelope()?;
        let mut draft = user.clone();
        let mut applied = Applied::Unchanged;
        for operation in &self.operations {
            applied = applied.merge(apply_user_operation(&mut draft, operation)?);
        }
        *user = draft;
        Ok(applied)
    }

    /// Applies every operation to `group`, in order, with the same
    /// all-or-nothing rule as [`apply_to_user`](Self::apply_to_user).
    ///
    /// # Errors
    ///
    /// Any [`PatchError`], including [`PatchError::UnresolvableMember`] when an
    /// `add` names a member only by its SCIM `id`.
    pub fn apply_to_group(&self, group: &mut ScimGroup) -> PatchResult<Applied> {
        self.check_envelope()?;
        let mut draft = group.clone();
        let mut applied = Applied::Unchanged;
        for operation in &self.operations {
            applied = applied.merge(apply_group_operation(&mut draft, operation)?);
        }
        *group = draft;
        Ok(applied)
    }
}

fn required_path(operation: &PatchOperation) -> PatchResult<Option<PatchPath>> {
    match operation.path.as_deref() {
        Some(path) => Ok(Some(PatchPath::parse(path)?)),
        None if operation.op == PatchVerb::Remove => Err(PatchError::MissingPath),
        None => Ok(None),
    }
}

fn value_of<'a>(operation: &'a PatchOperation, path: &str) -> PatchResult<&'a serde_json::Value> {
    operation
        .value
        .as_ref()
        .ok_or_else(|| PatchError::MissingValue(path.to_owned()))
}

fn as_string(value: &serde_json::Value, path: &str) -> PatchResult<String> {
    value
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| PatchError::InvalidValue {
            path: path.to_owned(),
            expected: "a string",
        })
}

fn as_bool(value: &serde_json::Value, path: &str) -> PatchResult<bool> {
    // Entra ID has sent `"True"` here for years. Accepting the string is not
    // laxity about types; refusing it would break every real deactivation.
    match value {
        serde_json::Value::Bool(flag) => Ok(*flag),
        serde_json::Value::String(text) if text.eq_ignore_ascii_case("true") => Ok(true),
        serde_json::Value::String(text) if text.eq_ignore_ascii_case("false") => Ok(false),
        _ => Err(PatchError::InvalidValue {
            path: path.to_owned(),
            expected: "a boolean",
        }),
    }
}

fn set<T: PartialEq>(slot: &mut T, next: T) -> Applied {
    if *slot == next {
        Applied::Unchanged
    } else {
        *slot = next;
        Applied::Changed
    }
}

fn apply_user_operation(user: &mut ScimUser, operation: &PatchOperation) -> PatchResult<Applied> {
    let Some(path) = required_path(operation)? else {
        // `replace` with no path: a whole-resource merge, expressed as an object
        // whose keys are attribute paths. RFC 7644 allows it and Okta sends it.
        let value = value_of(operation, "")?;
        let object = value.as_object().ok_or_else(|| PatchError::InvalidValue {
            path: String::new(),
            expected: "an object of attribute paths",
        })?;
        let mut applied = Applied::Unchanged;
        for (key, each) in object {
            applied = applied.merge(apply_user_operation(
                user,
                &PatchOperation {
                    op: operation.op,
                    path: Some(key.clone()),
                    value: Some(each.clone()),
                },
            )?);
        }
        return Ok(applied);
    };

    let raw = operation.path.clone().unwrap_or_default();
    match (path.attribute(), path.sub_attribute()) {
        ("username", None) => {
            let next = as_string(value_of(operation, &raw)?, &raw)?;
            if next.trim().is_empty() {
                return Err(PatchError::InvalidValue {
                    path: raw,
                    expected: "a non-empty userName",
                });
            }
            Ok(set(&mut user.user_name, next))
        }
        ("active", None) => {
            let next = as_bool(value_of(operation, &raw)?, &raw)?;
            Ok(set(&mut user.active, next))
        }
        ("displayname", None) => match operation.op {
            PatchVerb::Remove => Ok(set(&mut user.display_name, None)),
            _ => {
                let next = as_string(value_of(operation, &raw)?, &raw)?;
                Ok(set(&mut user.display_name, Some(next)))
            }
        },
        ("name", Some(sub)) => {
            let slot = match sub {
                "givenname" => &mut user.name.given_name,
                "familyname" => &mut user.name.family_name,
                "formatted" => &mut user.name.formatted,
                _ => return Err(PatchError::InvalidPath(raw)),
            };
            match operation.op {
                PatchVerb::Remove => Ok(set(slot, None)),
                _ => {
                    let next = as_string(value_of(operation, &raw)?, &raw)?;
                    Ok(set(slot, Some(next)))
                }
            }
        }
        ("emails", _) => apply_email_operation(user, operation, &path, &raw),
        _ => Err(PatchError::InvalidPath(raw)),
    }
}

fn email_matches(email: &ScimEmail, attribute: &str, wanted: &str) -> bool {
    match attribute {
        "value" => email.value == wanted,
        "type" => email.r#type.as_deref() == Some(wanted),
        "primary" => email.primary == wanted.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn parse_email(value: &serde_json::Value, path: &str) -> PatchResult<ScimEmail> {
    let object = value.as_object().ok_or_else(|| PatchError::InvalidValue {
        path: path.to_owned(),
        expected: "an object with a `value`",
    })?;
    let address = object
        .get("value")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| PatchError::InvalidValue {
            path: path.to_owned(),
            expected: "an object with a `value`",
        })?;
    Ok(ScimEmail {
        value: address.to_owned(),
        r#type: object
            .get("type")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        primary: object
            .get("primary")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

fn apply_email_operation(
    user: &mut ScimUser,
    operation: &PatchOperation,
    path: &PatchPath,
    raw: &str,
) -> PatchResult<Applied> {
    match (operation.op, path.filter(), path.sub_attribute()) {
        // `emails[type eq "work"].value` — rewrite one address in place.
        (PatchVerb::Add | PatchVerb::Replace, Some((attribute, wanted)), Some("value")) => {
            let next = as_string(value_of(operation, raw)?, raw)?;
            let mut applied = Applied::Unchanged;
            let mut matched = false;
            for email in &mut user.emails {
                if email_matches(email, attribute, wanted) {
                    matched = true;
                    applied = applied.merge(set(&mut email.value, next.clone()));
                }
            }
            if !matched {
                // RFC 7644: `add` on a filtered path with no match creates
                // nothing it can attach to. Refused rather than guessed.
                return Err(PatchError::InvalidPath(raw.to_owned()));
            }
            Ok(applied)
        }
        (PatchVerb::Remove, Some((attribute, wanted)), None) => {
            let before = user.emails.len();
            user.emails
                .retain(|email| !email_matches(email, attribute, wanted));
            Ok(if user.emails.len() == before {
                Applied::Unchanged
            } else {
                Applied::Changed
            })
        }
        (PatchVerb::Remove, None, None) => Ok(if user.emails.is_empty() {
            Applied::Unchanged
        } else {
            user.emails.clear();
            Applied::Changed
        }),
        (PatchVerb::Replace, None, None) => {
            let next = parse_email_list(value_of(operation, raw)?, raw)?;
            Ok(set(&mut user.emails, next))
        }
        (PatchVerb::Add, None, None) => {
            let incoming = parse_email_list(value_of(operation, raw)?, raw)?;
            let mut applied = Applied::Unchanged;
            for email in incoming {
                // An address already present is a converged re-push, not a
                // duplicate to append.
                if !user.emails.iter().any(|held| held.value == email.value) {
                    user.emails.push(email);
                    applied = Applied::Changed;
                }
            }
            Ok(applied)
        }
        _ => Err(PatchError::InvalidPath(raw.to_owned())),
    }
}

fn parse_email_list(value: &serde_json::Value, path: &str) -> PatchResult<Vec<ScimEmail>> {
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| parse_email(item, path))
            .collect::<PatchResult<Vec<_>>>(),
        other => Ok(vec![parse_email(other, path)?]),
    }
}

// ---------------------------------------------------------------------------
// Applying to a group.
// ---------------------------------------------------------------------------

fn member_matches(member: &ScimMember, attribute: &str, wanted: &str) -> bool {
    match attribute {
        // The SCIM `id` a provider echoes back, which is the derived id rendered
        // as hex. Comparing it needs no reverse lookup: the derivation runs
        // forward on what the group already holds.
        "value" | "id" => id_to_string(member.id()).eq_ignore_ascii_case(wanted),
        "externalid" => member.external_id == wanted,
        _ => false,
    }
}

fn parse_member(value: &serde_json::Value, path: &str) -> PatchResult<ScimMember> {
    let object = value.as_object().ok_or_else(|| PatchError::InvalidValue {
        path: path.to_owned(),
        expected: "an object naming a member",
    })?;
    if let Some(external) = object.get("externalId").and_then(serde_json::Value::as_str) {
        if external.trim().is_empty() {
            return Err(PatchError::InvalidValue {
                path: path.to_owned(),
                expected: "a non-empty externalId",
            });
        }
        return Ok(ScimMember::user(external));
    }
    // Entra ID and Okta name a member by the `id` they read back from `/Users`.
    // That id is the FNV-1a derivation of the `externalId` (ADR 0039 keeps no
    // mapping table), and the derivation is one-way, so there is nothing here to
    // turn it back into. Refused loudly: inventing an `externalId` would create a
    // second, orphaned identity under a derivation nobody can reproduce.
    if let Some(id) = object.get("value").and_then(serde_json::Value::as_str) {
        return Err(PatchError::UnresolvableMember(id.to_owned()));
    }
    Err(PatchError::InvalidValue {
        path: path.to_owned(),
        expected: "an object with an externalId",
    })
}

fn apply_group_operation(
    group: &mut ScimGroup,
    operation: &PatchOperation,
) -> PatchResult<Applied> {
    let Some(path) = required_path(operation)? else {
        let value = value_of(operation, "")?;
        let object = value.as_object().ok_or_else(|| PatchError::InvalidValue {
            path: String::new(),
            expected: "an object of attribute paths",
        })?;
        let mut applied = Applied::Unchanged;
        for (key, each) in object {
            applied = applied.merge(apply_group_operation(
                group,
                &PatchOperation {
                    op: operation.op,
                    path: Some(key.clone()),
                    value: Some(each.clone()),
                },
            )?);
        }
        return Ok(applied);
    };

    let raw = operation.path.clone().unwrap_or_default();
    match (path.attribute(), path.sub_attribute()) {
        ("displayname", None) => {
            let next = as_string(value_of(operation, &raw)?, &raw)?;
            if next.trim().is_empty() {
                return Err(PatchError::InvalidValue {
                    path: raw,
                    expected: "a non-empty displayName",
                });
            }
            Ok(set(&mut group.display_name, next))
        }
        ("members", None) => apply_member_operation(group, operation, &path, &raw),
        _ => Err(PatchError::InvalidPath(raw)),
    }
}

fn apply_member_operation(
    group: &mut ScimGroup,
    operation: &PatchOperation,
    path: &PatchPath,
    raw: &str,
) -> PatchResult<Applied> {
    match (operation.op, path.filter()) {
        (PatchVerb::Remove, Some((attribute, wanted))) => {
            let before = group.members.len();
            group
                .members
                .retain(|member| !member_matches(member, attribute, wanted));
            Ok(if group.members.len() == before {
                // Removing somebody who already left is the provider catching up,
                // not an error: RFC 7644's `noTarget` is for a path that cannot
                // exist, and this one can.
                Applied::Unchanged
            } else {
                Applied::Changed
            })
        }
        (PatchVerb::Remove, None) => Ok(if group.members.is_empty() {
            Applied::Unchanged
        } else {
            group.members.clear();
            Applied::Changed
        }),
        (PatchVerb::Replace, None) => {
            let next = parse_member_list(value_of(operation, raw)?, raw)?;
            Ok(set(&mut group.members, next))
        }
        (PatchVerb::Add, None) => {
            let incoming = parse_member_list(value_of(operation, raw)?, raw)?;
            let mut applied = Applied::Unchanged;
            for member in incoming {
                // Already a member: an hourly re-push converges instead of
                // growing the list by one copy an hour.
                if !group
                    .members
                    .iter()
                    .any(|held| held.external_id == member.external_id)
                {
                    group.members.push(member);
                    applied = Applied::Changed;
                }
            }
            Ok(applied)
        }
        _ => Err(PatchError::InvalidPath(raw.to_owned())),
    }
}

fn parse_member_list(value: &serde_json::Value, path: &str) -> PatchResult<Vec<ScimMember>> {
    match value {
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| parse_member(item, path))
            .collect::<PatchResult<Vec<_>>>(),
        other => Ok(vec![parse_member(other, path)?]),
    }
}

// ---------------------------------------------------------------------------
// Patching through the sink.
// ---------------------------------------------------------------------------

/// Why a patch applied through a [`Provisioner`](crate::scim::Provisioner) failed.
///
/// A separate enum rather than a new [`ProvisionError`](crate::scim::ProvisionError)
/// variant: that one is exhaustive and already published, so adding to it would
/// break every consumer that matches on it.
#[derive(Debug)]
#[non_exhaustive]
pub enum PatchSyncError {
    /// The directory holds no such resource. RFC 7644 answers `404`.
    NotFound(crate::scim::Id),
    /// The `externalId` was empty, so there is nothing to derive an id from.
    MissingExternalId,
    /// The patch itself was refused.
    Patch(PatchError),
    /// Reading or writing the directory failed.
    Sink(Box<dyn std::error::Error + Send + Sync>),
}

impl PatchSyncError {
    /// The HTTP status the transport slice should answer with.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            PatchSyncError::NotFound(_) => 404,
            PatchSyncError::MissingExternalId => 400,
            PatchSyncError::Patch(error) => error.status(),
            PatchSyncError::Sink(_) => 500,
        }
    }

    /// The SCIM `scimType`, where there is one. A sink failure has none: it is
    /// not the provider's fault and there is nothing for it to correct.
    #[must_use]
    pub fn scim_type(&self) -> Option<&'static str> {
        match self {
            PatchSyncError::Patch(error) => Some(error.scim_type()),
            PatchSyncError::MissingExternalId => Some("invalidValue"),
            PatchSyncError::NotFound(_) | PatchSyncError::Sink(_) => None,
        }
    }
}

impl std::fmt::Display for PatchSyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchSyncError::NotFound(id) => {
                write!(f, "the directory holds no resource {}", id_to_string(*id))
            }
            PatchSyncError::MissingExternalId => {
                f.write_str("the patch names no externalId to derive an id from")
            }
            PatchSyncError::Patch(error) => write!(f, "{error}"),
            PatchSyncError::Sink(error) => write!(f, "the directory sink failed: {error}"),
        }
    }
}

impl std::error::Error for PatchSyncError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PatchSyncError::Patch(error) => Some(error),
            PatchSyncError::Sink(error) => Some(&**error),
            _ => None,
        }
    }
}

impl From<PatchError> for PatchSyncError {
    fn from(error: PatchError) -> Self {
        PatchSyncError::Patch(error)
    }
}
