//! The gateway: the stages around every model call, in a fixed order.
//!
//! ```text
//! Identify → Authorize → Budget.reserve → Mask → Guard.input
//!         → model (the route)
//!         → Guard.output → Unmask → Budget.settle → Audit
//! ```
//!
//! The order is a correctness invariant (masking before anything leaves, the
//! budget held before the spend, the audit last so it records the outcome), so it
//! is fixed here and asserted by a test; what each stage does is pluggable. Every
//! stage fails closed, and every outcome — refusals included — is audited.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::sync::Arc;

use crate::identity::Principal;
use crate::llm::{
    ChatRequest, ChatResponse, Content, Embedder, Embeddings, EventStream, LlmError, Residency,
    Route, RouteKind, Router, StopReason, StreamEvent, Usage,
};
use async_trait::async_trait;
use futures_util::{FutureExt, StreamExt};
use seiva_core::ports::{AuditEntry, AuditSink};
use tracing::Instrument;

use crate::ai_gateway::budget::{BudgetError, BudgetKey, BudgetScope, BudgetStore, Reservation};
use crate::ai_gateway::detect::{self, Detector};
use crate::ai_gateway::error::GatewayError;
use crate::ai_gateway::guard::{
    label_untrusted, request_chars, CredentialLeak, GuardContext, Guardrail, StreamCheck, Verdict,
};
use crate::ai_gateway::mask::{unmask_response, Masker, Vault};

/// Who is calling: the authenticated principal (ADR 0006) and, if the product
/// knows it, the caller's area (department) and the request's correlation id.
#[derive(Debug, Clone)]
pub struct Caller {
    /// The principal, as the transport's authentication produced it.
    pub principal: Principal,
    /// The caller's area, for residency and budget.
    pub area: Option<String>,
    /// The request id, for the audit record.
    pub request_id: Option<String>,
}

impl Caller {
    /// A caller with no area and no request id.
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            area: None,
            request_id: None,
        }
    }

    /// The caller works in `area`.
    #[must_use]
    pub fn in_area(mut self, area: impl Into<String>) -> Self {
        self.area = Some(area.into());
        self
    }

    /// Correlate the audit record with `id`.
    #[must_use]
    pub fn with_request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }
}

/// What to do with a credential found in a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialPolicy {
    /// Refuse the request (OWASP LLM07). The default.
    #[default]
    Refuse,
    /// Mask it like personal data.
    Mask,
}

/// Who gets the original values back in the answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RevealPolicy {
    /// The caller: every masked value came from the caller's own request. The
    /// default.
    #[default]
    Caller,
    /// Only a caller holding this permission; others see the placeholders.
    Requires(String),
    /// Nobody: the answer keeps the placeholders.
    Never,
}

/// Whether a failed audit write withholds the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuditMode {
    /// The answer is withheld when the record cannot be written. The default.
    #[default]
    Required,
    /// The answer goes out; the failure is logged.
    BestEffort,
}

/// A gateway stage, as recorded in [`CallReport::stages`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// The caller is authenticated.
    Identify,
    /// The caller may use the route, its tools and its residency.
    Authorize,
    /// Units held in every budget.
    BudgetReserve,
    /// Sensitive values replaced, untrusted content labelled.
    Mask,
    /// Input guardrails passed.
    GuardInput,
    /// The model answered.
    Model,
    /// Output guardrails passed.
    GuardOutput,
    /// Placeholders restored (or kept, by the reveal policy).
    Unmask,
    /// The real usage counted.
    BudgetSettle,
    /// The record written.
    Audit,
}

/// What happened in one call, for the caller and for tests.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CallReport {
    /// The stages that ran, in order.
    pub stages: Vec<Stage>,
    /// How many distinct values were masked, per label.
    pub masked: BTreeMap<String, usize>,
    /// Whether tool output was labelled as untrusted.
    pub untrusted_labelled: bool,
    /// `provider/model` that answered.
    pub upstream: Option<String>,
    /// The model's usage.
    pub usage: Usage,
    /// The units held before the call.
    pub reserved: u64,
    /// The units counted against the budget when the call settled: the model's
    /// usage, and for any part of it the provider did not report — or for a
    /// call that failed after it went out — the hold.
    pub charged: u64,
}

/// A gated answer.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Gated {
    /// The answer, unmasked by the reveal policy.
    pub response: ChatResponse,
    /// What happened.
    pub report: CallReport,
}

/// Gated vectors.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GatedEmbeddings {
    /// One vector per input, in order, with the provider's usage and upstream.
    pub embeddings: Embeddings,
    /// What happened.
    pub report: CallReport,
}

/// The gateway as an [`Embedder`] for one caller: `model` is an embedding route,
/// and every call goes through [`Gateway::embed`]. What an ingestor or a retriever
/// holds when it runs in the same process as the gateway.
///
/// A refusal becomes [`LlmError::Status`] with the server shape's status
/// ([`GatewayError::http_status`]), so the in-process and the remote gateway look
/// the same to the code that embeds.
#[derive(Clone)]
pub struct GatewayEmbedder {
    gateway: Gateway,
    caller: Caller,
}

#[async_trait]
impl Embedder for GatewayEmbedder {
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Embeddings, LlmError> {
        match self
            .gateway
            .embed(&self.caller, model, inputs.to_vec())
            .await
        {
            Ok(gated) => Ok(gated.embeddings),
            Err(e) => Err(e.into_llm_error()),
        }
    }
}

/// The gateway could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot build the gateway: {0}")]
pub struct BuildError(String);

struct Inner {
    router: Router,
    masker: Masker,
    guards: Vec<Arc<dyn Guardrail>>,
    /// The product's guardrails that judge a streamed answer by its prefix
    /// ([`StreamCheck::Prefix`]); empty when a stream is held back whole.
    prefix_guards: Vec<Arc<dyn Guardrail>>,
    /// A guardrail judges only whole answers ([`StreamCheck::WholeAnswer`]): a
    /// stream is held back whole until the output guards passed.
    hold_streams: bool,
    budget: Arc<dyn BudgetStore>,
    audit: Arc<dyn AuditSink>,
    tools: HashMap<String, String>,
    any_tool: Option<String>,
    in_country_areas: HashSet<String>,
    mask_in_country: bool,
    credentials: CredentialPolicy,
    reveal: RevealPolicy,
    audit_mode: AuditMode,
    store_masked_text: bool,
}

/// The gateway. Cheap to clone.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

/// Builds a [`Gateway`]. A budget store and an audit sink are required: a
/// gateway without them could not meter or record, so it is not built.
pub struct GatewayBuilder {
    router: Router,
    detectors: Vec<Arc<dyn Detector>>,
    guards: Vec<Arc<dyn Guardrail>>,
    budget: Option<Arc<dyn BudgetStore>>,
    audit: Option<Arc<dyn AuditSink>>,
    tools: HashMap<String, String>,
    any_tool: Option<String>,
    in_country_areas: HashSet<String>,
    mask_in_country: bool,
    credentials: CredentialPolicy,
    reveal: RevealPolicy,
    audit_mode: AuditMode,
    store_masked_text: bool,
}

impl GatewayBuilder {
    /// Add a detector after the built-in ones.
    #[must_use]
    pub fn detector(mut self, detector: Arc<dyn Detector>) -> Self {
        self.detectors.push(detector);
        self
    }

