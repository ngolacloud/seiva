//! Application layer of the `accounts` module: the `AccountsService` (whose
//! inherent `create_user`/`get_user` run the use cases under the caller's tenant
//! [`Scope`]), the `CredentialRepository` outbound port, and the create/get use
//! cases.
//!
//! Depends on `domain`, its own `facade` (DTOs + trait) and `seiva-core`. It names no
//! `seiva::` item — the framework coupling is
//! the facade's concern (ADR 0003). The service consumes the framework's
//! cross-cutting ports (`UnitOfWork`, `IdGenerator`, `EventPublisher`,
//! `PasswordHasher`) through `seiva-core`. It hashes the plaintext password through that
//! last port, which the composition fills with Argon2id (`seiva::auth`), so the domain and the repository only ever see the PHC hash.

#![forbid(unsafe_code)]
#![allow(async_fn_in_trait)]

use accounts_domain::{DomainError, User};
// Re-export the repository port from the domain (classic DDD — the interface
// lives in the domain, ADR 0003), so `infrastructure` and `interface` can keep
// importing it from the application.
pub use accounts_domain::{CredentialRepository, RepositoryError};
use accounts_facade::{CreateUser, GetUser, UserDto, UserError};
use seiva_core::password::{PasswordPolicy, PasswordRefusal};
use seiva_core::ports::{
    BoxError, EventPublisher, IdGenerator, PasswordHasher, PortResult, Scope, UnitOfWork,
};

/// An application-level failure that is not a domain-rule violation.
///
/// Kept small (unit variants, no owned payload) so a `Result<_, AccountsError>`
/// stays well under clippy's `result_large_err` threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountsError {
    /// A user with the requested username already exists.
    UsernameTaken,
    /// No user exists with the requested username.
    NotFound,
}

impl std::fmt::Display for AccountsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccountsError::UsernameTaken => write!(f, "username already taken"),
            AccountsError::NotFound => write!(f, "user not found"),
        }
    }
}

impl std::error::Error for AccountsError {}

/// The application service. It runs the use cases (under the caller's tenant
/// [`Scope`]) and maps the domain entity to the secret-free DTO, exposing them as
/// inherent `create_user`/`get_user` methods. It does NOT implement the
/// [`Accounts`](accounts_facade::Accounts) facade itself: that trait carries the
/// HTTP `&Ctx`, which this layer must not name (it is transport-free, ADR 0003).
/// The interface implements the facade, derives the `Scope` from the `&Ctx`, and
/// delegates here.
pub struct AccountsService<R, G, U, E, H> {
    /// The credential repository (outbound port).
    pub repository: R,
    /// The identifier generator.
    pub ids: G,
    /// The transaction boundary.
    pub uow: U,
    /// The domain-event publisher.
    pub events: E,
    /// The password hasher: Argon2id outside a test.
    pub hasher: H,
}

