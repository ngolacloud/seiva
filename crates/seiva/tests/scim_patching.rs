//! RFC 7644 `PATCH`, proved against the shapes identity providers actually send.
//!
//! The bodies in these tests are copied from what Entra ID and Okta put on the
//! wire — the string `"True"` for a boolean included — because a SCIM
//! implementation that only accepts well-formed SCIM accepts nothing.

#![cfg(all(feature = "scim", feature = "testing"))]

use serde_json::json;

use seiva::scim::patch::{PatchSyncError, PATCH_OP_SCHEMA};
use seiva::scim::testing::InMemoryDirectorySink;
use seiva::scim::{
    id_to_string, user_id, Applied, DirectorySink, PatchError, PatchOp, PatchOperation, PatchPath,
    PatchVerb, Provisioner, ScimEmail, ScimGroup, ScimUser, SyncOutcome,
};

fn op(verb: PatchVerb, path: &str, value: serde_json::Value) -> PatchOp {
    PatchOp::new(vec![PatchOperation::new(verb, path, value)])
}

fn removal(path: &str) -> PatchOp {
    PatchOp::new(vec![PatchOperation::remove(path)])
}

fn ana() -> ScimUser {
    let mut user = ScimUser::new("ana@acme.example", "ana@acme.example");
    user.display_name = Some("Ana Mendes".to_owned());
    user.emails = vec![
        ScimEmail {
            value: "ana@acme.example".to_owned(),
            r#type: Some("work".to_owned()),
            primary: true,
        },
        ScimEmail {
            value: "ana@casa.example".to_owned(),
            r#type: Some("home".to_owned()),
            primary: false,
        },
    ];
    user
}

// ---------------------------------------------------------------------------
// The path grammar.
// ---------------------------------------------------------------------------

#[test]
fn the_paths_providers_send_parse() {
    let cases = [
        ("userName", "username", None, None),
        ("active", "active", None, None),
        ("name.givenName", "name", None, Some("givenname")),
        ("members", "members", None, None),
        (
            "emails[type eq \"work\"].value",
            "emails",
            Some(("type", "work")),
            Some("value"),
        ),
        (
            "members[value eq \"abc\"]",
            "members",
            Some(("value", "abc")),
            None,
        ),
    ];
    for (raw, attribute, filter, sub) in cases {
        let path = PatchPath::parse(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(path.attribute(), attribute, "{raw}");
        assert_eq!(path.filter(), filter, "{raw}");
        assert_eq!(path.sub_attribute(), sub, "{raw}");
    }
}

#[test]
fn attribute_names_are_case_insensitive_but_filter_values_are_not() {
    assert_eq!(
        PatchPath::parse("USERNAME").expect("parses").attribute(),
        "username"
    );
    assert_eq!(
        PatchPath::parse("Name.FamilyName")
            .expect("parses")
            .sub_attribute(),
        Some("familyname")
    );
    // The value is the provider's own key. Folding its case would make two
    // distinct externalIds match the same filter and remove the wrong member.
    assert_eq!(
        PatchPath::parse("members[externalId eq \"Ana@Acme.Example\"]")
            .expect("parses")
            .filter(),
        Some(("externalid", "Ana@Acme.Example"))
    );
}

#[test]
fn every_filter_this_subset_does_not_implement_is_refused_rather_than_approximated() {
    // A filter parsed loosely and matched wrongly removes the wrong member, so
    // each of these must be an error and not a best guess.
    for raw in [
        "emails[type pr]",
        "emails[value co \"acme\"]",
        "emails[type eq \"work\" and primary eq \"true\"]",
        "name.givenName.extra",
        "emails[type eq \"work\"",
        "emails]type eq \"work\"[",
        "emails[type eq work]",
        "emails[type eq \"wo\"rk\"]",
        "",
        "   ",
        ".givenName",
        "emails[type eq \"work\"]value",
    ] {
        let error = PatchPath::parse(raw).expect_err(raw);
        assert!(
            matches!(error, PatchError::InvalidPath(_)),
            "{raw} reported {error}"
        );
        assert_eq!(error.scim_type(), "invalidPath", "{raw}");
    }
}

#[test]
fn id_and_external_id_cannot_be_patched() {
    for raw in ["id", "externalId", "EXTERNALID"] {
        let error = PatchPath::parse(raw).expect_err(raw);
        assert!(
            matches!(error, PatchError::ImmutableAttribute(_)),
            "{raw} reported {error}"
        );
        assert_eq!(error.scim_type(), "mutability");
    }
}

// ---------------------------------------------------------------------------
// Users.
// ---------------------------------------------------------------------------

#[test]
fn okta_deactivates_with_replace_active_false() {
    let mut user = ana();
    let patch = op(PatchVerb::Replace, "active", json!(false));
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Changed
    );
    assert!(!user.active);

    // Replaying it changes nothing, so the directory is not written again.
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Unchanged
    );
}