    /// Replace every detector, built-ins included (the credential detector too:
    /// keep [`detect::builtin`]'s first entry if the credential rules should hold).
    #[must_use]
    pub fn detectors(mut self, detectors: Vec<Arc<dyn Detector>>) -> Self {
        self.detectors = detectors;
        self
    }

    /// Add a guardrail; they run in the order added.
    #[must_use]
    pub fn guard(mut self, guard: Arc<dyn Guardrail>) -> Self {
        self.guards.push(guard);
        self
    }

    /// The budget store.
    #[must_use]
    pub fn budget(mut self, store: Arc<dyn BudgetStore>) -> Self {
        self.budget = Some(store);
        self
    }

    /// The audit sink.
    #[must_use]
    pub fn audit(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = Some(sink);
        self
    }

    /// A tool the model may be offered, and the permission a caller must hold for
    /// it. A tool not registered here is refused.
    #[must_use]
    pub fn tool(mut self, name: impl Into<String>, permission: impl Into<String>) -> Self {
        self.tools.insert(name.into(), permission.into());
        self
    }

    /// A caller holding `permission` may offer the model **any** tool, registered
    /// or not — for a coding agent (Claude Code, an IDE) whose tools run on the
    /// client and cannot all be listed here. An explicit, audited choice: the
    /// tools offered still go to the audit record, and the model may still only
    /// call a tool it was offered.
    #[must_use]
    pub fn any_tool(mut self, permission: impl Into<String>) -> Self {
        self.any_tool = Some(permission.into());
        self
    }

    /// Callers in `area` may only use `in_country` routes.
    #[must_use]
    pub fn area_in_country(mut self, area: impl Into<String>) -> Self {
        self.in_country_areas.insert(area.into());
        self
    }

    /// Whether to mask on `in_country` routes too (default `true`). On `abroad`
    /// routes masking always runs.
    #[must_use]
    pub fn mask_in_country(mut self, on: bool) -> Self {
        self.mask_in_country = on;
        self
    }

    /// What to do with a credential in a request.
    #[must_use]
    pub fn credentials(mut self, policy: CredentialPolicy) -> Self {
        self.credentials = policy;
        self
    }

    /// Who gets the original values back.
    #[must_use]
    pub fn reveal(mut self, policy: RevealPolicy) -> Self {
        self.reveal = policy;
        self
    }

    /// Whether a failed audit write withholds the answer.
    #[must_use]
    pub fn audit_mode(mut self, mode: AuditMode) -> Self {
        self.audit_mode = mode;
        self
    }

    /// Also record the **masked** request and answer text in the audit entry
    /// (off by default).
    #[must_use]
    pub fn store_masked_text(mut self, on: bool) -> Self {
        self.store_masked_text = on;
        self
    }

    /// Build the gateway.
    pub fn build(self) -> Result<Gateway, BuildError> {
        let budget = self
            .budget
            .ok_or_else(|| BuildError("a budget store is required".into()))?;
        let audit = self
            .audit
            .ok_or_else(|| BuildError("an audit sink is required".into()))?;
        if let Some((tool, _)) = self.tools.iter().find(|(_, p)| p.trim().is_empty()) {
            return Err(BuildError(format!("tool `{tool}` has an empty permission")));
        }
        if self
            .any_tool
            .as_deref()
            .is_some_and(|p| p.trim().is_empty())
        {
            return Err(BuildError("`any_tool` needs a permission".into()));
        }
        let masker = Masker::new(self.detectors);
        // The built-in credential guard is not among the prefix guards: a stream
        // checks every delta for a credential already, on a sliding window.
        let hold_streams = self
            .guards
            .iter()
            .any(|g| g.stream_check() == StreamCheck::WholeAnswer);
        let prefix_guards = if hold_streams {
            Vec::new()
        } else {
            self.guards.clone()
        };
        let mut guards: Vec<Arc<dyn Guardrail>> = vec![Arc::new(CredentialLeak {
            masker: masker.clone(),
        })];
        guards.extend(self.guards);
        Ok(Gateway {
            inner: Arc::new(Inner {
                router: self.router,
                masker,
                guards,
                prefix_guards,
                hold_streams,
                budget,
                audit,
                tools: self.tools,
                any_tool: self.any_tool,
                in_country_areas: self.in_country_areas,
                mask_in_country: self.mask_in_country,
                credentials: self.credentials,
                reveal: self.reveal,
                audit_mode: self.audit_mode,
                store_masked_text: self.store_masked_text,
            }),
        })
    }
}

/// What the input stages hand to the model.
struct Prepared {
    masked: ChatRequest,
    vault: Vault,
    /// The reservation, armed: settles if the caller drops the call.
    guard: DropGuard,
    hold: Hold,
}

/// The units held for a chat call: the request's size (characters ÷ 4) and its
/// `max_tokens`.
#[derive(Debug, Clone, Copy)]
struct Hold {
    input: u64,
    output: u64,
}

impl Hold {
    fn of(request: &ChatRequest) -> Self {
        Self {
            input: (request_chars(request) as u64) / 4 + 1,
            output: u64::from(request.max_tokens),
        }
    }

    fn units(self) -> u64 {
        self.input + self.output
    }

    /// What an answer is charged: the provider's usage, and for a part it did
    /// not report (no input tokens, no output tokens) that part of the hold.
    /// Unmetered spend is spend nobody approved, so an upstream that omits its
    /// usage does not make the call free.
    fn charge(self, usage: &Usage) -> u64 {
        let input = match usage.total_input() {
            0 => self.input,
            n => n,
        };
        let output = match usage.output_tokens {
            0 => self.output,
            n => n,
        };
        input + output
    }

    /// What a failed model call is charged: see [`failure_charge`].
    fn failure(self, error: &LlmError) -> u64 {
        failure_charge(error, self.units())
    }
}

/// What a failed model call is charged, chat or embedding: nothing when the
/// router refused it before anything went out (its own configuration), else the
/// whole `hold` — a provider may bill a call that failed or timed out, and a
/// caller must not spend for free by provoking one.
fn failure_charge(error: &LlmError, hold: u64) -> u64 {
    match error {
        LlmError::Config(_) | LlmError::UnknownRoute(_) | LlmError::WrongRouteKind { .. } => 0,
        _ => hold,
    }
}

impl Gateway {
    /// Start a gateway over `router`, with the built-in detectors.
    pub fn builder(router: Router) -> GatewayBuilder {
        GatewayBuilder {
            router,
            detectors: detect::builtin(),
            guards: Vec::new(),
            budget: None,
            audit: None,
            tools: HashMap::new(),
            any_tool: None,
            in_country_areas: HashSet::new(),
            mask_in_country: true,
            credentials: CredentialPolicy::Refuse,
            reveal: RevealPolicy::Caller,
            audit_mode: AuditMode::Required,
            store_masked_text: false,
        }
    }

    /// The routes `caller` may use: those whose permission the principal holds
    /// (or public ones), minus `abroad` routes for an area that keeps its data in
    /// the country. Sorted by name.
    pub fn routes_for(&self, caller: &Caller) -> Vec<String> {
        self.routes_available_to(caller)
            .into_iter()
            .map(|r| r.name().to_owned())
            .collect()
    }

