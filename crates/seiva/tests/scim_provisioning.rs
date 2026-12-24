//! ADR 0039, first slice: the resource model, the port and the idempotent sync.

#![cfg(all(feature = "scim", feature = "testing"))]

use seiva::scim::testing::InMemoryDirectorySink;
use seiva::scim::DirectorySink;
use seiva::scim::{
    group_id, id_to_string, user_id, ProvisionError, Provisioner, ScimEmail, ScimGroup, ScimUser,
    SyncOutcome,
};

fn provisioner(
    tenant: Option<&str>,
) -> (Provisioner<InMemoryDirectorySink>, InMemoryDirectorySink) {
    let sink = InMemoryDirectorySink::new();
    (Provisioner::new(sink.clone(), tenant), sink)
}

#[test]
fn the_derivation_is_the_mapping_table() {
    assert_eq!(
        user_id("alice@acme.example"),
        user_id("alice@acme.example"),
        "the same externalId must derive the same id, on every pod and every run"
    );
    assert_ne!(user_id("alice@acme.example"), user_id("bob@acme.example"));
    assert_ne!(
        user_id("engineering"),
        group_id("engineering"),
        "a user and a group sharing an externalId must not collide"
    );
    assert_eq!(id_to_string(user_id("alice@acme.example")).len(), 32);
}

#[tokio::test]
async fn an_unchanged_re_push_converges_and_writes_nothing() {
    let (p, sink) = provisioner(Some("luanda"));
    let user = ScimUser::new("alice@acme.example", "alice@acme.example");

    let (id, first) = p.provision_user(&user).await.unwrap();
    assert_eq!(first, SyncOutcome::Created);
    assert_eq!(sink.writes(), 1);

    // An identity provider re-pushes its whole directory on a schedule. Twelve
    // more cycles of an unchanged user must write exactly nothing.
    for _ in 0..12 {
        let (again, outcome) = p.provision_user(&user).await.unwrap();
        assert_eq!(again, id, "the id is derived, so it cannot drift");
        assert_eq!(outcome, SyncOutcome::Unchanged);
    }
    assert_eq!(sink.writes(), 1, "thirteen pushes, one write");
    assert_eq!(sink.user_count(), 1, "and one row, not thirteen");
}

#[tokio::test]
async fn a_changed_attribute_updates_the_same_row() {
    let (p, sink) = provisioner(None);
    let mut user = ScimUser::new("alice@acme.example", "alice@acme.example");
    let (id, _) = p.provision_user(&user).await.unwrap();

    user.emails.push(ScimEmail {
        value: "alice@acme.example".to_owned(),
        r#type: Some("work".to_owned()),
        primary: true,
    });
    let (same, outcome) = p.provision_user(&user).await.unwrap();

    assert_eq!(same, id);
    assert_eq!(outcome, SyncOutcome::Updated);
    assert_eq!(sink.user_count(), 1, "updated, not duplicated");
    let stored = p.sink().find_user(id).await.unwrap().unwrap();
    assert_eq!(stored.primary_email(), Some("alice@acme.example"));
}

#[tokio::test]
async fn a_resource_without_an_external_id_is_refused_before_any_write() {
    let (p, sink) = provisioner(None);
    let mut user = ScimUser::new("alice@acme.example", "alice@acme.example");
    user.external_id = "   ".to_owned();

    let err = p.provision_user(&user).await.unwrap_err();
    assert!(matches!(err, ProvisionError::MissingExternalId), "{err:?}");
    assert_eq!(sink.writes(), 0, "nothing was written");

    let mut nameless = ScimUser::new("bob@acme.example", "");
    nameless.user_name = String::new();
    let err = p.provision_user(&nameless).await.unwrap_err();
    assert!(matches!(err, ProvisionError::MissingUserName), "{err:?}");
    assert_eq!(sink.writes(), 0);
}

#[tokio::test]
async fn a_resource_cannot_widen_its_own_tenant_scope() {
    let (p, sink) = provisioner(Some("luanda"));

    // No tenant claimed: the provisioner's own is stamped on.
    let (id, _) = p
        .provision_user(&ScimUser::new("alice@acme.example", "alice@acme.example"))
        .await
        .unwrap();
    let stored = p.sink().find_user(id).await.unwrap().unwrap();
    assert_eq!(stored.tenant.as_deref(), Some("luanda"));

    // A different tenant claimed: refused, not re-scoped.
    let intruder =
        ScimUser::new("mallory@acme.example", "mallory@acme.example").in_tenant("windhoek");
    let err = p.provision_user(&intruder).await.unwrap_err();
    match err {
        ProvisionError::TenantMismatch { expected, found } => {
            assert_eq!(expected.as_deref(), Some("luanda"));
            assert_eq!(found.as_deref(), Some("windhoek"));
        }
        other => panic!("expected a tenant mismatch, got {other:?}"),
    }
    assert_eq!(sink.user_count(), 1, "the intruder was not written");
}

