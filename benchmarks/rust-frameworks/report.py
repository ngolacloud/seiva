#!/usr/bin/env python3
"""Turns one results/<stamp>/ directory of run.sh into results.md.

Every figure is the MEDIAN over the rounds, with the min-max spread next to
it, so a single noisy round can neither make nor break a framework. Rows whose
requests did not all answer the expected status are flagged, never hidden.
Standard library only.
"""

import csv
import statistics
import sys
from pathlib import Path

ORDER = ["axum", "actix", "poem", "rocket", "loco", "seiva", "seiva-quiet"]
PASSES = [
    ("get", "GET /health, closed loop"),
    ("post", "POST /v1/notes, closed loop"),
]


def rows(path):
    if not path.exists():
        return []
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def med(values):
    return statistics.median(values) if values else float("nan")


def spread(values, fmt):
    if not values:
        return "n/a"
    return f"{fmt(med(values))} ({fmt(min(values))}–{fmt(max(values))})"


def thousands(x):
    return f"{x:,.0f}".replace(",", " ")


def ms(x):
    return f"{x:.3f}"


def mib(kib):
    return f"{kib / 1024:.1f}"


def ordered(names):
    return [n for n in ORDER if n in names] + sorted(n for n in names if n not in ORDER)


def load_section(load):
    out = []
    by = {}
    for r in load:
        by.setdefault((r["framework"], r["pass"]), []).append(r)
    names = ordered({r["framework"] for r in load})
    rounds = len({r["round"] for r in load})
    bad = [r for r in load if r["ok"] != r["total"] or int(r["total"]) == 0]

    for key, title in PASSES:
        base = med([float(r["rps"]) for r in by.get(("axum", key), [])])
        out += [f"### {title}", "",
                "| framework | req/s median (min–max) | vs axum | p50 ms | p99 ms |",
                "|---|---:|---:|---:|---:|"]
        for n in names:
            rs = by.get((n, key), [])
            rps = [float(r["rps"]) for r in rs]
            rel = f"{100 * med(rps) / base:.0f}%" if base == base and base else "n/a"
            out.append(
                f"| {n} | {spread(rps, thousands)} | {rel} | "
                f"{ms(med([float(r['p50_ms']) for r in rs]))} | "
                f"{ms(med([float(r['p99_ms']) for r in rs]))} |"
            )
        out.append("")

    out += ["### POST /v1/notes at a fixed rate (latency-corrected)", "",
            "Same offered load for everyone, so the latencies compare like for like.", "",
            "| framework | achieved req/s | p50 ms median (min–max) | p99 ms median (min–max) |",
            "|---|---:|---:|---:|"]
    for n in names:
        rs = by.get((n, "rate"), [])
        out.append(
            f"| {n} | {thousands(med([float(r['rps']) for r in rs]))} | "
            f"{spread([float(r['p50_ms']) for r in rs], ms)} | "
            f"{spread([float(r['p99_ms']) for r in rs], ms)} |"
        )
    out.append("")

    out += ["### Resident memory (MiB)", "",
            "| framework | idle after start | peak after all passes |", "|---|---:|---:|"]
    for n in names:
        rs = [r for r in load if r["framework"] == n and r["pass"] == "rate"]
        idle = [float(r["rss_idle_kib"]) for r in rs if r["rss_idle_kib"] != "NA"]
        peak = [float(r["rss_peak_kib"]) for r in rs if r["rss_peak_kib"] != "NA"]
        out.append(f"| {n} | {spread(idle, mib)} | {spread(peak, mib)} |")
    out.append("")

    busy = [float(r["busy_cpus"]) for r in load]
    out += [f"Rounds: {rounds}. CPUs busy machine-wide just before each pass (server stopped): "
            f"median {med(busy):.2f}, max {max(busy):.2f}.", ""]
    if bad:
        out += ["**Rows with non-expected statuses (excluded from nothing; read with care):**", ""]
        out += [f"- round {r['round']} {r['framework']} {r['pass']}: {r['ok']}/{r['total']}" for r in bad]
    else:
        out.append("Every request of every measured pass answered the expected status (200 or 201).")
    out.append("")
    return out


def compile_section(comp):
    out = ["### Build", "",
           "| framework | units compiled | clean release build s | incremental debug rebuild s "
           "| binary MiB | stripped MiB |",
           "|---|---:|---:|---:|---:|---:|"]
    by = {r["framework"]: r for r in comp}
    for n in ordered(set(by)):
        r = by[n]
        out.append(
            f"| {n} | {r['units']} | {r['clean_release_s']} | {r['incr_debug_s']} | "
            f"{int(r['binary_bytes']) / 2**20:.1f} | {int(r['stripped_bytes']) / 2**20:.1f} |"
        )
    busy = [float(r["busy_cpus"]) for r in comp]
    out += ["", f"One clean build per framework. CPUs busy before each build: max {max(busy):.2f}.", ""]
    return out


def main():
    d = Path(sys.argv[1])
    out = [f"# Results `{d.name}`", ""]
    meta = d / "meta.txt"
    if meta.exists():
        out += ["```", meta.read_text().rstrip(), "```", ""]
    load = rows(d / "load.tsv")
    comp = rows(d / "compile.tsv")
    if load:
        out += load_section(load)
    if comp:
        out += compile_section(comp)
    print("\n".join(out))


if __name__ == "__main__":
    main()