    /// The same routes as [`routes_for`](Self::routes_for), whole — with their
    /// [`RouteKind`], so a listing can tell chat routes from embedding routes.
    pub fn routes_available_to(&self, caller: &Caller) -> Vec<Route> {
        let in_country_only = caller
            .area
            .as_ref()
            .is_some_and(|a| self.inner.in_country_areas.contains(a));
        self.inner
            .router
            .routes()
            .into_iter()
            .filter(|r| r.permission().is_none_or(|p| caller.principal.has(p)))
            .filter(|r| !(in_country_only && r.residency() == Residency::Abroad))
            .cloned()
            .collect()
    }

    /// This gateway as an [`Embedder`] that calls as `caller`.
    pub fn embedder(&self, caller: Caller) -> GatewayEmbedder {
        GatewayEmbedder {
            gateway: self.clone(),
            caller,
        }
    }

    /// A whole answer from `route`, through every stage.
    pub async fn complete(
        &self,
        caller: &Caller,
        route: &str,
        request: ChatRequest,
    ) -> Result<Gated, GatewayError> {
        let span = tracing::info_span!(
            "gen_ai.chat",
            gen_ai.operation.name = "chat",
            seiva.route = route,
            gen_ai.response.model = tracing::field::Empty,
            gen_ai.usage.input_tokens = tracing::field::Empty,
            gen_ai.usage.output_tokens = tracing::field::Empty,
            seiva.outcome = tracing::field::Empty,
        );
        let request = Arc::new(request);
        let mut report = CallReport::default();
        let outcome = self
            .run(caller, route, &request, &mut report)
            .instrument(span.clone())
            .await;
        span.record(
            "seiva.outcome",
            outcome.as_ref().map_or_else(|f| f.0.code(), |_| "ok"),
        );
        let (response, masked_answer, masked_request) = match outcome {
            Ok(pair) => pair,
            Err(failed) => {
                let (e, masked_request) = *failed;
                // A refusal is audited too; its error stands whatever the audit does.
                let _ = self
                    .record(
                        caller,
                        route,
                        &request,
                        masked_request.as_deref(),
                        None,
                        &report,
                        Outcome::Refused(&e),
                    )
                    .await;
                return Err(e);
            }
        };
        span.record("gen_ai.usage.input_tokens", report.usage.total_input());
        span.record("gen_ai.usage.output_tokens", report.usage.output_tokens);
        span.record("gen_ai.response.model", response.model.as_str());
        self.finish_audit(
            caller,
            route,
            &request,
            Some(&*masked_request),
            Some(&masked_answer),
            &mut report,
        )
        .await?;
        Ok(Gated { response, report })
    }

    async fn finish_audit(
        &self,
        caller: &Caller,
        route: &str,
        request: &ChatRequest,
        masked_request: Option<&ChatRequest>,
        masked_answer: Option<&ChatResponse>,
        report: &mut CallReport,
    ) -> Result<(), GatewayError> {
        report.stages.push(Stage::Audit);
        match self
            .record(
                caller,
                route,
                request,
                masked_request,
                masked_answer,
                report,
                Outcome::Ok,
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if self.inner.audit_mode == AuditMode::Required => {
                Err(GatewayError::AuditFailed(e))
            }
            Err(e) => {
                tracing::error!(route, error = %e, "the audit record could not be written");
                Ok(())
            }
        }
    }

    /// Identify, authorize, reserve, mask and guard the input.
    async fn prepare(
        &self,
        caller: &Caller,
        route: &str,
        request: &Arc<ChatRequest>,
        report: &mut CallReport,
    ) -> Result<Prepared, GatewayError> {
        let inner = &self.inner;
        let principal = &caller.principal;

        // Identify, then Authorize: the route, its kind, the caller's residency…
        let info = self.admit(caller, route, RouteKind::Chat, report)?;
        // …and every tool offered.
        for tool in &request.tools {
            match inner.tools.get(&tool.name).or(inner.any_tool.as_ref()) {
                Some(p) if principal.has(p) => {}
                _ => {
                    return Err(GatewayError::ToolNotAllowed {
                        tool: tool.name.clone(),
                    })
                }
            }
        }
        let abroad = info.residency() == Residency::Abroad;
        report.stages.push(Stage::Authorize);

        // Budget: hold the estimate in every budget of this caller.
        let keys = budget_keys(caller);
        let hold = Hold::of(request);
        let estimate = hold.units();
        let reservation = inner
            .budget
            .reserve(&keys, estimate)
            .await
            .map_err(budget_refusal)?;
        report.reserved = estimate;
        report.stages.push(Stage::BudgetReserve);
        // Held from here: a caller that drops the call — while a slow input
        // guardrail runs, say — releases the hold and is audited as cancelled.
        let guard = DropGuard::new(Settlement {
            gateway: self.clone(),
            caller: caller.clone(),
            route: route.to_owned(),
            call: Call::Chat {
                request: request.clone(),
                masked: None,
            },
            report: report.clone(),
            reservation,
        });

        // Mask, then label untrusted content.
        let refuse = inner.credentials == CredentialPolicy::Refuse;
        let mut vault = Vault::default();
        let masked = if abroad || inner.mask_in_country {
            match inner.masker.mask_request(request, &mut vault, refuse) {
                Ok(m) => m,
                Err(_) => return Err(self.release(guard, credential_blocked()).await),
            }
        } else {
            if refuse && carries_credential(&inner.masker, request) {
                return Err(self.release(guard, credential_blocked()).await);
            }
            (**request).clone()
        };
        let mut masked = masked;
        report.untrusted_labelled = label_untrusted(&mut masked);
        report.masked = vault.counts().clone();
        report.stages.push(Stage::Mask);

        // Input guardrails.
        let ctx = GuardContext { route, principal };
        for g in &inner.guards {
            match g.check_input(&ctx, &masked).await {
                Ok(Verdict::Allow) => {}
                Ok(Verdict::Block(reason)) => {
                    return Err(self
                        .release(
                            guard,
                            GatewayError::Blocked {
                                stage: g.name().to_owned(),
                                reason,
                            },
                        )
                        .await)
                }
                Err(reason) => {
                    return Err(self
                        .release(
                            guard,
                            GatewayError::GuardFailed {
                                guard: g.name().to_owned(),
                                reason,
                            },
                        )
                        .await)
                }
            }
        }
        report.stages.push(Stage::GuardInput);
        Ok(Prepared {
            masked,
            vault,
            guard,
            hold,
        })
    }

    /// Identify the caller, then the shared part of Authorize: the route exists,
    /// the caller holds its permission, it serves `wanted`, and the caller's area
    /// may send data where it goes. Pushes [`Stage::Identify`] only — the caller
    /// pushes [`Stage::Authorize`] when its own checks are done.
    fn admit(
        &self,
        caller: &Caller,
        route: &str,
        wanted: RouteKind,
        report: &mut CallReport,
    ) -> Result<&Route, GatewayError> {
        let principal = &caller.principal;
        if principal.subject.is_empty() {
            return Err(GatewayError::Unauthenticated);
        }
        report.stages.push(Stage::Identify);
        let info = self
            .inner
            .router
            .route_info(route)
            .ok_or_else(|| GatewayError::Model(LlmError::UnknownRoute(route.to_owned())))?;
        if let Some(permission) = info.permission() {
            if !principal.has(permission) {
                return Err(GatewayError::Forbidden {
                    route: route.to_owned(),
                    permission: permission.to_owned(),
                });
            }
        }
        // After the permission, so a caller who may not use the route learns
        // nothing about it.
        let serves = match wanted {
            RouteKind::Embedding => info.kind().serves_embeddings(),
            _ => info.kind().serves_chat(),
        };
        if !serves {
            return Err(GatewayError::WrongRouteKind {
                route: route.to_owned(),
                wanted,
            });
        }
        if let Some(area) = &caller.area {
            if self.inner.in_country_areas.contains(area) && info.residency() == Residency::Abroad {
                return Err(GatewayError::Residency {
                    route: route.to_owned(),
                    area: area.clone(),
                });
            }
        }
        Ok(info)
    }