#[test]
fn entra_sends_the_string_true_for_a_boolean_and_it_is_accepted() {
    let mut user = ana();
    user.active = false;
    let patch = op(PatchVerb::Replace, "active", json!("True"));
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Changed
    );
    assert!(
        user.active,
        "refusing this would break every real deactivation flow"
    );

    let patch = op(PatchVerb::Replace, "active", json!("False"));
    patch.apply_to_user(&mut user).expect("applies");
    assert!(!user.active);

    // A string that is not a boolean is still refused: laxity about `"True"` is
    // not laxity about types.
    let error = op(PatchVerb::Replace, "active", json!("maybe"))
        .apply_to_user(&mut user)
        .expect_err("not a boolean");
    assert!(matches!(error, PatchError::InvalidValue { .. }), "{error}");
}

#[test]
fn a_surname_change_is_one_operation_and_leaves_everything_else_alone() {
    let mut user = ana();
    let before = user.clone();
    let patch = op(
        PatchVerb::Replace,
        "name.familyName",
        json!("Mendes da Silva"),
    );
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Changed
    );
    assert_eq!(user.name.family_name.as_deref(), Some("Mendes da Silva"));
    assert_eq!(user.emails, before.emails);
    assert_eq!(user.user_name, before.user_name);
    assert_eq!(user.id(), before.id(), "the derived id does not move");
}

#[test]
fn removing_an_optional_attribute_clears_it() {
    let mut user = ana();
    assert_eq!(
        removal("displayName")
            .apply_to_user(&mut user)
            .expect("applies"),
        Applied::Changed
    );
    assert_eq!(user.display_name, None);
    assert_eq!(
        removal("displayName")
            .apply_to_user(&mut user)
            .expect("applies"),
        Applied::Unchanged
    );
}

#[test]
fn a_filtered_email_path_rewrites_one_address_and_leaves_the_other() {
    let mut user = ana();
    let patch = op(
        PatchVerb::Replace,
        "emails[type eq \"work\"].value",
        json!("ana.mendes@acme.example"),
    );
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Changed
    );
    assert_eq!(user.emails[0].value, "ana.mendes@acme.example");
    assert_eq!(
        user.emails[1].value, "ana@casa.example",
        "the home address is untouched"
    );
    assert_eq!(user.emails.len(), 2, "nothing was appended");
}

#[test]
fn a_filtered_path_that_matches_nothing_is_refused_rather_than_invented() {
    let mut user = ana();
    let error = op(
        PatchVerb::Replace,
        "emails[type eq \"other\"].value",
        json!("ana@outro.example"),
    )
    .apply_to_user(&mut user)
    .expect_err("no such email");
    assert!(matches!(error, PatchError::InvalidPath(_)), "{error}");
    assert_eq!(user, ana(), "and nothing was written");
}

#[test]
fn removing_a_filtered_email_takes_only_that_one() {
    let mut user = ana();
    assert_eq!(
        removal("emails[type eq \"home\"]")
            .apply_to_user(&mut user)
            .expect("applies"),
        Applied::Changed
    );
    assert_eq!(user.emails.len(), 1);
    assert_eq!(user.emails[0].r#type.as_deref(), Some("work"));

    // Already gone: the provider catching up, not an error.
    assert_eq!(
        removal("emails[type eq \"home\"]")
            .apply_to_user(&mut user)
            .expect("applies"),
        Applied::Unchanged
    );
}

#[test]
fn adding_an_address_already_held_converges_instead_of_duplicating() {
    let mut user = ana();
    let patch = op(
        PatchVerb::Add,
        "emails",
        json!([{"value": "ana@acme.example", "type": "work", "primary": true}]),
    );
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Unchanged,
        "an hourly re-push must not grow the list by one copy an hour"
    );
    assert_eq!(user.emails.len(), 2);
}