impl<R, G, U, E, H> AccountsService<R, G, U, E, H>
where
    R: CredentialRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
    H: PasswordHasher,
{
    async fn create_user_uc(&self, scope: Scope, cmd: CreateUser) -> PortResult<UserDto> {
        // The rules for a new password. They are checked here, where the plaintext still
        // is: the domain only ever sees the hash.
        PasswordPolicy::default()
            .check(&cmd.password, &[&cmd.username])
            .map_err(BoxError::from)?;

        // Hash the plaintext BEFORE building the entity: the domain and the
        // repository only ever see the PHC string, never the password.
        let password_hash = self.hasher.hash(&cmd.password).map_err(BoxError::from)?;

        // Validate in the domain (non-empty/bounded username, present
        // credential) before opening a transaction.
        let id = u128::from_be_bytes(self.ids.new_id().0);
        let user = User::new(id, cmd.username, password_hash).map_err(BoxError::from)?;

        // The event payload is a JSON envelope — the outbox relay
        // parses the bytes as JSON, so a non-JSON payload would never be
        // delivered. It carries the
        // public identity only (id + username), never the credential.
        let event = serde_json::to_vec(&serde_json::json!({
            "id": user.id.to_string(),
            "username": user.username.clone(),
        }))
        .map_err(BoxError::from)?;

        // One transaction per use case (scope-based UnitOfWork, ADR 0004): the
        // duplicate check, the save AND the event publish run inside it, so with
        // the sqlx layer the event lands in the transactional outbox in the
        // SAME transaction as the business change — they commit together or not
        // at all. On a duplicate the body returns `Err`, so nothing is saved and
        // the transaction rolls back. The `scope` is the caller's tenant (SG1):
        // the gateway binds it so the duplicate check and the save see only that
        // tenant's rows, and the insert lands under it — the application never
        // names the tenant, and a forgotten scope fails closed at the gateway.
        self.uow
            .transaction(scope, || async {
                if self
                    .repository
                    .find_by_username(&user.username)
                    .await?
                    .is_some()
                {
                    return Err(BoxError::from(AccountsError::UsernameTaken));
                }
                self.repository.save(&user).await?;
                self.events.publish("accounts.user_created", &event).await
            })
            .await?;

        // The DTO carries no secret: only the id and the username cross the
        // boundary, never `user.password_hash`.
        Ok(UserDto {
            id: user.id,
            username: user.username,
        })
    }

    async fn get_user_uc(&self, scope: Scope, username: String) -> PortResult<UserDto> {
        // The read runs under the caller's tenant `scope` too (SG1): the gateway
        // binds it so `find_by_username` can only resolve a row belonging to that
        // tenant — a read is one (read-only) transaction, exactly like the write.
        self.uow
            .transaction(scope, || async {
                let user = self
                    .repository
                    .find_by_username(&username)
                    .await?
                    .ok_or_else(|| BoxError::from(AccountsError::NotFound))?;
                Ok(UserDto {
                    id: user.id,
                    username: user.username,
                })
            })
            .await
    }

    /// Creates a user under `scope` (the caller's tenant), mapping the internal
    /// error to the contract's [`UserError`] variant (see [`to_user_error`]) — an
    /// infrastructure detail never crosses the module boundary.
    ///
    /// This is an INHERENT method, not the [`Accounts`](accounts_facade::Accounts)
    /// facade: the facade carries the HTTP `&Ctx`, which the application must not
    /// name (it stays transport-free). The interface implements the facade, derives
    /// the [`Scope`] from the `&Ctx` and calls this.
    pub async fn create_user(&self, scope: Scope, cmd: CreateUser) -> Result<UserDto, UserError> {
        self.create_user_uc(scope, cmd).await.map_err(to_user_error)
    }

    /// Looks a user up by username under `scope` (the caller's tenant), mapping the
    /// internal error to [`UserError`]. See [`create_user`](Self::create_user) on
    /// why this is inherent and takes a `Scope`, not a `Ctx`.
    pub async fn get_user(&self, scope: Scope, query: GetUser) -> Result<UserDto, UserError> {
        self.get_user_uc(scope, query.username)
            .await
            .map_err(to_user_error)
    }
}