#[tokio::test]
async fn two_tenants_provision_the_same_person_independently() {
    // The same human, pushed by two organizations' identity providers. Each
    // provisioner is scoped to its own tenant, so neither sees the other's row —
    // but the derived id is the same, which is what the sink must key on
    // *together with* the tenant.
    let (luanda, luanda_sink) = provisioner(Some("luanda"));
    let (windhoek, windhoek_sink) = provisioner(Some("windhoek"));
    let user = ScimUser::new("alice@acme.example", "alice@acme.example");

    let (a, _) = luanda.provision_user(&user).await.unwrap();
    let (b, _) = windhoek.provision_user(&user).await.unwrap();

    assert_eq!(a, b, "the derivation does not depend on the tenant");
    assert_eq!(
        luanda_sink.user_count(),
        1,
        "each directory holds its own row"
    );
    assert_eq!(windhoek_sink.user_count(), 1);
    let in_luanda = luanda.sink().find_user(a).await.unwrap().unwrap();
    let in_windhoek = windhoek.sink().find_user(b).await.unwrap().unwrap();
    assert_eq!(in_luanda.tenant.as_deref(), Some("luanda"));
    assert_eq!(in_windhoek.tenant.as_deref(), Some("windhoek"));
}

#[tokio::test]
async fn de_provisioning_deactivates_and_keeps_the_row() {
    let (p, sink) = provisioner(None);
    let (id, _) = p
        .provision_user(&ScimUser::new("alice@acme.example", "alice@acme.example"))
        .await
        .unwrap();

    let (same, outcome) = p.deprovision_user("alice@acme.example").await.unwrap();
    assert_eq!(same, id);
    assert_eq!(outcome, SyncOutcome::Updated);
    assert_eq!(sink.user_count(), 1, "the row and its audit trail survive");
    assert!(!p.sink().find_user(id).await.unwrap().unwrap().active);

    let (_, again) = p.deprovision_user("alice@acme.example").await.unwrap();
    assert_eq!(
        again,
        SyncOutcome::Unchanged,
        "de-provisioning twice is a success that changes nothing"
    );

    let (_, back) = p.reactivate_user("alice@acme.example").await.unwrap();
    assert_eq!(back, SyncOutcome::Updated);
    assert!(p.sink().find_user(id).await.unwrap().unwrap().active);
}

#[tokio::test]
async fn a_group_derives_its_members_from_the_same_keys() {
    let (p, _sink) = provisioner(Some("luanda"));
    let group = ScimGroup::new("engineering", "Engineering")
        .with_member("alice@acme.example")
        .with_member("bob@acme.example");

    let (id, outcome) = p.provision_group(&group).await.unwrap();
    assert_eq!(outcome, SyncOutcome::Created);
    assert_eq!(id, group_id("engineering"));

    let stored = p.sink().find_group(id).await.unwrap().unwrap();
    assert_eq!(stored.tenant.as_deref(), Some("luanda"));
    assert_eq!(
        stored.members[0].id(),
        user_id("alice@acme.example"),
        "a member derives the same id the user provisioning derives"
    );
}

#[tokio::test]
async fn a_group_member_without_a_key_is_refused_before_any_write() {
    let (p, sink) = provisioner(None);
    let mut group = ScimGroup::new("engineering", "Engineering").with_member("alice@acme.example");
    group.members.push(seiva::scim::ScimMember::user(""));

    let err = p.provision_group(&group).await.unwrap_err();
    assert!(
        matches!(err, ProvisionError::MemberMissingExternalId),
        "{err:?}"
    );
    assert_eq!(
        sink.group_count(),
        0,
        "a half-synced group must not be possible"
    );
}

#[tokio::test]
async fn the_product_s_own_attributes_pass_through_untouched() {
    let (p, _sink) = provisioner(None);
    let mut user = ScimUser::new("alice@acme.example", "alice@acme.example");
    user.extensions.insert(
        "urn:ngolacloud:params:scim:schemas:extension:seat".to_owned(),
        serde_json::json!({ "branch": "Luanda", "seat": "ENG-014" }),
    );

    let (id, _) = p.provision_user(&user).await.unwrap();
    let stored = p.sink().find_user(id).await.unwrap().unwrap();
    assert_eq!(
        stored.extensions["urn:ngolacloud:params:scim:schemas:extension:seat"]["seat"], "ENG-014",
        "this crate must not interpret or drop the product's attributes"
    );
}

#[test]
fn the_wire_form_carries_no_id_for_a_provider_to_forge() {
    let user = ScimUser::new("alice@acme.example", "alice@acme.example");
    let wire = serde_json::to_value(&user).unwrap();

    assert_eq!(wire["externalId"], "alice@acme.example");
    assert_eq!(wire["userName"], "alice@acme.example");
    assert_eq!(
        wire["schemas"][0],
        "urn:ietf:params:scim:schemas:core:2.0:User"
    );
    assert_eq!(wire["meta"]["resourceType"], "User");
    assert!(
        wire.get("id").is_none(),
        "the id is computed from externalId, so there is no field to forge"
    );
    assert!(
        wire.get("tenant").is_none(),
        "the tenant comes from the token, never from the body"
    );
}