#[test]
fn an_unknown_path_is_refused_and_never_silently_ignored() {
    let mut user = ana();
    for raw in ["nickName", "phoneNumbers", "name.middleName", "title"] {
        let error = op(PatchVerb::Replace, raw, json!("whatever"))
            .apply_to_user(&mut user)
            .expect_err(raw);
        assert!(
            matches!(error, PatchError::InvalidPath(_)),
            "{raw}: {error}"
        );
    }
    assert_eq!(
        user,
        ana(),
        "a 200 with nothing applied is drift neither side can see"
    );
}

#[test]
fn a_patch_that_fails_half_way_leaves_the_resource_exactly_as_it_was() {
    let mut user = ana();
    let patch = PatchOp::new(vec![
        PatchOperation::new(PatchVerb::Replace, "active", json!(false)),
        PatchOperation::new(PatchVerb::Replace, "displayName", json!("Ana M.")),
        // The third one is unsupported, so the whole patch must come to nothing.
        PatchOperation::new(PatchVerb::Replace, "nickName", json!("Aninha")),
    ]);
    let error = patch.apply_to_user(&mut user).expect_err("the third fails");
    assert!(matches!(error, PatchError::InvalidPath(_)), "{error}");
    assert_eq!(
        user,
        ana(),
        "RFC 7644 §3.5.2: a failed PATCH leaves the resource as it was"
    );
}

#[test]
fn an_empty_user_name_is_refused() {
    let mut user = ana();
    let error = op(PatchVerb::Replace, "userName", json!("   "))
        .apply_to_user(&mut user)
        .expect_err("empty");
    assert!(matches!(error, PatchError::InvalidValue { .. }), "{error}");
    assert_eq!(user.user_name, "ana@acme.example");
}

#[test]
fn the_envelope_is_checked_before_anything_is_applied() {
    let mut user = ana();

    let wrong = PatchOp {
        schemas: vec!["urn:ietf:params:scim:schemas:core:2.0:User".to_owned()],
        operations: vec![PatchOperation::new(
            PatchVerb::Replace,
            "active",
            json!(false),
        )],
    };
    let error = wrong.apply_to_user(&mut user).expect_err("wrong schema");
    assert!(matches!(error, PatchError::WrongSchema(_)), "{error}");
    assert_eq!(error.scim_type(), "invalidSyntax");

    let empty = PatchOp::new(Vec::new());
    let error = empty.apply_to_user(&mut user).expect_err("no operations");
    assert!(matches!(error, PatchError::NoOperations), "{error}");

    assert_eq!(user, ana());
}

#[test]
fn a_remove_with_no_path_is_refused_as_rfc_7644_requires() {
    let mut user = ana();
    let patch = PatchOp::new(vec![PatchOperation {
        op: PatchVerb::Remove,
        path: None,
        value: None,
    }]);
    let error = patch.apply_to_user(&mut user).expect_err("no path");
    assert!(matches!(error, PatchError::MissingPath), "{error}");
    assert_eq!(error.scim_type(), "invalidPath");
}

#[test]
fn a_whole_resource_replace_applies_each_key_as_its_own_path() {
    let mut user = ana();
    let patch = PatchOp::new(vec![PatchOperation {
        op: PatchVerb::Replace,
        path: None,
        value: Some(json!({"active": false, "displayName": "Ana M."})),
    }]);
    assert_eq!(
        patch.apply_to_user(&mut user).expect("applies"),
        Applied::Changed
    );
    assert!(!user.active);
    assert_eq!(user.display_name.as_deref(), Some("Ana M."));
}