/// Maps a use case's port error to the contract's [`UserError`], by type:
///
/// - [`AccountsError`] → [`UserError::NotFound`] / [`UserError::UsernameTaken`];
/// - [`DomainError`] (a broken domain rule) → [`UserError::Invalid`], whose text the
///   domain chose for the caller;
/// - [`PasswordRefusal`] (the policy for a new password) → [`UserError::Invalid`] too:
///   its text says what to change and never repeats the password;
/// - anything else (the repository, the transaction, password hashing) →
///   [`UserError::Internal`]. Its cause is logged here and NOT carried in the
///   error, so a database or hashing message never reaches the client (OWASP
///   API8).
pub fn to_user_error(err: BoxError) -> UserError {
    if let Some(app) = err.downcast_ref::<AccountsError>() {
        return match app {
            AccountsError::NotFound => UserError::NotFound,
            AccountsError::UsernameTaken => UserError::UsernameTaken,
        };
    }
    if let Some(rule) = err.downcast_ref::<DomainError>() {
        return UserError::Invalid(rule.to_string());
    }
    if let Some(refusal) = err.downcast_ref::<PasswordRefusal>() {
        return UserError::Invalid(refusal.to_string());
    }
    tracing::error!(error = %err, "accounts: internal error mapped to 500");
    UserError::Internal
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva_core::testing::{
        FakePasswordHasher, InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator,
        TxOutcome,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeRepo {
        users: Mutex<HashMap<String, User>>,
    }

    impl FakeRepo {
        fn get(&self, username: &str) -> Option<User> {
            self.users.lock().unwrap().get(username).cloned()
        }

        fn len(&self) -> usize {
            self.users.lock().unwrap().len()
        }
    }

    impl CredentialRepository for FakeRepo {
        async fn save(&self, user: &User) -> Result<(), RepositoryError> {
            self.users
                .lock()
                .unwrap()
                .insert(user.username.clone(), user.clone());
            Ok(())
        }

        async fn find_by_username(&self, username: &str) -> Result<Option<User>, RepositoryError> {
            Ok(self.users.lock().unwrap().get(username).cloned())
        }
    }

    fn service() -> AccountsService<
        FakeRepo,
        SequenceIdGenerator,
        InMemoryUnitOfWork,
        RecordingEventPublisher,
        FakePasswordHasher,
    > {
        AccountsService {
            repository: FakeRepo::default(),
            ids: SequenceIdGenerator::new(),
            uow: InMemoryUnitOfWork::new(),
            events: RecordingEventPublisher::new(),
            hasher: FakePasswordHasher,
        }
    }

    fn cmd(username: &str, password: &str) -> CreateUser {
        CreateUser {
            username: username.into(),
            password: password.into(),
        }
    }

    /// A tenant scope for the use case under test. The in-memory `UnitOfWork`
    /// ignores it (it has no tenant table), so these tests assert the use case
    /// wiring; `seiva::orm` proves the tenant binding against PostgreSQL.
    fn scope() -> Scope {
        Scope::tenant("acme").expect("a non-empty tenant")
    }

    #[tokio::test]
    async fn create_persists_commits_and_emits() {
        let svc = service();
        let dto = svc
            .create_user(scope(), cmd("alice", "correct horse battery staple"))
            .await
            .unwrap();

        assert_eq!(dto.id, 1);
        assert_eq!(dto.username, "alice");
        assert_eq!(svc.repository.len(), 1);
        assert_eq!(svc.uow.outcomes(), [TxOutcome::Committed]);
        assert_eq!(svc.events.topics(), ["accounts.user_created"]);
    }

    #[tokio::test]
    async fn stored_credential_is_what_the_hasher_made_never_the_plaintext() {
        let svc = service();
        svc.create_user(scope(), cmd("alice", "correct horse battery staple"))
            .await
            .unwrap();

        let stored = svc.repository.get("alice").expect("user was saved");
        // The plaintext was never persisted: the stored credential is what the hasher
        // port returned. That the real one is Argon2id is proved in `interface`, which
        // binds it.
        assert_ne!(stored.password_hash, "correct horse battery staple");
        // The stored hash verifies the right password and rejects a wrong one.
        let hasher = FakePasswordHasher;
        assert!(hasher
            .verify("correct horse battery staple", &stored.password_hash)
            .unwrap());
        assert!(!hasher
            .verify("wrong-password", &stored.password_hash)
            .unwrap());
    }

    #[tokio::test]
    async fn dto_carries_no_secret() {
        let svc = service();
        let dto = svc
            .create_user(scope(), cmd("alice", "correct horse battery staple"))
            .await
            .unwrap();

        // The DTO structurally cannot hold a secret (no password/hash field).
        // Prove the returned value equals the public projection exactly, and
        // that the plaintext does not appear in any of its fields.
        assert_eq!(
            dto,
            UserDto {
                id: 1,
                username: "alice".into(),
            }
        );
        assert_ne!(dto.username, "correct horse battery staple");
    }

    #[tokio::test]
    async fn duplicate_username_is_rejected() {
        let svc = service();
        svc.create_user(scope(), cmd("alice", "correct horse battery staple"))
            .await
            .unwrap();

        let err = svc
            .create_user(scope(), cmd("alice", "a different long passphrase"))
            .await;
        assert!(err.is_err());
        assert_eq!(err.unwrap_err(), UserError::UsernameTaken);

        // Only the first user was saved; the duplicate rolled back.
        assert_eq!(svc.repository.len(), 1);
        assert_eq!(
            svc.uow.outcomes(),
            [TxOutcome::Committed, TxOutcome::RolledBack]
        );
        // Exactly one creation event was emitted (none for the rejected dup).
        assert_eq!(svc.events.topics(), ["accounts.user_created"]);
    }

    #[tokio::test]
    async fn invalid_username_is_rejected_by_the_domain_rule() {
        let svc = service();
        let err = svc
            .create_user(scope(), cmd("   ", "correct horse battery staple"))
            .await;
        assert!(err.is_err());
        // Nothing was committed or emitted when the rule rejected the command.
        assert_eq!(svc.repository.len(), 0);
        assert!(svc.uow.outcomes().is_empty());
        assert_eq!(svc.events.topics(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_weak_password_is_refused_before_anything_is_stored() {
        let svc = service();
        for weak in ["hunter2", "Password123456789", "alice1234567890"] {
            let err = svc.create_user(scope(), cmd("alice", weak)).await;
            assert!(
                matches!(&err, Err(UserError::Invalid(why)) if why.starts_with("password")),
                "{weak}: {err:?}"
            );
        }
        assert_eq!(svc.repository.len(), 0);
        assert!(svc.uow.outcomes().is_empty());
    }

    #[tokio::test]
    async fn get_user_returns_the_dto_or_not_found() {
        let svc = service();
        svc.create_user(scope(), cmd("alice", "correct horse battery staple"))
            .await
            .unwrap();

        let dto = svc
            .get_user(
                scope(),
                GetUser {
                    username: "alice".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(dto.username, "alice");

        let missing = svc
            .get_user(
                scope(),
                GetUser {
                    username: "nobody".into(),
                },
            )
            .await;
        assert_eq!(missing.unwrap_err(), UserError::NotFound);
    }

    #[test]
    fn an_infrastructure_error_becomes_a_detail_free_internal_error() {
        // A repository/hashing failure must not reach the client: it maps to
        // `Internal`, and the `Problem` the controller renders carries a generic
        // detail with status 500 — never the database text (OWASP API8).
        let leaked = "relation \"users\" does not exist (SQLSTATE 42P01)";
        let err = to_user_error(BoxError::from(leaked));
        assert_eq!(err, UserError::Internal);

        let problem = seiva_core::wire::Problem::from(err);
        assert_eq!(problem.status.as_u16(), 500);
        let rendered = problem.to_json().to_string();
        assert!(
            !rendered.contains("SQLSTATE"),
            "internal detail leaked: {rendered}"
        );
    }

    #[test]
    fn known_failures_map_to_their_own_variant() {
        assert_eq!(
            to_user_error(BoxError::from(AccountsError::NotFound)),
            UserError::NotFound
        );
        assert_eq!(
            to_user_error(BoxError::from(AccountsError::UsernameTaken)),
            UserError::UsernameTaken
        );
        assert!(matches!(
            to_user_error(BoxError::from(DomainError::EmptyUsername)),
            UserError::Invalid(msg) if msg.contains("username")
        ));
    }
}
