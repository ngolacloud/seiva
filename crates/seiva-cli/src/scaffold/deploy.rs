//! What a service needs to run and be deployed on its own (ADR 0064): `compose.yaml`, the
//! Kubernetes manifests and the `Makefile` that drives both.
//!
//! Each service has its own set, in its own directory, and none names another service or
//! the monolith. No file holds a production credential: Kubernetes reads the database's URL
//! from a Secret that `make secret` fills from the environment.

use super::{module_database_env, service_member_path, DataLayer, GeneratedFile, DORM_DSN_ENV};

/// What the service does with the database it owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Database {
    /// Its records are there, and it carries the migrations that create its tables.
    Owned,
    /// It starts on the in-memory adapter: the database is there for the day it does not.
    Unused(DataLayer),
}

const NAMES: [&str; 6] = [
    "compose.yaml",
    "Makefile",
    "k8s/deployment.yaml",
    "k8s/service.yaml",
    "k8s/networkpolicy.yaml",
    "k8s/kustomization.yaml",
];

/// Whether `path` is one [`packaging`] writes for the service in `base`.
pub(super) fn is_packaging(base: &str, path: &str) -> bool {
    path.strip_prefix(base)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|name| NAMES.contains(&name))
}

/// The packaging of the service of `module`, which listens on `port`.
#[must_use]
pub fn packaging(module: &str, port: u16, database: Database) -> Vec<GeneratedFile> {
    let contents = [
        compose(module, port, database),
        makefile(module, port, database),
        deployment(module, port, database),
        K8S_SERVICE.to_owned(),
        NETWORK_POLICY.to_owned(),
        KUSTOMIZATION.to_owned(),
    ];
    let base = service_member_path(module);
    NAMES
        .iter()
        .zip(contents)
        .map(|(name, text)| GeneratedFile {
            path: format!("{base}/{name}"),
            contents: fill(&text, module, port),
        })
        .collect()
}

/// `@app@` is the service's name in Cargo and in images, `@name@` the one Kubernetes takes
/// (no `_` in a DNS label).
fn fill(text: &str, module: &str, port: u16) -> String {
    text.replace("@app@", &format!("{module}-service"))
        .replace("@name@", &format!("{}-service", module.replace('_', "-")))
        .replace("@module@", module)
        .replace("@env@", &module_database_env(module))
        .replace("@port@", &port.to_string())
}

/// The two texts between which `database` chooses.
fn either(database: Database, owned: &str, unused: &str) -> String {
    match database {
        Database::Owned => owned.to_owned(),
        Database::Unused(_) => unused.to_owned(),
    }
}

fn compose(_module: &str, _port: u16, database: Database) -> String {
    let dorm = if database == Database::Unused(DataLayer::Dorm) {
        format!(
            "      # DORM's runtime reads only DELONIX_ORM_DSN: the same database.\n      \
             {DORM_DSN_ENV}: postgres://@module@:@module@@@module@-db:5432/@module@\n"
        )
    } else {
        String::new()
    };
    COMPOSE
        .replace("@dorm@", &dorm)
        .replace(
            "@uses@",
            &either(
                database,
                "",
                "\n      # The default in-memory adapter ignores it.",
            ),
        )
        .replace("@migrate@", &either(database, COMPOSE_MIGRATE, ""))
        .replace(
            "@after@",
            &either(
                database,
                "@app@-migrate:\n        condition: service_completed_successfully",
                "@module@-db:\n        condition: service_healthy",
            ),
        )
}

const COMPOSE: &str = r##"# `@module@` service — run with `make up` (or `docker compose up`, or `delonix stack up`)
# from this directory. This service OWNS its data: its OWN database, never the
# monolith's and never another service's (decentralized data). The passwords here are for
# this machine only; a deployed service takes its database from a Secret (see k8s/).
name: @app@
services:
  @app@:
    build:
      # The service crate depends on the module crates by path, so the
      # build context is the project root (two levels up).
      context: ../..
      dockerfile: apps/@app@/Delonixfile
    image: @app@:dev
    ports:
      # Its own port (`port` in modules/@module@/module.toml), so it runs
      # next to the monolith and the other services without a clash.
      - "@port@:@port@"
    environment:
      APP_ENV: production
      SEIVA_HTTP_ADDR: 0.0.0.0:@port@
      # The service's OWN database — `datasource @module@` in the project
      # schema names it @env@.@uses@
      @env@: postgres://@module@:@module@@@module@-db:5432/@module@