#[test]
fn the_operation_verb_is_read_however_the_provider_capitalises_it() {
    // Microsoft's SCIM client sends `"Add"`. A server that refuses it refuses
    // every group membership change Entra ID makes, and the refusal arrives as a
    // deserialisation failure — before any of this module's careful errors.
    for (wire, expected) in [
        ("add", PatchVerb::Add),
        ("Add", PatchVerb::Add),
        ("ADD", PatchVerb::Add),
        ("Replace", PatchVerb::Replace),
        ("REMOVE", PatchVerb::Remove),
    ] {
        let body = json!({"schemas": [PATCH_OP_SCHEMA],
                          "Operations": [{"op": wire, "path": "active", "value": false}]});
        let patch: PatchOp = serde_json::from_value(body).unwrap_or_else(|e| panic!("{wire}: {e}"));
        assert_eq!(patch.operations[0].op, expected, "{wire}");
    }

    // A verb that is not one of the three is still refused: leniency about case
    // is not leniency about the operation.
    let body = json!({"schemas": [PATCH_OP_SCHEMA], "Operations": [{"op": "upsert"}]});
    serde_json::from_value::<PatchOp>(body).expect_err("there are three operations");

    // And it still goes out lowercase, as the RFC spells it.
    assert_eq!(
        serde_json::to_value(PatchVerb::Replace).expect("serialises"),
        json!("replace")
    );
}

#[test]
fn the_wire_form_round_trips() {
    // What Okta actually PUTs on the wire for a deactivation.
    let body = json!({
        "schemas": [PATCH_OP_SCHEMA],
        "Operations": [{"op": "replace", "value": {"active": false}}]
    });
    let patch: PatchOp = serde_json::from_value(body.clone()).expect("deserialises");
    assert_eq!(patch.operations[0].op, PatchVerb::Replace);
    assert_eq!(patch.operations[0].path, None);
    assert_eq!(serde_json::to_value(&patch).expect("serialises"), body);
}

// ---------------------------------------------------------------------------
// Groups: the operation providers lean on hardest.
// ---------------------------------------------------------------------------

#[test]
fn adding_a_member_by_external_id_appends_once_however_often_it_is_sent() {
    let mut group = ScimGroup::new("engineering", "Engineering");
    let patch = op(
        PatchVerb::Add,
        "members",
        json!([{"externalId": "ana@acme.example"}]),
    );
    assert_eq!(
        patch.apply_to_group(&mut group).expect("applies"),
        Applied::Changed
    );
    assert_eq!(group.members.len(), 1);

    assert_eq!(
        patch.apply_to_group(&mut group).expect("applies"),
        Applied::Unchanged,
        "a group of forty thousand must not gain a duplicate an hour"
    );
    assert_eq!(group.members.len(), 1);
}

#[test]
fn a_member_can_be_removed_by_the_scim_id_without_any_reverse_lookup() {
    let mut group = ScimGroup::new("engineering", "Engineering")
        .with_member("ana@acme.example")
        .with_member("bo@acme.example");

    // This is the id the provider read back from `/Users`: the forward
    // derivation of the externalId. Matching it needs no mapping table, because
    // the derivation runs forward on what the group already holds.
    let ana_id = id_to_string(user_id("ana@acme.example"));
    let patch = removal(&format!("members[value eq \"{ana_id}\"]"));
    assert_eq!(
        patch.apply_to_group(&mut group).expect("applies"),
        Applied::Changed
    );
    assert_eq!(group.members.len(), 1);
    assert_eq!(group.members[0].external_id, "bo@acme.example");

    assert_eq!(
        patch.apply_to_group(&mut group).expect("applies"),
        Applied::Unchanged,
        "removing somebody who already left is the provider catching up"
    );
}

#[test]
fn a_member_can_also_be_removed_by_external_id() {
    let mut group = ScimGroup::new("engineering", "Engineering").with_member("ana@acme.example");
    assert_eq!(
        removal("members[externalId eq \"ana@acme.example\"]")
            .apply_to_group(&mut group)
            .expect("applies"),
        Applied::Changed
    );
    assert!(group.members.is_empty());
}