    /// The call did not go out: give the held units back and pass `error` on.
    async fn release(&self, guard: DropGuard, error: GatewayError) -> GatewayError {
        let _ = self.settle_once(guard.disarm(), 0).await;
        error
    }

    /// Settle `reservation` with `charge`, as its own task: a caller that drops
    /// the call meanwhile cannot cut the settlement short.
    async fn settle_once(&self, reservation: Reservation, charge: u64) -> Result<(), BudgetError> {
        let budget = self.inner.budget.clone();
        uncancellable(async move { budget.settle(&reservation, charge).await })
            .await
            .unwrap_or_else(|| {
                Err(BudgetError::Unavailable(
                    "the runtime is shutting down".into(),
                ))
            })
    }

    /// Output guards and the tool rule on the masked answer.
    async fn check_output(
        &self,
        route: &str,
        principal: &Principal,
        request: &ChatRequest,
        answer: &ChatResponse,
    ) -> Result<(), GatewayError> {
        let offered: HashSet<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
        if let Some((_, name, _)) = answer
            .tool_uses()
            .into_iter()
            .find(|(_, n, _)| !offered.contains(n))
        {
            return Err(GatewayError::Blocked {
                stage: "tool_policy".into(),
                reason: format!("the model called `{name}`, which it was not offered"),
            });
        }
        let ctx = GuardContext { route, principal };
        output_guards(&self.inner.guards, &ctx, answer).await
    }

    fn reveals_to(&self, principal: &Principal) -> bool {
        match &self.inner.reveal {
            RevealPolicy::Caller => true,
            RevealPolicy::Requires(p) => principal.has(p),
            RevealPolicy::Never => false,
        }
    }

    #[allow(clippy::type_complexity)]
    async fn run(
        &self,
        caller: &Caller,
        route: &str,
        request: &Arc<ChatRequest>,
        report: &mut CallReport,
    ) -> Result<
        (ChatResponse, ChatResponse, Arc<ChatRequest>),
        Box<(GatewayError, Option<Arc<ChatRequest>>)>,
    > {
        let Prepared {
            masked,
            vault,
            mut guard,
            hold,
        } = self
            .prepare(caller, route, request, report)
            .await
            .map_err(|e| Box::new((e, None)))?;
        let inner = &self.inner;
        let masked = Arc::new(masked);
        // From here the call is spent: a caller that drops this future (a client
        // gone mid-call) leaves the guard to settle the hold and audit the call.
        guard.going_out(hold.units(), Some(masked.clone()), report);

        // The model. A failure is charged the hold: it may have been billed.
        let answer = match inner.router.complete(route, &masked).await {
            Ok(a) => a,
            Err(e) => {
                report.charged = hold.failure(&e);
                let _ = self.settle_once(guard.disarm(), report.charged).await;
                return Err(Box::new((GatewayError::Model(e), Some(masked))));
            }
        };
        report.upstream = answer.upstream.clone();
        report.usage = answer.usage;
        report.stages.push(Stage::Model);
        let spent = hold.charge(&answer.usage);
        report.charged = spent;

        // Output guards: on refusal the spend still counts.
        if let Err(e) = self
            .check_output(route, &caller.principal, request, &answer)
            .await
        {
            let _ = self.settle_once(guard.disarm(), spent).await;
            return Err(Box::new((e, Some(masked))));
        }
        report.stages.push(Stage::GuardOutput);

        // Unmask.
        let response = if self.reveals_to(&caller.principal) {
            unmask_response(&answer, &vault)
        } else {
            answer.clone()
        };
        report.stages.push(Stage::Unmask);

        // Settle.
        if let Err(e) = self.settle_once(guard.disarm(), spent).await {
            return Err(Box::new((settle_failure(e), Some(masked))));
        }
        report.stages.push(Stage::BudgetSettle);
        Ok((response, answer, masked))
    }