@dorm@    depends_on:
      @after@
    restart: unless-stopped
@migrate@  # The database this service alone owns. No other service connects here.
  @module@-db:
    image: postgres:17
    environment:
      POSTGRES_USER: @module@
      POSTGRES_PASSWORD: @module@
      POSTGRES_DB: @module@
    healthcheck:
      test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "@module@"]
      interval: 2s
      timeout: 3s
      retries: 30
    volumes:
      - @module@-data:/var/lib/postgresql/data
    restart: unless-stopped
volumes:
  @module@-data:
"##;

const COMPOSE_MIGRATE: &str = r##"  # Applies the migrations of this service, once, before it starts.
  @app@-migrate:
    image: @app@:dev
    build:
      context: ../..
      dockerfile: apps/@app@/Delonixfile
    command: ["migrate"]
    environment:
      APP_ENV: production
      @env@: postgres://@module@:@module@@@module@-db:5432/@module@
    depends_on:
      @module@-db:
        condition: service_healthy
    restart: "no"
"##;

fn makefile(_module: &str, _port: u16, database: Database) -> String {
    MAKEFILE
        .replace(
            "@phony@",
            &either(database, " migrate secret", ""),
        )
        .replace("@migrate@", &either(database, MAKE_MIGRATE, ""))
        .replace(
            "@first@",
            &either(
                database,
                "\t@$(KUBECTL) get secret @name@-db >/dev/null 2>&1 || { \\\n\
                 \t\techo \"no Secret @name@-db here: @env@=postgres://... make secret\"; exit 1; }\n",
                "",
            ),
        )
}

const MAKEFILE: &str = r##"# The `@module@` service on its own: run it, build its image, deploy it. `make` lists the
# targets. Generated by `seiva service add @module@`; it is yours to change.

ROOT      := ../..
CONTAINER ?= docker
KUBECTL   ?= kubectl
# The image: `make push deploy IMAGE=registry.example.com/@app@ TAG=1.2.0`.
IMAGE     ?= @app@
TAG       ?= dev

.DEFAULT_GOAL := help
.PHONY: help run test up down logs image push manifests deploy status undeploy@phony@

help: ## List the targets
	@awk -F ':.*## ' '/^[a-z]+:.*## /{printf "  %-10s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

run: ## Run the service from source on http://127.0.0.1:@port@
	cd $(ROOT) && seiva start --service @module@

test: ## Test the service and its module
	cd $(ROOT) && cargo test -p @app@ && seiva lint
@migrate@
up: ## Build and start the service with its own database, in containers
	$(CONTAINER) compose up --build --detach

down: ## Stop them; the data stays (add `--volumes` by hand to delete it)
	$(CONTAINER) compose down

logs: ## Follow the service's log
	$(CONTAINER) compose logs --follow @app@

image: ## Build the image $(IMAGE):$(TAG)
	$(CONTAINER) build --file Delonixfile --tag $(IMAGE):$(TAG) $(ROOT)

push: image ## Push it to the registry
	$(CONTAINER) push $(IMAGE):$(TAG)

manifests: ## Print the Kubernetes manifests, with the image in place
	@$(KUBECTL) kustomize k8s | sed 's|image: @app@:dev|image: $(IMAGE):$(TAG)|'

deploy: ## Deploy to the current Kubernetes context and wait for it
@first@	@$(MAKE) --no-print-directory manifests | $(KUBECTL) apply --filename -
	$(KUBECTL) rollout status deployment/@name@ --timeout 180s

status: ## What is running
	$(KUBECTL) get deployment,pod,service --selector app.kubernetes.io/name=@name@

