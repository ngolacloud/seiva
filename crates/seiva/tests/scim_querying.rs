//! The read side: what a `filter` may ask, and what a page may cost.
//!
//! Everything here is about a read the caller controls. A provisioning token is
//! authenticated, so none of these requests look suspicious; the only thing
//! standing between one and a directory dump is the cap, and the only thing
//! standing between one and an existence oracle is the allowlist.

#![cfg(all(feature = "scim", feature = "testing"))]

use seiva::scim::query::{QueryError, LIST_RESPONSE_SCHEMA};
use seiva::scim::testing::InMemoryDirectorySink;
use seiva::scim::{
    paginate, ListQuery, ListResponse, Provisioner, ResourceKind, ScimFilter, ScimGroup, ScimUser,
    DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE,
};

/// A default above the cap would mean a caller who asks for nothing gets more
/// than a caller who asks for everything. Checked at compile time, because it is
/// a property of two constants and not of any run.
const _: () = assert!(DEFAULT_PAGE_SIZE <= MAX_PAGE_SIZE);

fn user(external_id: &str) -> ScimUser {
    ScimUser::new(external_id, external_id)
}

async fn directory_of(count: usize, tenant: Option<&str>) -> InMemoryDirectorySink {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), tenant);
    for n in 0..count {
        let mut u = user(&format!("user-{n:04}@acme.example"));
        u.tenant = tenant.map(ToOwned::to_owned);
        provisioner.provision_user(&u).await.expect("provision");
    }
    sink
}

// ---------------------------------------------------------------------------
// The cap.
// ---------------------------------------------------------------------------

#[test]
fn a_caller_cannot_ask_for_an_unbounded_page() {
    let query = ListQuery::parse(ResourceKind::User, None, None, Some("1000000")).expect("parses");
    assert_eq!(
        query.count(),
        MAX_PAGE_SIZE,
        "one ?count=1000000 would otherwise be a directory dump from an \
         authenticated, unsuspicious caller"
    );
}

#[test]
fn a_caller_that_names_no_count_gets_a_page_and_not_everything() {
    let query = ListQuery::all(ResourceKind::User);
    assert_eq!(query.count(), DEFAULT_PAGE_SIZE);

    let parsed = ListQuery::parse(ResourceKind::User, None, None, None).expect("parses");
    assert_eq!(parsed.count(), DEFAULT_PAGE_SIZE);
}

#[tokio::test]
async fn the_cap_holds_against_a_directory_larger_than_it() {
    let sink = directory_of(MAX_PAGE_SIZE + 25, None).await;
    let query = ListQuery::parse(ResourceKind::User, None, None, Some("100000")).expect("parses");
    let page = sink.list_users(None, &query);

    assert_eq!(
        page.total_results,
        MAX_PAGE_SIZE + 25,
        "the true size is reported"
    );
    assert_eq!(page.items_per_page, MAX_PAGE_SIZE, "the page is capped");
    assert_eq!(page.resources.len(), MAX_PAGE_SIZE);
    assert_eq!(page.schemas, vec![LIST_RESPONSE_SCHEMA.to_owned()]);
}

// ---------------------------------------------------------------------------
// The clamps the RFC prescribes.
// ---------------------------------------------------------------------------

#[test]
fn the_rfc_clamps_are_clamps_and_not_refusals() {
    // §3.4.2.4: a startIndex below 1 is read as 1, a negative count as 0. A
    // provider that sends startIndex=0 is not attacking anything.
    for raw in ["0", "-1", "-99999"] {
        let query = ListQuery::parse(ResourceKind::User, None, Some(raw), None).expect(raw);
        assert_eq!(query.start_index(), 1, "startIndex={raw}");
        assert_eq!(query.offset(), 0);
    }
    for raw in ["-1", "-1000"] {
        let query = ListQuery::parse(ResourceKind::User, None, None, Some(raw)).expect(raw);
        assert_eq!(query.count(), 0, "count={raw}");
    }
}

#[test]
fn a_parameter_that_is_not_a_number_is_refused_and_says_which() {
    let error =
        ListQuery::parse(ResourceKind::User, None, Some("first"), None).expect_err("not a number");
    assert!(
        matches!(&error, QueryError::NotANumber { parameter, .. } if *parameter == "startIndex"),
        "{error}"
    );
    assert_eq!(error.scim_type(), "invalidValue");

    let error =
        ListQuery::parse(ResourceKind::User, None, None, Some("all")).expect_err("not a number");
    assert!(
        matches!(&error, QueryError::NotANumber { parameter, .. } if *parameter == "count"),
        "{error}"
    );
}