    /// Write the audit entry. Never a value: counts, names, codes — and the
    /// masked text only when the product opted in.
    #[allow(clippy::too_many_arguments)]
    async fn record(
        &self,
        caller: &Caller,
        route: &str,
        request: &ChatRequest,
        masked_request: Option<&ChatRequest>,
        masked_answer: Option<&ChatResponse>,
        report: &CallReport,
        outcome: Outcome<'_>,
    ) -> Result<(), String> {
        let p = &caller.principal;
        let mut entry = AuditEntry::new(p.subject.clone(), "llm.call", outcome.code())
            .in_tenant(p.tenant.clone())
            .on_object(Some(route.to_owned()))
            .with_request_id(caller.request_id.clone());
        if let Some(area) = &caller.area {
            entry = entry.with_detail("area", area.clone());
        }
        if let Some(up) = &report.upstream {
            entry = entry.with_detail("upstream", up.clone());
        }
        let u = report.usage;
        entry = entry
            .with_detail("usage_in", u.input_tokens.to_string())
            .with_detail("usage_out", u.output_tokens.to_string())
            .with_detail("usage_cache_read", u.cache_read_tokens.to_string())
            .with_detail("usage_cache_write", u.cache_write_tokens.to_string())
            .with_detail("charged", report.charged.to_string());
        if !report.masked.is_empty() {
            let masked = report
                .masked
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(",");
            entry = entry.with_detail("masked", masked);
        }
        if !request.tools.is_empty() {
            entry = entry.with_detail(
                "tools_offered",
                request
                    .tools
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if let Some(answer) = masked_answer {
            let called: Vec<&str> = answer.tool_uses().into_iter().map(|(_, n, _)| n).collect();
            if !called.is_empty() {
                entry = entry.with_detail("tools_called", called.join(","));
            }
        }
        if let Some(reason) = outcome.reason() {
            entry = entry.with_detail("reason", reason);
        }
        if self.inner.store_masked_text {
            if let Some(last) = masked_request.and_then(|r| r.messages.last()) {
                entry = entry.with_detail("request_masked", cut(&text_of(&last.content), 2000));
            }
            if let Some(a) = masked_answer {
                entry = entry.with_detail("answer_masked", cut(&a.text(), 2000));
            }
        }
        self.inner
            .audit
            .record(&entry.redacted())
            .await
            .map_err(|e| e.to_string())
    }

    /// Vectors from the embedding route `route`, one per input, through the same
    /// stages as a chat call:
    ///
    /// ```text
    /// Identify → Authorize → Budget.reserve → Mask → Guard.input
    ///         → model (the route) → Budget.settle → Audit
    /// ```
    ///
    /// - **Authorize** also checks the route's kind: a chat route refuses an
    ///   embedding call unless it was declared [`RouteKind::ChatAndEmbedding`].
    /// - **Mask** runs under the same rule as chat — always on an `abroad` route,
    ///   on an `in_country` one unless [`mask_in_country(false)`](GatewayBuilder::mask_in_country)
    ///   — and a credential refuses the call. The vector is therefore the vector
    ///   of the **masked** text (`O NIF ‹TAX_ID_1›`): a search by the exact value
    ///   of a masked identifier does not find it. A deployment that needs that
    ///   embeds with an `in_country` route on a gateway that does not mask in the
    ///   country.
    /// - **Guard** runs [`Guardrail::check_embedding_input`] on the masked texts.
    ///   A vector carries no text, so there is no output guard and nothing to
    ///   unmask; the answer is checked for shape (one vector per input, one
    ///   dimension, finite numbers).
    /// - **Budget** holds the texts' size (characters ÷ 4) and settles the
    ///   provider's input tokens — the estimate when the provider reports none.
    /// - **Audit** writes one `llm.embed` record — counts, the upstream, the
    ///   dimension; never a text, a vector or a masked value.
    pub async fn embed(
        &self,
        caller: &Caller,
        route: &str,
        inputs: Vec<String>,
    ) -> Result<GatedEmbeddings, GatewayError> {
        let span = tracing::info_span!(
            "gen_ai.embeddings",
            gen_ai.operation.name = "embeddings",
            seiva.route = route,
            gen_ai.response.model = tracing::field::Empty,
            gen_ai.usage.input_tokens = tracing::field::Empty,
            seiva.outcome = tracing::field::Empty,
        );
        let mut report = CallReport::default();
        let outcome = self
            .run_embed(caller, route, &inputs, &mut report)
            .instrument(span.clone())
            .await;
        span.record(
            "seiva.outcome",
            outcome.as_ref().map_or_else(|e| e.code(), |_| "ok"),
        );
        let embeddings = match outcome {
            Ok(e) => e,
            Err(e) => {
                // A refusal is audited too; its error stands whatever the audit does.
                let _ = self
                    .record_embed(
                        caller,
                        route,
                        inputs.len(),
                        None,
                        &report,
                        Outcome::Refused(&e),
                    )
                    .await;
                return Err(e);
            }
        };
        span.record("gen_ai.usage.input_tokens", report.usage.total_input());
        if let Some(up) = &report.upstream {
            span.record("gen_ai.response.model", up.as_str());
        }
        report.stages.push(Stage::Audit);
        let dimensions = embeddings.vectors.first().map_or(0, Vec::len);
        match self
            .record_embed(
                caller,
                route,
                inputs.len(),
                Some(dimensions),
                &report,
                Outcome::Ok,
            )
            .await
        {
            Ok(()) => {}
            Err(e) if self.inner.audit_mode == AuditMode::Required => {
                return Err(GatewayError::AuditFailed(e))
            }
            Err(e) => tracing::error!(route, error = %e, "the audit record could not be written"),
        }
        Ok(GatedEmbeddings { embeddings, report })
    }

    async fn run_embed(
        &self,
        caller: &Caller,
        route: &str,
        inputs: &[String],
        report: &mut CallReport,
    ) -> Result<Embeddings, GatewayError> {
        let inner = &self.inner;
        let principal = &caller.principal;

        // Identify, Authorize.
        let info = self.admit(caller, route, RouteKind::Embedding, report)?;
        let abroad = info.residency() == Residency::Abroad;
        if inputs.is_empty() {
            return Err(GatewayError::Blocked {
                stage: "request".into(),
                reason: "there is nothing to embed".into(),
            });
        }
        report.stages.push(Stage::Authorize);

        // Budget: an embedding produces no tokens, so the texts' size is the hold.
        let keys = budget_keys(caller);
        let chars: usize = inputs.iter().map(|t| t.chars().count()).sum();
        let estimate = (chars as u64) / 4 + 1;
        let reservation = inner
            .budget
            .reserve(&keys, estimate)
            .await
            .map_err(budget_refusal)?;
        report.reserved = estimate;
        report.stages.push(Stage::BudgetReserve);
        // Held from here: a caller that drops the call releases the hold, or —
        // once the texts went out — is charged it; either way it is audited.
        let mut guard = DropGuard::new(Settlement {
            gateway: self.clone(),
            caller: caller.clone(),
            route: route.to_owned(),
            call: Call::Embed {
                inputs: inputs.len(),
            },
            report: report.clone(),
            reservation,
        });

        // Mask: one vault for the call, so a value repeated across inputs gets one
        // placeholder.
        let refuse = inner.credentials == CredentialPolicy::Refuse;
        let mut vault = Vault::default();
        let mut masked = Vec::with_capacity(inputs.len());
        for text in inputs {
            let m = if abroad || inner.mask_in_country {
                inner.masker.mask_text(text, &mut vault, refuse)
            } else if refuse && inner.masker.has_credential(text) {
                Err(crate::ai_gateway::mask::CredentialFound)
            } else {
                Ok(text.clone())
            };
            match m {
                Ok(m) => masked.push(m),
                Err(_) => return Err(self.release(guard, credential_blocked()).await),
            }
        }
        report.masked = vault.counts().clone();
        report.stages.push(Stage::Mask);

        // Input guardrails.
        let ctx = GuardContext { route, principal };
        for g in &inner.guards {
            let refusal = match g.check_embedding_input(&ctx, &masked).await {
                Ok(Verdict::Allow) => continue,
                Ok(Verdict::Block(reason)) => GatewayError::Blocked {
                    stage: g.name().to_owned(),
                    reason,
                },
                Err(reason) => GatewayError::GuardFailed {
                    guard: g.name().to_owned(),
                    reason,
                },
            };
            return Err(self.release(guard, refusal).await);
        }
        report.stages.push(Stage::GuardInput);

        // The model: from here a dropped call is charged the hold.
        guard.going_out(estimate, None, report);
        let embeddings = match inner.router.embed(route, &masked).await {
            Ok(e) => e,
            Err(e) => {
                // It may have been billed: charged the hold, like a chat call.
                report.charged = failure_charge(&e, estimate);
                let _ = self.settle_once(guard.disarm(), report.charged).await;
                return Err(GatewayError::Model(e));
            }
        };
        report.upstream = embeddings.upstream.clone();
        report.usage = embeddings.usage;
        let reported = embeddings.usage.total_input();
        // Unmetered spend is spend nobody approved: without the provider's count,
        // the estimate is what was spent.
        let spent = if reported > 0 { reported } else { estimate };
        report.charged = spent;
        if let Err(reason) = vector_shape(&embeddings, inputs.len()) {
            let _ = self.settle_once(guard.disarm(), spent).await;
            return Err(GatewayError::Model(LlmError::Decode(reason)));
        }
        report.stages.push(Stage::Model);

        // Settle.
        if let Err(e) = self.settle_once(guard.disarm(), spent).await {
            return Err(settle_failure(e));
        }
        report.stages.push(Stage::BudgetSettle);
        Ok(embeddings)
    }

    /// The audit entry of an embedding call: counts, the upstream, the
    /// dimension — never a text or a vector.
    async fn record_embed(
        &self,
        caller: &Caller,
        route: &str,
        inputs: usize,
        dimensions: Option<usize>,
        report: &CallReport,
        outcome: Outcome<'_>,
    ) -> Result<(), String> {
        let p = &caller.principal;
        let mut entry = AuditEntry::new(p.subject.clone(), "llm.embed", outcome.code())
            .in_tenant(p.tenant.clone())
            .on_object(Some(route.to_owned()))
            .with_request_id(caller.request_id.clone())
            .with_detail("inputs", inputs.to_string());
        if let Some(area) = &caller.area {
            entry = entry.with_detail("area", area.clone());
        }
        if let Some(up) = &report.upstream {
            entry = entry.with_detail("upstream", up.clone());
        }
        entry = entry
            .with_detail("usage_in", report.usage.input_tokens.to_string())
            .with_detail("charged", report.charged.to_string());
        if let Some(d) = dimensions {
            entry = entry.with_detail("dimensions", d.to_string());
        }
        if !report.masked.is_empty() {
            let masked = report
                .masked
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(",");
            entry = entry.with_detail("masked", masked);
        }
        if let Some(reason) = outcome.reason() {
            entry = entry.with_detail("reason", reason);
        }
        self.inner
            .audit
            .record(&entry.redacted())
            .await
            .map_err(|e| e.to_string())
    }

    /// A streamed answer from `route`, through every stage.
    ///
    /// - **Text is held back** by up to 256 characters, and never released in
    ///   the middle of a placeholder, so a credential is caught before any of it
    ///   reaches the caller.
    /// - **The output guardrails guard the stream too.** By default a guardrail
    ///   is [`StreamCheck::WholeAnswer`]: while one is installed nothing is
    ///   released — text or tool calls — until the whole answer passed every
    ///   output stage, exactly as [`complete`](Self::complete) judges it; then it
    ///   goes out at once, as the events of the answer that passed. A guardrail
    ///   that opts into [`StreamCheck::Prefix`] (the built-in
    ///   [`SizeLimit`](crate::ai_gateway::SizeLimit) does) lets the stream flow: it judges
    ///   the masked text received so far before any new text is released — at
    ///   most once per 256 new characters, and on the whole answer at the end —
    ///   so a refused answer ends the stream before the text it refused leaves:
    ///   what it judges runs 256 characters ahead of what the caller has.
    /// - Without a whole-answer guardrail, **tool calls stream unjudged**:
    ///   their starts and argument fragments pass through masked as they
    ///   arrive, and only the whole answer at the end is judged (the tool policy,
    ///   the credential check, the guardrails). Their arguments arrive unmasked
    ///   in [`StreamEvent::Completed`]. Only [`StreamCheck::WholeAnswer`] keeps a
    ///   refused tool call's arguments from the caller.
    /// - **An error ends the stream.** The last item is the error
    ///   [`complete`](Self::complete) returns for the same answer, as
    ///   [`GatewayError::into_llm_error`] gives it: a block is
    ///   [`LlmError::Status`] `400` with `blocked by <guard>: <reason>`, a model
    ///   failure is the model's error.
    /// - **Budget and audit run exactly once**, however the stream ends. The
    ///   answer is charged its usage, and the hold (the request's estimate plus
    ///   `max_tokens`) for what the provider did not report; a stream that fails
    ///   after it opened is charged the hold. A stream the caller drops before
    ///   its end is settled all the same — the hold, or the usage once the whole
    ///   answer arrived — and audited with the outcome `cancelled`. Settlement
    ///   and audit run as their own task on the tokio runtime, so dropping the
    ///   stream cannot cut them short (with no runtime they run inline, and on a
    ///   drop only as far as they get without waiting).
    pub async fn stream(
        &self,
        caller: &Caller,
        route: &str,
        request: ChatRequest,
    ) -> Result<EventStream, GatewayError> {
        let request = Arc::new(request);
        let mut report = CallReport::default();
        let prepared = match self.prepare(caller, route, &request, &mut report).await {
            Ok(p) => p,
            Err(e) => {
                let _ = self
                    .record(
                        caller,
                        route,
                        &request,
                        None,
                        None,
                        &report,
                        Outcome::Refused(&e),
                    )
                    .await;
                return Err(e);
            }
        };
        let Prepared {
            masked,
            vault,
            mut guard,
            hold,
        } = prepared;
        let masked = Arc::new(masked);
        // The request goes out now: from here a dropped call is charged the hold.
        guard.going_out(hold.units(), Some(masked.clone()), &report);
        let upstream = match self.inner.router.stream(route, &masked).await {
            Ok(s) => s,
            Err(e) => {
                report.charged = hold.failure(&e);
                let _ = self.settle_once(guard.disarm(), report.charged).await;
                let e = GatewayError::Model(e);
                let _ = self
                    .record(
                        caller,
                        route,
                        &request,
                        Some(&masked),
                        None,
                        &report,
                        Outcome::Refused(&e),
                    )
                    .await;
                return Err(e);
            }
        };
        let reveal = self.reveals_to(&caller.principal);
        let state = StreamState {
            gateway: self.clone(),
            caller: caller.clone(),
            route: route.to_owned(),
            request,
            masked,
            vault,
            hold,
            report,
            drop_charge: hold.units(),
            reservation: Some(guard.disarm()),
            upstream,
            reveal,
            pending: BTreeMap::new(),
            out: VecDeque::new(),
            done: false,
        };
        Ok(Box::pin(futures_util::stream::unfold(
            state,
            |mut st| async move {
                loop {
                    if let Some(next) = st.out.pop_front() {
                        return Some((next, st));
                    }
                    if st.done {
                        return None;
                    }
                    st.step().await;
                }
            },
        )))
    }
}

/// Run `work` as its own task on the current tokio runtime and wait for it, so a
/// caller dropped meanwhile cannot cut it short; inline when there is no
/// runtime. `None` when the runtime cancelled it (it is shutting down).
async fn uncancellable<F>(work: F) -> Option<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => match runtime.spawn(work).await {
            Ok(v) => Some(v),
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => None,
        },
        Err(_) => Some(work.await),
    }
}

