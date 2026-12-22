# ADR 0058 — The lite module shape: one crate whose five layers are Rust modules, the layer rule checked by `seiva lint` from the source

- Status: Accepted (2026-12-22; built — see "Implementation status")
- Date: 2026-12-22
- Deciders: NgolaCloud
- Follows: ADR 0003 (module layering and where the facade is implemented)

## Context

A Seiva module has five layers — `facade`, `domain`, `application`,
`infrastructure`, `interface` — and, since ADR 0003, five crates, one per layer.
The crate graph is the enforcement: `domain` cannot name `infrastructure` because
its `Cargo.toml` does not list it, and the compiler refuses the import. That is
the strongest guarantee Rust offers for an architecture rule, and it is why the
rule has held across every reference module.

It has a price, and the price is paid up front, by the smallest modules:

- `seiva module new notes` writes **five `Cargo.toml` files and five `lib.rs`**
  before the developer has written a line of their own. A module that is one
  entity and three use cases is a dozen files of scaffolding.
- Every module adds five workspace members, five entries in `cargo metadata`, and
  five compilation units. In a project of ten small modules that is fifty crates.
- The review of 2026-12-22 named this as the framework's most visible
  over-engineering: the rule is right, but **requiring** it to be expressed as five
  crates puts the cost of a large module on a small one.

The layers themselves are not the problem. They are what makes a module movable
between the monolith and a microservice (`seiva service add`) and what keeps the
use cases free of transport and storage. What is negotiable is **how the rule is
enforced**: the crate graph is one way, a check over the source is another.

## Decision

**A module may be generated in a second shape, `lite` — one crate whose five
layers are Rust modules (`src/facade.rs` … `src/interface.rs`) — and the layer
rule for it is enforced by `seiva lint` reading each layer's source, not by the
crate graph. The five-crate shape, now called `layered`, stays the default.**

1. **The shape is chosen at birth and recorded.** `seiva module new <m> --shape
   lite` (also `seiva generate module`) writes `modules/<m>/` with one
   `Cargo.toml` (package `<m>`), `src/lib.rs` declaring the five layer modules,
   one file per layer, and `module.toml` carrying `shape = "lite"`. A
   `module.toml` with no `shape` key is `layered`, so every existing module keeps
   its meaning.
2. **Same layers, same sources.** The lite generator *is* the layered generator:
   it takes the five layer sources the layered shape writes and rewrites each
   cross-layer crate path (`notes_facade::`) into a sibling path
   (`crate::facade::`). A fix to a layer template reaches both shapes; they cannot
   drift into two scaffolds.
3. **Same rule, read from the source.** For a lite module the lint reads each
   layer's files and reports the names its code uses, *spelled as a layered
   manifest would declare them*: `crate::domain` → `<m>-domain`, `seiva_http::` →
   `seiva-http` (only crates the manifest declares), `orders::domain::` →
   `orders-domain`. These go into the **unchanged** rule (`check_layers`,
   data-layer neutrality, the tenant-scope policy). There is one rule, not a lite
   copy of it. The scan drops comments, string and char literals and lifetimes, so
   `"http://…"` or `// crate::interface` is not a path.
4. **No code outside a layer.** Any `.rs` under `src/` other than `lib.rs` and the
   five layers (`src/<layer>.rs`, `src/<layer>/**`) is a violation
   (`lite-unlayered-source`). Otherwise a `src/util.rs` would be code no layer rule
   reads.
5. **The composition root and `service add` follow the shape.** A lite module is
   one workspace member (`modules/<m>`), one path dependency of the app, and is
   reached as `<m>::interface::…` / `<m>::infrastructure::…`. `seiva service add
   <m>` reads the shape from `module.toml` and generates a service that links the
   one crate. A lite module moves to a microservice exactly as a layered one does.
6. **`generate operation` and `--data dorm` follow the shape.** `seiva
   generate operation <m> <op>` reads the shape and makes the same edit in a lite
   module's `src/facade.rs`, `src/application.rs` and `src/interface.rs` that it
   makes in the three layer crates. Only the file paths and the facade import
   (`use crate::facade::{..}` instead of `use <m>_facade::{..}`) differ.
   `--shape lite --data dorm` paves the same typed DORM adapter a layered
   module's `infrastructure` crate gets. It is appended to `src/infrastructure.rs`,
   behind a `dorm` feature of the lite crate with optional `dorm-core` /
   `dorm-derive`. With the feature off, the default, the crate's dependency
   tree holds no DORM crate. The DORM boundary is the layered one, held by the
   same feature.