#[tokio::test]
async fn a_count_of_zero_answers_how_many_there_are_without_fetching_them() {
    let sink = directory_of(37, None).await;
    let query = ListQuery::parse(ResourceKind::User, None, None, Some("0")).expect("parses");
    let page = sink.list_users(None, &query);
    assert_eq!(page.total_results, 37);
    assert_eq!(page.items_per_page, 0);
    assert!(page.resources.is_empty());
}

#[tokio::test]
async fn a_start_index_past_the_end_is_an_empty_page_and_not_an_error() {
    let sink = directory_of(5, None).await;
    let query = ListQuery::parse(ResourceKind::User, None, Some("500"), None).expect("parses");
    let page = sink.list_users(None, &query);
    // A provider paging a directory that shrank underneath it has done nothing
    // wrong, and a 400 here would stop its whole sync.
    assert_eq!(page.total_results, 5);
    assert!(page.resources.is_empty());
    assert_eq!(page.start_index, 500);
}

// ---------------------------------------------------------------------------
// Paging through the whole directory.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paging_the_whole_directory_sees_everybody_exactly_once() {
    let total = 143;
    let sink = directory_of(total, None).await;

    let mut seen: Vec<String> = Vec::new();
    let mut start = 1;
    loop {
        let query = ListQuery::parse(
            ResourceKind::User,
            None,
            Some(&start.to_string()),
            Some("20"),
        )
        .expect("parses");
        let page = sink.list_users(None, &query);
        assert_eq!(page.total_results, total);
        if page.resources.is_empty() {
            break;
        }
        seen.extend(page.resources.iter().map(|u| u.external_id.clone()));
        start += page.items_per_page;
    }

    assert_eq!(seen.len(), total, "nobody was skipped");
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), total, "nobody was seen twice");
}

// ---------------------------------------------------------------------------
// The allowlist.
// ---------------------------------------------------------------------------

#[test]
fn the_filters_a_provider_reconciles_with_are_the_ones_that_work() {
    // Okta asks this before every create, to find out whether it already exists.
    let filter =
        ScimFilter::parse("userName eq \"ana@acme.example\"", ResourceKind::User).expect("parses");
    assert_eq!(filter.attribute(), "username");
    assert_eq!(filter.value(), "ana@acme.example");

    // Entra asks this.
    let filter =
        ScimFilter::parse("externalId eq \"abc-123\"", ResourceKind::User).expect("parses");
    assert_eq!(filter.attribute(), "externalid");

    // And either asks for the deactivated, with a bare boolean.
    let filter = ScimFilter::parse("active eq false", ResourceKind::User).expect("parses");
    assert_eq!(filter.value(), "false");

    let filter =
        ScimFilter::parse("displayName eq \"Engineering\"", ResourceKind::Group).expect("parses");
    assert_eq!(filter.attribute(), "displayname");
}

#[test]
fn an_attribute_off_the_allowlist_is_refused_and_named() {
    // Silently dropping the filter would return **everything** — the worst
    // possible answer to a query the caller meant to narrow — and honouring it
    // would turn the endpoint into an oracle that answers "does a user with this
    // email exist" for any address.
    for attribute in ["emails.value", "name.familyName", "displayName", "password"] {
        let error = ScimFilter::parse(&format!("{attribute} eq \"whatever\""), ResourceKind::User)
            .expect_err(attribute);
        assert!(
            matches!(error, QueryError::AttributeNotFilterable { .. }),
            "{attribute} reported {error}"
        );
        assert_eq!(error.scim_type(), "invalidFilter");
    }

    // The allowlist is per resource kind: `userName` is not a group attribute.
    let error = ScimFilter::parse("userName eq \"ana\"", ResourceKind::Group)
        .expect_err("not a group attribute");
    assert!(
        matches!(error, QueryError::AttributeNotFilterable { .. }),
        "{error}"
    );
}

#[test]
fn every_operator_and_shape_outside_the_subset_is_refused_rather_than_approximated() {
    for raw in [
        "userName pr",
        "userName co \"acme\"",
        "userName sw \"ana\"",
        "userName ne \"ana\"",
        "userName eq \"ana\" and active eq true",
        "userName eq \"ana\" or userName eq \"bo\"",
        "not (userName eq \"ana\")",
        "userName eq ana",
        "userName eq \"an\"a\"",
        "userName",
        "",
        "   ",
        "eq \"ana\"",
    ] {
        let error = ScimFilter::parse(raw, ResourceKind::User).expect_err(raw);
        assert!(
            matches!(
                error,
                QueryError::InvalidFilter(_) | QueryError::AttributeNotFilterable { .. }
            ),
            "{raw} reported {error}"
        );
    }
}