undeploy: ## Remove it from the current Kubernetes context
	$(KUBECTL) delete --kustomize k8s --ignore-not-found
"##;

const MAKE_MIGRATE: &str = r##"
migrate: ## Apply this service's migrations to the database @env@ names
	cd $(ROOT) && cargo run -p @app@ -- migrate

secret: ## Store @env@ in the cluster, where the service reads it
	@test -n "$$@env@" || { echo "set @env@ first"; exit 1; }
	@printf 'url=%s\n' "$$@env@" | $(KUBECTL) create secret generic @name@-db \
		--from-env-file=/dev/stdin --dry-run=client --output yaml | $(KUBECTL) apply --filename -
"##;

fn deployment(_module: &str, _port: u16, database: Database) -> String {
    DEPLOYMENT
        .replace(
            "@replicas@",
            &either(
                database,
                "  replicas: 2\n",
                "  # One: the in-memory adapter keeps the records in the process.\n  replicas: 1\n",
            ),
        )
        .replace("@migrate@", &either(database, K8S_MIGRATE, ""))
        .replace("@url@", &either(database, K8S_URL, ""))
}

const DEPLOYMENT: &str = r##"apiVersion: apps/v1
kind: Deployment
metadata:
  name: @name@
  labels:
    app.kubernetes.io/name: @name@
spec:
@replicas@  selector:
    matchLabels:
      app.kubernetes.io/name: @name@
  template:
    metadata:
      labels:
        app.kubernetes.io/name: @name@
    spec:
      automountServiceAccountToken: false
      # Longer than SEIVA_SHUTDOWN_DRAIN_SECS (5s) and the requests in flight.
      terminationGracePeriodSeconds: 30
      securityContext:
        runAsNonRoot: true
        # The image names its user, and Kubernetes only checks a number: `nonroot`.
        runAsUser: 65532
        seccompProfile:
          type: RuntimeDefault
@migrate@      containers:
        - name: @name@
          image: @app@:dev
          ports:
            - name: http
              containerPort: @port@
          env:
            - name: APP_ENV
              value: production
            - name: SEIVA_HTTP_ADDR
              value: 0.0.0.0:@port@
@url@          startupProbe:
            httpGet:
              path: /health/live
              port: http
            periodSeconds: 2
            failureThreshold: 30
          livenessProbe:
            httpGet:
              path: /health/live
              port: http
          readinessProbe:
            httpGet:
              path: /health/ready
              port: http
            periodSeconds: 5
          resources:
            requests:
              cpu: 50m
              memory: 64Mi
            limits:
              memory: 256Mi
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
"##;

const K8S_URL: &str = r##"            # `make secret` creates it.
            - name: @env@
              valueFrom:
                secretKeyRef:
                  name: @name@-db
                  key: url
"##;

const K8S_MIGRATE: &str = r##"      # The service's migrations, before it starts. They run under a lock, so replicas that
      # start together do not race. To give the service a role that cannot change tables,
      # move this to a Job with a Secret of its own.
      initContainers:
        - name: migrate
          image: @app@:dev
          args: ["migrate"]
          env:
            - name: APP_ENV
              value: production
@url@          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities:
              drop: ["ALL"]
"##;

const K8S_SERVICE: &str = r##"apiVersion: v1
kind: Service
metadata:
  name: @name@
  labels:
    app.kubernetes.io/name: @name@
spec:
  selector:
    app.kubernetes.io/name: @name@
  ports:
    - name: http
      port: 80
      targetPort: http
"##;

const NETWORK_POLICY: &str = r##"# Only the service's HTTP port takes connections. What may call it is the cluster's to
# say: add a `from` to the rule.
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: @name@
  labels:
    app.kubernetes.io/name: @name@
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: @name@
  policyTypes: ["Ingress"]
  ingress:
    - ports:
        - port: http
"##;

const KUSTOMIZATION: &str = r##"# `make deploy`, or `kubectl apply -k .` from a pipeline (set the image under `images`).
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deployment.yaml
  - service.yaml
  - networkpolicy.yaml
"##;