7. **The reference.** `examples/bookmarks` is the scaffold's output, checked into
   the workspace. It is compiled, clippy'd and tested by the default CI gate, and
   `cargo-seiva`'s `examples_layering` gate asserts the lint *read* it layer by
   layer. It does not just assert that the lint found nothing.
8. **A module can change shape: `seiva module reshape <m> --to lite|layered`.**
   The conversion is computed whole, in memory, before anything is written, and it
   rewrites everything the shape touches. It is refused before any write if the
   files it touches have uncommitted git changes, so a reshape can always be undone
   with git (`--allow-dirty` overrides; `--dry-run` writes nothing). It rewrites:
   - **paths**, in code and comments but never inside string or char literals.
     `crate::domain` ↔ `<m>_domain`; inside a layer, its own `crate::` ↔
     `crate::<layer>::`; `$crate`; and the `super::` chain that climbs to the
     crate root, by the file's depth;
   - **include paths:** a layer's top file moves one directory deeper or
     shallower, so its `include_str!`/`include_bytes!`/`include!` paths gain or
     lose one `../`;
   - **manifests:**
     - layered → lite is the union of the five; a dependency or feature that two
       layers declare differently is refused;
     - lite → layered gives each layer the crates its source names (the scan of
       Decision 3) and its siblings by path;
     - a crate no layer names goes to `interface`, the transport shell, and the
       command says so. That is the crate only a macro expansion reaches, like
       `seiva-http` behind `#[seiva::controller]`;
     - a feature goes to the one layer that holds its dependencies and names it
       in `cfg(feature = ..)`;
   - **consumers:** the app, a split service, another module. Their dependency
     lines, their `"<m>/<feature>"` references and their `<m>::<layer>::` ↔
     `<m>_<layer>::` paths follow, and so do the workspace members and
     `module.toml`.

   It refuses, naming the file, what it cannot carry over faithfully:
   - a `crate::{..}` group spanning layers;
   - `#[path]` and `#[macro_export]`;
   - a crate-level inner attribute other than a lint level;
   - an include path pointing inside `src/`;
   - `tests/`, `benches/`, `examples/` or a build script;
   - a feature that spans two layers;
   - a dependency on the module that carries more than a `path`;
   - a glob workspace member.

## Alternatives considered

- **Keep five crates only.** The status quo, and the strongest guarantee. Not
  taken: it makes the cost of the rule the same for a module of 200 lines and one
  of 20 000, and that cost is the first thing a new user meets.
- **Three crates (`contract`, `core`, `adapters`).** It halves the count and still
  gets compiler enforcement for the seams that matter most. Not taken (yet): it
  introduces a *third* layout with its own rule mapping, merges layers whose
  separation ADR 0003 argues for, and still costs three manifests for a small
  module. If lite modules regularly outgrow one crate before they are worth five,
  this is the next ADR.
- **Make the layers optional — let a lite module have no `domain` or no
  `facade`.** Not taken: the facade is the contract that drives routes, OpenAPI,
  gRPC and `service add`; without it the module cannot be split or published. The
  layers are the architecture; only their *packaging* is optional.
- **Enforce with `pub(crate)` visibility instead of a lint.** Rust's privacy is
  about items, not directions: `crate::infrastructure` is visible to every sibling
  of the crate root, so no visibility setting forbids `domain → infrastructure`
  while allowing `application → domain`. It cannot express the rule.
- **Enforce with a `syn`-based or `rustc`-driver analysis.** More precise (it
  would see through macros), much heavier (a full parser, or a nightly driver),
  and it would make `cargo-seiva` the one tool that cannot build on stable. A
  token scan catches the honest mistake; the residual is recorded below.

## Consequences

- **Easier:** a module starts as one crate — one manifest, six source files —
  and joins the workspace as one member. Small modules no longer pay for the
  structure of large ones, and the layers are still there to grow into.
- **Weaker, and this is the trade:** for a lite module the compiler accepts a
  forbidden edge; only `seiva lint` refuses it. Measured on `examples/bookmarks`
  (2026-12-22): appending `use crate::interface::bookmarks_router;` to
  `src/domain.rs` **builds**, and the gate fails naming
  `bookmarks::domain → bookmarks-interface`. A lite project must run `seiva lint`
  in CI. The generated `lib.rs` says so.
