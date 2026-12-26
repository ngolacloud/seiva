//! The models the compiled SQL is about.
#![allow(dead_code)]

use seiva::orm::field::ForeignKey;
use seiva::orm::types::{DateTime, Decimal, Utc};
use seiva::orm::Model;

/// A customer of the platform.
#[derive(Model, Debug, Clone)]
#[model(table = "tenants", ordering = "-created_at")]
pub struct Tenant {
    #[field(primary_key)]
    pub id: i64,
    /// The short name used in URLs and on the command line.
    #[field(unique, index, max_length = 63)]
    pub slug: String,
    #[field(max_length = 200)]
    pub name: String,
    #[field(auto_now_add)]
    pub created_at: DateTime<Utc>,
}

/// A billing plan.
#[derive(Model, Debug, Clone)]
#[model(table = "plans", ordering = "code")]
pub struct Plan {
    #[field(primary_key)]
    pub id: i64,
    #[field(unique, max_length = 32)]
    pub code: String,
    #[field(max_length = 120)]
    pub name: String,
    /// A `Decimal`, not an `f64`: a monthly price that loses a cent to binary
    /// rounding is a billing defect, and `NUMERIC` is what PostgreSQL offers to
    /// prevent it.
    pub monthly_price: Decimal,
}

/// An application a tenant runs.
#[derive(Model, Debug, Clone)]
#[model(table = "applications", ordering = "-created_at", tenant_scoped)]
pub struct Application {
    #[field(primary_key)]
    pub id: i64,
    /// `related_name = "apps"` is what makes `Count("apps")` work from the
    /// `Tenant` side, and what the reverse lookup in the registry resolves.
    #[field(foreign_key = "Tenant", on_delete = "cascade", related_name = "apps")]
    pub tenant: ForeignKey<Tenant>,
    #[field(
        foreign_key = "Plan",
        on_delete = "restrict",
        related_name = "applications"
    )]
    pub plan: ForeignKey<Plan>,
    #[field(index, max_length = 63)]
    pub name: String,
    #[field(auto_now_add)]
    pub created_at: DateTime<Utc>,
}

/// One rollout of an application.
#[derive(Model, Debug, Clone)]
#[model(table = "deployments", ordering = "-created_at")]
pub struct Deployment {
    #[field(primary_key)]
    pub id: i64,
    #[field(
        foreign_key = "Application",
        on_delete = "cascade",
        related_name = "deployments"
    )]
    pub app: ForeignKey<Application>,
    pub replicas: i64,
    #[field(max_length = 20)]
    pub status: String,
    /// Free-form rollout settings. `JSONB`, because nothing queries inside it.
    pub config: serde_json::Value,
    #[field(auto_now_add)]
    pub created_at: DateTime<Utc>,
    /// Refreshed on every write, including by a `QuerySet::update` that does not
    /// mention it.
    #[field(auto_now)]
    pub updated_at: DateTime<Utc>,
}

/// A natural key, a composite `UNIQUE` and a `CHECK`.
#[derive(Model, Debug, Clone)]
#[model(
    table = "products",
    unique_together = "category, name",
    check = "price >= 0"
)]
pub struct Product {
    /// The stock-keeping unit — the natural key, so no surrogate `id`. A `TEXT`
    /// PK, caller-supplied, not a serial.
    #[field(primary_key, max_length = 40)]
    pub sku: String,
    #[field(max_length = 60)]
    pub category: String,
    #[field(max_length = 120)]
    pub name: String,
    pub price: Decimal,
}