#[test]
fn the_allowlist_is_what_the_error_tells_the_caller() {
    let error = ScimFilter::parse("password eq \"x\"", ResourceKind::User).expect_err("refused");
    let message = error.to_string();
    for allowed in ResourceKind::User.filterable() {
        assert!(message.contains(allowed), "{message} should name {allowed}");
    }
}

// ---------------------------------------------------------------------------
// The filter against real resources.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_filter_finds_the_one_user_it_names_and_no_other() {
    let sink = directory_of(20, None).await;
    let query = ListQuery::parse(
        ResourceKind::User,
        Some("userName eq \"user-0007@acme.example\""),
        None,
        None,
    )
    .expect("parses");
    let page = sink.list_users(None, &query);
    assert_eq!(page.total_results, 1, "totalResults is the filtered size");
    assert_eq!(page.resources.len(), 1);
    assert_eq!(page.resources[0].external_id, "user-0007@acme.example");
}

#[tokio::test]
async fn a_user_name_filter_is_case_insensitive_so_a_provider_finds_its_own_user() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    let mut stored = ScimUser::new("abc-123", "Ana@Acme.Example");
    stored.tenant = None;
    provisioner
        .provision_user(&stored)
        .await
        .expect("provision");

    // SCIM makes `userName` case-insensitive for uniqueness. A provider that
    // stored `Ana@` and asks for `ana@` must find its own user, or it creates a
    // duplicate on every sync cycle.
    let query = ListQuery::parse(
        ResourceKind::User,
        Some("userName eq \"ana@acme.example\""),
        None,
        None,
    )
    .expect("parses");
    assert_eq!(sink.list_users(None, &query).total_results, 1);
}

#[tokio::test]
async fn an_external_id_filter_is_case_sensitive_because_it_is_the_providers_own_key() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    provisioner
        .provision_user(&ScimUser::new("ABC-123", "ana@acme.example"))
        .await
        .expect("provision");

    let exact = ListQuery::parse(
        ResourceKind::User,
        Some("externalId eq \"ABC-123\""),
        None,
        None,
    )
    .expect("parses");
    assert_eq!(sink.list_users(None, &exact).total_results, 1);

    let folded = ListQuery::parse(
        ResourceKind::User,
        Some("externalId eq \"abc-123\""),
        None,
        None,
    )
    .expect("parses");
    assert_eq!(
        sink.list_users(None, &folded).total_results,
        0,
        "folding the case here would make two distinct provider keys one identity"
    );
}

#[tokio::test]
async fn an_active_filter_separates_the_deprovisioned() {
    let sink = InMemoryDirectorySink::new();
    let provisioner = Provisioner::new(sink.clone(), None);
    for n in 0..4 {
        provisioner
            .provision_user(&user(&format!("u{n}")))
            .await
            .expect("provision");
    }
    provisioner
        .deprovision_user("u1")
        .await
        .expect("deprovision");

    let gone =
        ListQuery::parse(ResourceKind::User, Some("active eq false"), None, None).expect("parses");
    let page = sink.list_users(None, &gone);
    assert_eq!(page.total_results, 1);
    assert_eq!(page.resources[0].external_id, "u1");

    let live =
        ListQuery::parse(ResourceKind::User, Some("active eq true"), None, None).expect("parses");
    assert_eq!(sink.list_users(None, &live).total_results, 3);
}

// ---------------------------------------------------------------------------
// The scope. The reason this module exists at all.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_filter_cannot_reach_another_tenants_user() {
    let sink = InMemoryDirectorySink::new();
    Provisioner::new(sink.clone(), Some("acme"))
        .provision_user(
            &ScimUser::new("ana@shared.example", "ana@shared.example").in_tenant("acme"),
        )
        .await
        .expect("provision");
    Provisioner::new(sink.clone(), Some("globex"))
        .provision_user(
            &ScimUser::new("bo@shared.example", "bo@shared.example").in_tenant("globex"),
        )
        .await
        .expect("provision");
    assert_eq!(sink.user_count(), 2, "one directory, two organisations");

    let hunting = ListQuery::parse(
        ResourceKind::User,
        Some("userName eq \"bo@shared.example\""),
        None,
        None,
    )
    .expect("parses");

    // Acme's provisioning token asking about Globex's user. Answering would make
    // the endpoint an oracle for "is this person a customer of yours" — ADR
    // 0019's fail-closed rule applied to the read side.
    assert_eq!(sink.list_users(Some("acme"), &hunting).total_results, 0);
    assert_eq!(sink.list_users(Some("globex"), &hunting).total_results, 1);

    // And an unfiltered list does not spill either.
    let everything = ListQuery::all(ResourceKind::User);
    assert_eq!(sink.list_users(Some("acme"), &everything).total_results, 1);
    assert_eq!(
        sink.list_users(None, &everything).total_results,
        0,
        "the single-tenant view sees only resources that carry no tenant"
    );
}