- **What the source scan does not see** (known, accepted, dated 2026-12-22):
  - names reached only through a **macro expansion**. The generated interface
    never spells `seiva_http`, because `#[seiva::controller]` names it, so the lint
    sees `seiva`, not the transport. A layered manifest *declares* `seiva-http`, so
    for that crate the layered shape is stricter.
  - a crate imported under an **alias** in one file and used in another;
  - a **glob import** re-exported under a different name.
  
  Each of these is a way to walk around the lint on purpose. None is an honest
  mistake, and a lite module is small enough for review to see it.
- **Growing out of lite is a command, not a rewrite.** A module that outgrows one
  crate runs `seiva module reshape <m> --to layered` and gets the compiler's
  enforcement back. Its manifests are tighter than the scaffold's: each layer
  declares only what its code names. Measured: the reshaped `infrastructure` drops
  the `application` dependency that the layered scaffold declares and never uses.
  Going back is the same command. What a reshape refuses is refused whole, never
  half-converted.
- **Enforced by:**
  - `cargo-seiva`'s unit tests for the scanner (`src/lite.rs`);
  - the `examples_layering` gate (it reads `examples/bookmarks` layer by layer and
    fails on a forbidden edge — probe recorded above);
  - `seiva-cli`'s `tests/lite_shape.rs` through the real binary (generate, wire,
    lint refuses a forbidden edge and an unlayered file, `service add`, the
    refusals);
  - the scaffold's unit tests, which refuse any `<m>_<layer>` crate path surviving
    into a lite file;
  - `generated_lite_project_compiles_standalone`, which builds a generated project
    with a lite module, plus a generated `archive` operation, and their unit tests,
    against this checkout — the same proof the layered shape has (which now also
    compiles the operation) (probe: leaving the seed path one level off fails it
    with `couldn't read …/seed/record.csv`).

## Implementation status (2026-12-22)

**Built.** Decisions 1–8 are built and tested.

### Built

- `ModuleShape`, `module_shape`, `lite_module_files` and the shaped wiring
  (`add_module_to_workspace`, `add_shaped_module_to_app_manifest`,
  `wire_shaped_module_in_main`, `service_files_for_shape`) in
  `crates/seiva/src/scaffold.rs`; `--shape` on `seiva module new` and `seiva
  generate module`.
- The source scan and the `lite-unlayered-source` rule in
  `crates/cargo-seiva/src/lite.rs`, wired into `lint_project`,
  `scan_module_layers` and the tenant-scope scan.
- `seiva generate operation` on a lite module: `operation_paths_for_shape` and
  `add_operation_for_shape` in `crates/seiva/src/scaffold/operation.rs`.
- `--shape lite --data dorm`: `lite_module_files_with_dorm_adapter`, whose
  manifest union carries `[features]`. Measured in a generated project
  (2026-12-22): `cargo build -p tags` and `cargo build -p tags --features dorm`
  both build. `cargo clippy --features tags/dorm -D warnings` is clean. `cargo
  tree -e normal` has no DORM crate without the feature and `dorm-core` with it.
  The default `cargo test` does not build with the feature, because that would
  pull DORM into the DORM-free `check` job. The tests assert the generated text,
  and through the binary they assert the hint and the lint.
- `examples/bookmarks`, a default workspace member.
- `seiva module reshape` (Decision 8), in `crates/seiva-cli/src/reshape.rs`. Its
  unit tests cover the literal-aware rewrite, the exact round trip of a layer
  file, the depth of `super::`, the refusals and the feature reading.
  `crates/seiva-cli/tests/reshape.rs` exercises it through the binary:
  - a lite module with an operation and a split service goes to five crates
    and back with its five layer files byte-identical;
  - the app and the service follow;
  - the project **builds with its tests** in both shapes and passes `seiva lint`;
  - a `crate::{..}` group is refused before any write;
  - uncommitted git changes stop it.

  Each of these was probed: the build fails when the include shift is skipped
  (`couldn't read …/src/../seed/record.csv`), and the other two tests fail when
  their check is removed. Measured by hand on a layered `--data dorm` module
  (2026-12-22): layered → lite → layered leaves the five `lib.rs` identical, and
  the `dorm` feature returns to `infrastructure`. Clippy `-D warnings` with
  `--features dorm` is clean in both shapes.
