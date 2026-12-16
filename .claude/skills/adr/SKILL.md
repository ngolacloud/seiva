---
name: adr
description: Implement a Seiva ADR end to end, or pick the next one that is ready. Use when asked to build, implement or deliver an ADR ("/adr 0039", "/adr"), or when a task is "make ADR NNNN real". Not for writing a new ADR — that is seiva-community-adr.
---

# Implement an ADR

`/adr <number>` implements that ADR. `/adr` with no argument implements the next
ADR that is **ready** — one whose own dependencies are built.

This skill exists because an ADR is a decision, not a plan. Turning one into code
is where agents go wrong in two specific ways, both seen in this repository: they
report a capability as absent after searching only for the names the ADR itself
uses, and they spend hours on a task that was blocked in the first ten minutes.
Everything below is aimed at those two failures.

## 0 · Which ADR, and is it ready

```sh
cargo test -p cargo-seiva --locked --test adr_implementation_order -- --nocapture
```

That prints the order, derived from each ADR's `- Follows:` line over the set that
declares `Nothing in this Decision is built`. **Layer 1 is ready now; layer 2 waits
on layer 1.**

- With a number: if it is not in layer 1, say which ADR it waits for and **ask**
  whether to do the dependency first or to absorb it. Do not silently build half of
  a dependency inside another ADR's slice.
- With no number: take the lowest-numbered ADR in layer 1 and say which you took.
- If the ADR has no `## Implementation status` section, that is the first slice:
  measure and write it (see §1), then stop and report. 32 ADRs are in that state.

## 1 · Measure before you write a line

Read the ADR's **Decision** and its **Implementation status**. Then measure the
code, and measure it twice over:

1. **By symbol** — every type, trait, function and column the Decision names.
2. **By capability** — the words a *different* author would have used. An ADR that
   specifies "a durable job queue with leases" may be satisfied by code that never
   says `JobQueue`.

Both are required. On 2026-12-16 two ADRs in this repository were recorded as
"nothing built" when the capability was built under other names: ADR 0045's egress
guard lives in `seiva-webhooks`, not the crate the ADR names, and ADR 0040's JWKS
rotation was in `seiva-identity` all along. One search is not a measurement.

Write the finding into the ADR's status section **as a dated entry**, never as a
silent edit — the correction is the useful part.

## 2 · Slice it, and make each slice provable

One slice = one commit = one PR to `main`. A slice is wrongly sized if you cannot
state, in one sentence, the test that would fail without it.

For each slice: write the failing test first, then the code. Then **prove the gate
is not vacuous** — break the thing on purpose, see the gate name it, restore it,
see it green. A gate that has never failed has never been shown to look at your
file. Record both runs in the PR body.

## 3 · The gates, which are the definition of done

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUST_TEST_THREADS=4 cargo test --workspace --locked
cargo run -q -p seiva-cli --bin seiva -- doctor
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items
cargo deny check
mkdocs build --strict          # if docs/ changed
```

Crates in the workspace `exclude` list are **not** covered by `--workspace`; build
them the way CI does, with `--manifest-path`. Check `.github/workflows/ci.yml` for
the job list — it is the source of truth, not this file.

`cargo doc` and `mkdocs build --strict` are **two different gates** and neither
covers the other: the `docs` job renders the rustdoc with `-D warnings`, the
`site` job renders the written guides. A broken intra-doc link — a `[`Job`]` where
the type is `LeasedJob` — passes `mkdocs`, passes `clippy`, passes every test, and
fails `docs`. A new crate is where this bites, because its module docs are the
first prose nothing has rendered yet. Run it with the flags above; the bare
`cargo doc` CI does not run will not reproduce the failure.

Read a failure's exit code, not only its output. `cmd | grep` hides the status of
`cmd`, and an empty grep looks exactly like a pass.

## 4 · Do not stall — budgets and the stop rule

Each of these is a hard stop. When one trips, **write down what you learned and
report**; a partial result with a measured reason beats an hour of silence.

| situation | budget | what to do when it trips |
| --- | --- | --- |
| the same test failing for the same reason | 3 attempts | stop; report the failure and the two hypotheses you ruled out |
| a build or test command | 15 minutes | stop; report what it was waiting on |
| a tool, service or credential that is missing | 1 attempt | stop; name exactly what is missing and what it blocks |
| CI red on a cause you did not introduce | 0 attempts | measure the base commit first; if the base is red too, say so and do not chase it |
| the whole slice, with nothing committed | 90 minutes | stop; commit what is provable, open a draft PR, list what remains |

Two rules that prevent most of the stalling:

- **Do everything that does not depend on the unknown, first.** A blocked question
  rarely blocks the whole slice.
- **Never wait by polling.** Use a background watch and keep working; if an answer
  cannot arrive, say so instead of waiting for it.

## 5 · Report

The PR body states, for each requirement of the Decision: the code, the test, the
command, the result, and the limitation. Classify each as **verified**, **partial**,
**blocked** or **not started** — and never present a double, a fixture or a
simulator as a real integration. Finish by updating the ADR's `## Implementation
status` to match what is now true, in **both** languages: the `adr_front_matter`
gate compares the pair's status word and date, and `docs_pairs_keep_their_structure`
compares headings, table rows and code fences, so the Portuguese sibling must mirror
the structure exactly.