#[tokio::test]
async fn a_group_list_is_scoped_the_same_way() {
    let sink = InMemoryDirectorySink::new();
    Provisioner::new(sink.clone(), Some("acme"))
        .provision_group(&ScimGroup::new("acme-eng", "Engineering").in_tenant("acme"))
        .await
        .expect("provision");
    Provisioner::new(sink.clone(), Some("globex"))
        .provision_group(&ScimGroup::new("globex-eng", "Engineering").in_tenant("globex"))
        .await
        .expect("provision");

    // Two organisations, the same display name. The filter must find each one
    // its own.
    let query = ListQuery::parse(
        ResourceKind::Group,
        Some("displayName eq \"Engineering\""),
        None,
        None,
    )
    .expect("parses");
    let acme = sink.list_groups(Some("acme"), &query);
    assert_eq!(acme.total_results, 1);
    assert_eq!(acme.resources[0].external_id, "acme-eng");
    let globex = sink.list_groups(Some("globex"), &query);
    assert_eq!(globex.total_results, 1);
    assert_eq!(globex.resources[0].external_id, "globex-eng");
    assert_eq!(sink.list_groups(None, &query).total_results, 0);
}

#[tokio::test]
async fn two_tenants_sharing_an_external_id_collapse_into_one_row() {
    // Measured, and written down rather than worked around: the derived id does
    // not include the tenant, and `DirectorySink::find_user` /
    // `set_user_active` are keyed on that id alone — the port has no way to say
    // *which* tenant's row. A sink that is one map therefore cannot hold both,
    // and the second push overwrites the first.
    //
    // ADR 0039's Decision says two organisations get "the same derived id in two
    // separate directories", which quietly requires the product to partition its
    // storage outside the port. This test pins what happens when it does not, so
    // the gap is visible in the suite rather than only in an argument.
    let sink = InMemoryDirectorySink::new();
    Provisioner::new(sink.clone(), Some("acme"))
        .provision_user(&ScimUser::new("shared-key", "ana@acme.example").in_tenant("acme"))
        .await
        .expect("provision");
    Provisioner::new(sink.clone(), Some("globex"))
        .provision_user(&ScimUser::new("shared-key", "bo@globex.example").in_tenant("globex"))
        .await
        .expect("provision");

    assert_eq!(sink.user_count(), 1, "one id, one row");
    let everything = ListQuery::all(ResourceKind::User);
    assert_eq!(
        sink.list_users(Some("acme"), &everything).total_results,
        0,
        "acme's user is gone, and acme is not told"
    );
    assert_eq!(
        sink.list_users(Some("globex"), &everything).total_results,
        1
    );
}

// ---------------------------------------------------------------------------
// The envelope.
// ---------------------------------------------------------------------------

#[test]
fn the_envelope_reports_what_was_returned_and_not_what_was_asked() {
    let items: Vec<u32> = (0..10).collect();
    let query = ListQuery::parse(ResourceKind::User, None, Some("9"), Some("100")).expect("parses");
    let page = paginate(&items, &query);
    assert_eq!(page.total_results, 10);
    assert_eq!(page.start_index, 9);
    assert_eq!(
        page.items_per_page, 2,
        "two left from index 9, not the 100 asked"
    );
    assert_eq!(page.resources, vec![8, 9]);
}

#[test]
fn the_list_response_serialises_with_the_names_the_rfc_uses() {
    let page = ListResponse::new(3, 1, vec![user("ana")]);
    let json = serde_json::to_value(&page).expect("serialises");
    assert_eq!(json["schemas"][0], LIST_RESPONSE_SCHEMA);
    assert_eq!(json["totalResults"], 3);
    assert_eq!(json["startIndex"], 1);
    assert_eq!(json["itemsPerPage"], 1);
    assert!(
        json["Resources"].is_array(),
        "capitalised, as the RFC spells it"
    );
}