#[test]
fn adding_a_member_named_only_by_its_scim_id_is_refused_with_the_reason() {
    let mut group = ScimGroup::new("engineering", "Engineering");
    let id = id_to_string(user_id("ana@acme.example"));
    let error = op(
        PatchVerb::Add,
        "members",
        json!([{"value": id, "display": "Ana Mendes"}]),
    )
    .apply_to_group(&mut group)
    .expect_err("one-way derivation");

    // This is the shape Entra ID sends. ADR 0039 derives the internal id from
    // the externalId and keeps no mapping table, and FNV-1a does not run
    // backwards — so there is nothing here to resolve. Refused rather than
    // invented: a made-up externalId would create a second, orphaned identity.
    assert!(
        matches!(error, PatchError::UnresolvableMember(ref got) if got == &id),
        "{error}"
    );
    assert_eq!(error.scim_type(), "invalidValue");
    assert!(group.members.is_empty());
}

#[test]
fn removing_every_member_clears_the_group() {
    let mut group = ScimGroup::new("engineering", "Engineering")
        .with_member("ana@acme.example")
        .with_member("bo@acme.example");
    assert_eq!(
        removal("members")
            .apply_to_group(&mut group)
            .expect("applies"),
        Applied::Changed
    );
    assert!(group.members.is_empty());
    assert_eq!(
        removal("members")
            .apply_to_group(&mut group)
            .expect("applies"),
        Applied::Unchanged
    );
}

#[test]
fn a_group_display_name_can_be_renamed_but_not_emptied() {
    let mut group = ScimGroup::new("engineering", "Engineering");
    assert_eq!(
        op(PatchVerb::Replace, "displayName", json!("Platform"))
            .apply_to_group(&mut group)
            .expect("applies"),
        Applied::Changed
    );
    assert_eq!(group.display_name, "Platform");

    let error = op(PatchVerb::Replace, "displayName", json!(""))
        .apply_to_group(&mut group)
        .expect_err("empty");
    assert!(matches!(error, PatchError::InvalidValue { .. }), "{error}");
    assert_eq!(group.display_name, "Platform");
}

// ---------------------------------------------------------------------------
// Through the Provisioner.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn patching_a_user_the_directory_does_not_hold_is_a_404() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink, None);
    let error = provisioner
        .patch_user(
            "ghost@acme.example",
            &op(PatchVerb::Replace, "active", json!(false)),
        )
        .await
        .expect_err("no such user");
    assert!(matches!(error, PatchSyncError::NotFound(_)), "{error}");
    assert_eq!(error.status(), 404);
    assert_eq!(error.scim_type(), None);
}

#[tokio::test]
async fn an_empty_external_id_is_refused_before_the_directory_is_touched() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    let error = provisioner
        .patch_user("  ", &op(PatchVerb::Replace, "active", json!(false)))
        .await
        .expect_err("empty");
    assert!(
        matches!(error, PatchSyncError::MissingExternalId),
        "{error}"
    );
    assert_eq!(error.status(), 400);
    assert_eq!(sink.user_count(), 0);
}