/// How a call ended, for its audit record.
#[derive(Clone, Copy)]
enum Outcome<'a> {
    /// Answered.
    Ok,
    /// Refused or failed, with this error.
    Refused(&'a GatewayError),
    /// The caller dropped the call before its end.
    Cancelled,
}

impl Outcome<'_> {
    fn code(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Refused(e) => e.code(),
            Self::Cancelled => "cancelled",
        }
    }

    fn reason(self) -> Option<String> {
        match self {
            Self::Ok => None,
            Self::Refused(e) => Some(e.to_string()),
            Self::Cancelled => Some("the caller went away before the call ended".into()),
        }
    }
}

/// Everything that settles and audits a call, owned, so it can run as its own
/// task after the caller is gone.
struct Settlement {
    gateway: Gateway,
    caller: Caller,
    route: String,
    call: Call,
    report: CallReport,
    reservation: Reservation,
}

/// What the audit record of a settled call describes.
enum Call {
    /// A chat call: the request, and the masked one once it exists.
    Chat {
        request: Arc<ChatRequest>,
        masked: Option<Arc<ChatRequest>>,
    },
    /// An embedding call of this many texts.
    Embed { inputs: usize },
}

/// How a stream ended, for its settlement.
enum Ending {
    /// The whole (masked) answer passed every output stage.
    Answered(ChatResponse),
    /// Refused or failed.
    Refused(GatewayError),
    /// The caller dropped it.
    Dropped,
}

impl Settlement {
    /// Settle `charge`, then audit. An answer whose settlement or audit fails is
    /// withheld, as in [`Gateway::complete`].
    async fn run(mut self, charge: u64, ending: Ending) -> Result<(), GatewayError> {
        self.report.charged = charge;
        let settled = self
            .gateway
            .inner
            .budget
            .settle(&self.reservation, charge)
            .await;
        match ending {
            Ending::Answered(answer) => {
                if let Err(e) = settled {
                    let e = settle_failure(e);
                    let _ = self.audit(Outcome::Refused(&e), None).await;
                    return Err(e);
                }
                self.report.stages.push(Stage::BudgetSettle);
                self.report.stages.push(Stage::Audit);
                match self.audit(Outcome::Ok, Some(&answer)).await {
                    Ok(()) => Ok(()),
                    Err(e) if self.gateway.inner.audit_mode == AuditMode::Required => {
                        Err(GatewayError::AuditFailed(e))
                    }
                    Err(e) => {
                        tracing::error!(route = %self.route, error = %e, "the audit record could not be written");
                        Ok(())
                    }
                }
            }
            Ending::Refused(e) => {
                let _ = self.audit(Outcome::Refused(&e), None).await;
                Err(e)
            }
            Ending::Dropped => {
                let _ = self.audit(Outcome::Cancelled, None).await;
                Ok(())
            }
        }
    }

    /// The call's audit record, as its kind writes it.
    async fn audit(
        &self,
        outcome: Outcome<'_>,
        answer: Option<&ChatResponse>,
    ) -> Result<(), String> {
        match &self.call {
            Call::Chat { request, masked } => {
                self.gateway
                    .record(
                        &self.caller,
                        &self.route,
                        request,
                        masked.as_deref(),
                        answer,
                        &self.report,
                        outcome,
                    )
                    .await
            }
            Call::Embed { inputs } => {
                self.gateway
                    .record_embed(
                        &self.caller,
                        &self.route,
                        *inputs,
                        None,
                        &self.report,
                        outcome,
                    )
                    .await
            }
        }
    }

    /// [`run`](Self::run) as its own task, waited for.
    async fn run_to_end(self, charge: u64, ending: Ending) -> Result<(), GatewayError> {
        uncancellable(self.run(charge, ending))
            .await
            .unwrap_or_else(|| {
                Err(GatewayError::BudgetUnavailable(
                    "the runtime is shutting down".into(),
                ))
            })
    }

    /// The caller is gone: settle `charge` and audit the call as cancelled,
    /// without waiting.
    fn run_after_drop(self, charge: u64) {
        let route = self.route.clone();
        let work = self.run(charge, Ending::Dropped);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(work)),
            Err(_) => {
                if work.now_or_never().is_none() {
                    tracing::error!(
                        route,
                        "a dropped call could not be settled: no runtime to finish it on"
                    );
                }
            }
        }
    }
}

/// Holds a call's settlement from the reservation on. Dropped armed — the caller
/// went away — it settles the hold (nothing while the call has not gone out,
/// the whole hold once it has) and audits the call as cancelled.
struct DropGuard {
    settlement: Option<Settlement>,
    /// What a drop is charged.
    charge: u64,
}

impl DropGuard {
    /// Armed before the call goes out: a drop releases the hold.
    fn new(settlement: Settlement) -> Self {
        Self {
            settlement: Some(settlement),
            charge: 0,
        }
    }

    /// The call goes out now: a drop from here is charged `charge`, and audited
    /// with `report` (and the masked request).
    fn going_out(&mut self, charge: u64, masked: Option<Arc<ChatRequest>>, report: &CallReport) {
        self.charge = charge;
        if let Some(s) = &mut self.settlement {
            s.report = report.clone();
            if let (Call::Chat { masked: slot, .. }, Some(m)) = (&mut s.call, masked) {
                *slot = Some(m);
            }
        }
    }

    /// The caller settles it: hand the reservation over.
    fn disarm(mut self) -> Reservation {
        match self.settlement.take() {
            Some(s) => s.reservation,
            None => unreachable!("a guard is disarmed once"),
        }
    }
}

impl Drop for DropGuard {
    fn drop(&mut self) {
        if let Some(s) = self.settlement.take() {
            s.run_after_drop(self.charge);
        }
    }
}

/// How much text the stream holds back.
const HOLD: usize = 256;

/// With prefix guardrails, the least new text a release carries, so a guardrail
/// runs once per this much text rather than once per delta.
const GUARD_STEP: usize = 256;

/// One text part of a streamed answer.
#[derive(Default)]
struct Pending {
    /// Every masked text received for it.
    received: String,
    /// How much of it (bytes) is released.
    released: usize,
}

impl Pending {
    /// Where a credential could hide: from `HOLD` before the release mark on.
    fn window(&self) -> &str {
        let mut start = self.released.saturating_sub(HOLD);
        while !self.received.is_char_boundary(start) {
            start -= 1;
        }
        &self.received[start..]
    }

    /// How far a release may go: `HOLD` short of the end, and never into a
    /// placeholder that is not closed yet.
    fn cut(&self) -> usize {
        let mut cut = self.received.len().saturating_sub(HOLD).max(self.released);
        while !self.received.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(open) = self.received[self.released..cut].rfind('‹') {
            let open = self.released + open;
            if !self.received[open..cut].contains('›') {
                cut = open;
            }
        }
        cut
    }
}

struct StreamState {
    gateway: Gateway,
    caller: Caller,
    route: String,
    request: Arc<ChatRequest>,
    masked: Arc<ChatRequest>,
    vault: Vault,
    hold: Hold,
    report: CallReport,
    /// What the call is charged if the caller drops it: the hold, then the
    /// answer's charge once it arrived.
    drop_charge: u64,
    /// Held until the stream settles; whoever takes it settles, once. Still here
    /// when the stream is dropped: [`Drop`] settles.
    reservation: Option<Reservation>,
    upstream: EventStream,
    reveal: bool,
    pending: BTreeMap<usize, Pending>,
    out: VecDeque<Result<StreamEvent, LlmError>>,
    done: bool,
}

impl Drop for StreamState {
    fn drop(&mut self) {
        if let Some(s) = self.settlement() {
            s.run_after_drop(self.drop_charge);
        }
    }
}

impl StreamState {
    /// The one settlement of this stream, if nobody took it yet.
    fn settlement(&mut self) -> Option<Settlement> {
        let reservation = self.reservation.take()?;
        Some(Settlement {
            gateway: self.gateway.clone(),
            caller: self.caller.clone(),
            route: self.route.clone(),
            call: Call::Chat {
                request: self.request.clone(),
                masked: Some(self.masked.clone()),
            },
            report: self.report.clone(),
            reservation,
        })
    }

    /// Release the text of part `index` up to byte `upto`.
    fn release(&mut self, index: usize, upto: usize) {
        let Some(p) = self.pending.get_mut(&index) else {
            return;
        };
        if upto <= p.released {
            return;
        }
        let chunk = p.received[p.released..upto].to_owned();
        p.released = upto;
        let text = if self.reveal {
            self.vault.unmask(&chunk)
        } else {
            chunk
        };
        self.out
            .push_back(Ok(StreamEvent::TextDelta { index, text }));
    }

    /// The prefix guardrails on the masked text received so far. (`&mut`: a
    /// shared borrow of the state across the await would make the stream `!Send`.)
    async fn check_prefix(&mut self) -> Result<(), GatewayError> {
        let inner = &self.gateway.inner;
        if inner.prefix_guards.is_empty() {
            return Ok(());
        }
        let part = ChatResponse::new(
            String::new(),
            self.pending
                .values()
                .map(|p| Content::text(p.received.clone()))
                .collect(),
            StopReason::Other("streaming".into()),
            Usage::default(),
        );
        let ctx = GuardContext {
            route: &self.route,
            principal: &self.caller.principal,
        };
        output_guards(&inner.prefix_guards, &ctx, &part).await
    }