/// A sink that counts the calls it receives, not just the writes it performs.
///
/// `InMemoryDirectorySink` compares before writing and reports `Unchanged`
/// honestly, which is exactly what the port asks of it — and which makes it blind
/// to whether the patch path issued a pointless round trip at all. A probe that
/// removed the early return from `patch_user` left every test over that double
/// passing. This one counts calls, so the early return is the thing under test.
#[derive(Clone, Default)]
struct CountingSink {
    inner: InMemoryDirectorySink,
    upserts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl CountingSink {
    fn upserts(&self) -> usize {
        self.upserts.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl DirectorySink for CountingSink {
    async fn upsert_user(&self, user: &ScimUser) -> seiva_core::ports::PortResult<SyncOutcome> {
        self.upserts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.upsert_user(user).await
    }

    async fn upsert_group(&self, group: &ScimGroup) -> seiva_core::ports::PortResult<SyncOutcome> {
        self.upserts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.upsert_group(group).await
    }

    async fn set_user_active(
        &self,
        id: seiva::scim::Id,
        active: bool,
    ) -> seiva_core::ports::PortResult<SyncOutcome> {
        self.inner.set_user_active(id, active).await
    }

    async fn find_user(
        &self,
        id: seiva::scim::Id,
    ) -> seiva_core::ports::PortResult<Option<ScimUser>> {
        self.inner.find_user(id).await
    }

    async fn find_group(
        &self,
        id: seiva::scim::Id,
    ) -> seiva_core::ports::PortResult<Option<ScimGroup>> {
        self.inner.find_group(id).await
    }
}

#[tokio::test]
async fn a_converged_patch_does_not_even_reach_the_directory() {
    let sink = CountingSink::default();
    let provisioner = Provisioner::new(sink.clone(), None);
    provisioner.provision_user(&ana()).await.expect("provision");
    let after_create = sink.upserts();

    let patch = op(PatchVerb::Replace, "active", json!(false));
    let (_, outcome, applied) = provisioner
        .patch_user("ana@acme.example", &patch)
        .await
        .expect("patches");
    assert_eq!(outcome, SyncOutcome::Updated);
    assert_eq!(applied, Applied::Changed);
    assert_eq!(sink.upserts(), after_create + 1);

    // The same patch again: nothing moved, so the write is never issued — no
    // round trip, no row touched, no audit entry, no ETag bump, no webhook. A
    // sink that reported `Unchanged` honestly would hide this; counting the
    // calls does not.
    let (_, outcome, applied) = provisioner
        .patch_user("ana@acme.example", &patch)
        .await
        .expect("patches");
    assert_eq!(outcome, SyncOutcome::Unchanged);
    assert_eq!(applied, Applied::Unchanged);
    assert_eq!(
        sink.upserts(),
        after_create + 1,
        "a replayed patch must not even ask the directory"
    );
}

#[tokio::test]
async fn a_refused_patch_leaves_the_stored_resource_untouched() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    provisioner.provision_user(&ana()).await.expect("provision");
    let before = sink
        .find_user(user_id("ana@acme.example"))
        .await
        .expect("read")
        .expect("held");

    let patch = PatchOp::new(vec![
        PatchOperation::new(PatchVerb::Replace, "active", json!(false)),
        PatchOperation::new(PatchVerb::Replace, "nickName", json!("Aninha")),
    ]);
    provisioner
        .patch_user("ana@acme.example", &patch)
        .await
        .expect_err("the second operation fails");

    let after = sink
        .find_user(user_id("ana@acme.example"))
        .await
        .expect("read")
        .expect("held");
    assert_eq!(before, after, "nothing was written back");
    assert!(after.active);
}

#[tokio::test]
async fn a_patch_cannot_move_a_user_into_another_tenant() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), Some("acme"));
    provisioner
        .provision_user(&ana().in_tenant("acme"))
        .await
        .expect("provision");

    // There is no path that reaches `tenant`, so the attempt is an unknown
    // attribute and is refused like any other.
    let error = provisioner
        .patch_user(
            "ana@acme.example",
            &op(PatchVerb::Replace, "tenant", json!("globex")),
        )
        .await
        .expect_err("no such attribute");
    assert!(
        matches!(error, PatchSyncError::Patch(PatchError::InvalidPath(_))),
        "{error}"
    );

    let held = sink
        .find_user(user_id("ana@acme.example"))
        .await
        .expect("read")
        .expect("held");
    assert_eq!(held.tenant.as_deref(), Some("acme"));
}

#[tokio::test]
async fn a_group_membership_change_goes_through_the_provisioner() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    provisioner
        .provision_group(&ScimGroup::new("engineering", "Engineering"))
        .await
        .expect("provision");

    let (_, outcome, applied) = provisioner
        .patch_group(
            "engineering",
            &op(
                PatchVerb::Add,
                "members",
                json!([{"externalId": "ana@acme.example"}]),
            ),
        )
        .await
        .expect("patches");
    assert_eq!(outcome, SyncOutcome::Updated);
    assert_eq!(applied, Applied::Changed);

    let held = sink
        .find_group(seiva::scim::group_id("engineering"))
        .await
        .expect("read")
        .expect("held");
    assert_eq!(held.members.len(), 1);
    assert_eq!(held.members[0].external_id, "ana@acme.example");
}