    /// End the stream with `error`, charging `charge`.
    async fn fail(&mut self, error: GatewayError, charge: u64) {
        self.out.clear();
        self.done = true;
        if let Some(s) = self.settlement() {
            let _ = s.run_to_end(charge, Ending::Refused(error.clone())).await;
        }
        self.out.push_back(Err(error.into_llm_error()));
    }

    async fn step(&mut self) {
        match self.upstream.next().await {
            None => {
                let e = GatewayError::Model(LlmError::Transport(
                    "the stream ended without an answer".into(),
                ));
                self.fail(e, self.drop_charge).await;
            }
            Some(Err(e)) => self.fail(GatewayError::Model(e), self.drop_charge).await,
            Some(Ok(StreamEvent::TextDelta { index, text })) => self.text(index, &text).await,
            Some(Ok(StreamEvent::Completed(answer))) => self.complete(answer).await,
            // Held whole: the answer that passed is released at the end instead.
            Some(Ok(_)) if self.gateway.inner.hold_streams => {}
            // Tool starts and argument fragments pass through (masked).
            Some(Ok(other)) => self.out.push_back(Ok(other)),
        }
    }

    async fn text(&mut self, index: usize, text: &str) {
        if self.gateway.inner.hold_streams {
            return;
        }
        let p = self.pending.entry(index).or_default();
        p.received.push_str(text);
        let leaked = self.gateway.inner.masker.has_credential(p.window());
        let cut = p.cut();
        let fresh = cut - p.released;
        if leaked {
            let e = GatewayError::Blocked {
                stage: "credential_leak".into(),
                reason: "the answer carries a credential".into(),
            };
            self.fail(e, self.drop_charge).await;
            return;
        }
        if fresh == 0 {
            return;
        }
        if !self.gateway.inner.prefix_guards.is_empty() {
            if fresh < GUARD_STEP {
                return;
            }
            if let Err(e) = self.check_prefix().await {
                self.fail(e, self.drop_charge).await;
                return;
            }
        }
        self.release(index, cut);
    }

    async fn complete(&mut self, answer: ChatResponse) {
        let gw = self.gateway.clone();
        let charge = self.hold.charge(&answer.usage);
        self.drop_charge = charge;
        self.report.upstream = answer.upstream.clone();
        self.report.usage = answer.usage;
        self.report.stages.push(Stage::Model);
        // The text still held back is what the deltas said. When it is not the
        // answer's own text, the prefix guardrails judge it before it goes (when
        // it is, the whole-answer check below covers it, without a second run).
        let deltas_are_the_answer = self.pending.iter().all(|(i, p)| {
            matches!(answer.content.get(*i), Some(Content::Text { text }) if *text == p.received)
        });
        if !deltas_are_the_answer && self.pending.values().any(|p| p.released < p.received.len()) {
            if let Err(e) = self.check_prefix().await {
                self.fail(e, charge).await;
                return;
            }
        }
        if let Err(e) = gw
            .check_output(&self.route, &self.caller.principal, &self.request, &answer)
            .await
        {
            self.fail(e, charge).await;
            return;
        }
        self.report.stages.push(Stage::GuardOutput);
        let response = if self.reveal {
            unmask_response(&answer, &self.vault)
        } else {
            answer.clone()
        };
        if gw.inner.hold_streams {
            // The answer that passed, as the events a stream of it carries.
            let events: Vec<_> = crate::llm::replay(response.clone()).collect().await;
            self.out.extend(
                events
                    .into_iter()
                    .filter(|e| !matches!(e, Ok(StreamEvent::Completed(_)))),
            );
        } else {
            let ends: Vec<(usize, usize)> = self
                .pending
                .iter()
                .map(|(i, p)| (*i, p.received.len()))
                .collect();
            for (i, end) in ends {
                self.release(i, end);
            }
        }
        self.report.stages.push(Stage::Unmask);
        let ended = match self.settlement() {
            Some(s) => s.run_to_end(charge, Ending::Answered(answer)).await,
            None => Ok(()),
        };
        self.done = true;
        match ended {
            Ok(()) => self.out.push_back(Ok(StreamEvent::Completed(response))),
            Err(e) => {
                self.out.clear();
                self.out.push_back(Err(e.into_llm_error()));
            }
        }
    }
}

/// Run `guards`' output check on `answer`; the first that does not allow it
/// stops it.
async fn output_guards(
    guards: &[Arc<dyn Guardrail>],
    ctx: &GuardContext<'_>,
    answer: &ChatResponse,
) -> Result<(), GatewayError> {
    for g in guards {
        match g.check_output(ctx, answer).await {
            Ok(Verdict::Allow) => {}
            Ok(Verdict::Block(reason)) => {
                return Err(GatewayError::Blocked {
                    stage: g.name().to_owned(),
                    reason,
                })
            }
            Err(reason) => {
                return Err(GatewayError::GuardFailed {
                    guard: g.name().to_owned(),
                    reason,
                })
            }
        }
    }
    Ok(())
}

/// A settlement the store refused: the call cannot be counted, so it fails.
fn settle_failure(e: BudgetError) -> GatewayError {
    GatewayError::BudgetUnavailable(match e {
        BudgetError::Unavailable(m) => m,
        BudgetError::Exceeded(k) => format!("settling {k}"),
    })
}

/// Every budget the caller spends from: theirs, their tenant's, their area's.
fn budget_keys(caller: &Caller) -> Vec<BudgetKey> {
    let principal = &caller.principal;
    let mut keys = vec![BudgetKey::new(
        BudgetScope::Principal,
        principal.subject.clone(),
    )];
    if let Some(t) = &principal.tenant {
        keys.push(BudgetKey::new(BudgetScope::Tenant, t.clone()));
    }
    if let Some(a) = &caller.area {
        keys.push(BudgetKey::new(BudgetScope::Area, a.clone()));
    }
    keys
}

fn budget_refusal(e: BudgetError) -> GatewayError {
    match e {
        BudgetError::Exceeded(key) => GatewayError::BudgetExceeded {
            scope: key.to_string(),
        },
        BudgetError::Unavailable(m) => GatewayError::BudgetUnavailable(m),
    }
}

/// One vector per input, every vector of one non-zero dimension, every number
/// finite — what a vector index can store.
fn vector_shape(e: &Embeddings, inputs: usize) -> Result<(), String> {
    if e.vectors.len() != inputs {
        return Err(format!(
            "expected {inputs} embeddings, got {}",
            e.vectors.len()
        ));
    }
    let dimensions = e.vectors.first().map_or(0, Vec::len);
    if dimensions == 0 {
        return Err("the provider returned an empty vector".into());
    }
    if e.vectors.iter().any(|v| v.len() != dimensions) {
        return Err("the provider returned vectors of different dimensions".into());
    }
    if e.vectors.iter().flatten().any(|x| !x.is_finite()) {
        return Err("the provider returned a number that is not finite".into());
    }
    Ok(())
}

fn credential_blocked() -> GatewayError {
    GatewayError::Blocked {
        stage: "mask".into(),
        reason: "the request carries a credential".into(),
    }
}

fn carries_credential(masker: &Masker, request: &ChatRequest) -> bool {
    let mut vault = Vault::default();
    masker.mask_request(request, &mut vault, true).is_err()
}

fn text_of(parts: &[Content]) -> String {
    parts
        .iter()
        .filter_map(|c| match c {
            Content::Text { text } => Some(text.as_str()),
            Content::ToolResult { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}
