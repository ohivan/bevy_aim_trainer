#!/usr/bin/env python3
"""Sync KovaaK's benchmark definitions from evxl.app + KovaaK's public JSON API
into normalized, local JSON files under `benchmarks/`.

How it works (no fragile HTML scraping):
1. Fetches `https://evxl.app/groups/kovaaks` and reads its preloaded SvelteKit
   group route chunk to dynamically discover the bundled KovaaK's benchmark
   manifest chunk (no hardcoded Vite chunk hashes).
2. Parses the embedded JSON array of KovaaK's benchmarks (difficulty tabs,
   rank names, rank hex colors, categories, subcategories, scenario counts,
   playlist sharecodes, calculation rules, and `kovaaksBenchmarkId`s).
3. Politely fetches each difficulty's scenario list and rank score thresholds
   from KovaaK's public JSON endpoint:
   `https://kovaaks.com/webapp-backend/benchmarks/player-progress-rank-benchmark`
4. Writes one normalized lowercase JSON file per benchmark into `benchmarks/`
   plus a `benchmarks/index.json` manifest.

Usage:
    # Sync all non-hidden KovaaK's benchmarks (polite 0.15s delay per request):
    python3 scripts/sync_evxl_benchmarks.py

    # Sync specific benchmark families (repeatable case-insensitive filter):
    python3 scripts/sync_evxl_benchmarks.py --filter "Viscose" --filter "Voltaic S5"

    # Resume / update without re-fetching existing JSON files:
    python3 scripts/sync_evxl_benchmarks.py --skip-existing

    # Adjust polite delay between KovaaK's API requests (seconds):
    python3 scripts/sync_evxl_benchmarks.py --delay 0.25
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import re
import sys
import time
import unicodedata
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

EVXL_BASE_URL = "https://evxl.app"
EVXL_KOVAAKS_GROUP_URL = f"{EVXL_BASE_URL}/groups/kovaaks"
KOVAAKS_BENCHMARK_API = (
    "https://kovaaks.com/webapp-backend/benchmarks/player-progress-rank-benchmark"
)
# Blank/valid 64-bit SteamID64 used solely to retrieve public benchmark scenario
# names and rank_maxes thresholds (no user scores are stored).
PUBLIC_STEAM_ID = "76561198000000000"
USER_AGENT = "bevy-aim-trainer-benchmark-sync/1.0 (local offline cache; polite sequential)"
SCHEMA_VERSION = 1

VOLTAIC_RANK_LADDERS: list[list[str]] = [
    [
        "iron",
        "bronze",
        "silver",
        "gold",
        "platinum",
        "diamond",
        "jade",
        "master",
        "grandmaster",
        "nova",
        "astra",
        "celestial",
        "ascended",
        "eclipse",
    ],
    [
        "iron",
        "bronze",
        "silver",
        "gold",
        "platinum",
        "diamond",
        "jade",
        "swift",
        "elusive",
        "kinetic",
        "celerity",
        "hypersonic",
    ],
    [
        "nova",
        "astra",
        "celestial",
        "stellaris",
        "lunara",
        "solara",
    ],
]

HARMONIC_SOURCE_CALCS = {
    "vt-energy",
    "generic-energy",
    "generic-energy-uncapped",
    "val-energy",
    "grit-energy",
    "realm-energy",
    "good-energy",
    "ca-s1",
    "ra-s4",
    "ra-s5",
    "jade-palace",
    "envision-static",
    "avasive-s2",
    "snakbox",
}

ENERGY_SOURCE_CALCS = {
    "generic-energy-alt",
    "aimbeast-cubic-energy",
    "rxzu",
}

TOP_N_SOURCE_CALCS = {
    "selectable-top-n",
    "dojo",
    "dojo2",
    "dojo3",
    "tsk",
    "aplus-s1",
    "aplus-alt",
}


def http_get_text(url: str, timeout: float = 20.0, retries: int = 3) -> str:
    """Perform a polite HTTP GET with clear User-Agent and backoff on 429/5xx."""
    last_err: Exception | None = None
    for attempt in range(retries):
        req = urllib.request.Request(
            url,
            headers={
                "User-Agent": USER_AGENT,
                "Accept": "application/json, text/javascript, text/html;q=0.9, */*;q=0.8",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                charset = resp.headers.get_content_charset() or "utf-8"
                return resp.read().decode(charset, errors="replace")
        except urllib.error.HTTPError as err:
            last_err = err
            if err.code in (429, 500, 502, 503, 504) and attempt + 1 < retries:
                retry_after = err.headers.get("Retry-After")
                wait = float(retry_after) if retry_after and retry_after.isdigit() else (1.5 * (2**attempt))
                print(f"  [retry {attempt + 1}/{retries}] HTTP {err.code} for {url}, sleeping {wait:.1f}s", file=sys.stderr)
                time.sleep(wait)
                continue
            raise
        except (urllib.error.URLError, TimeoutError) as err:
            last_err = err
            if attempt + 1 < retries:
                wait = 1.5 * (2**attempt)
                print(f"  [retry {attempt + 1}/{retries}] {err} for {url}, sleeping {wait:.1f}s", file=sys.stderr)
                time.sleep(wait)
                continue
            raise
    assert last_err is not None
    raise last_err


def slugify(name: str) -> str:
    """Convert a benchmark name into a clean lowercase ASCII filename stem."""
    normalized = unicodedata.normalize("NFKD", name)
    ascii_only = normalized.encode("ascii", "ignore").decode("ascii")
    slug = re.sub(r"[^a-z0-9]+", "_", ascii_only.lower()).strip("_")
    return slug or "benchmark"


def normalize_rank_calculation(source_calc: str | None) -> str:
    """Map evxl.app's rankCalculation identifier to our normalized calculation mode."""
    if not source_calc:
        return "basic"
    key = source_calc.strip().lower()
    if key == "basic":
        return "basic"
    if key == "complete":
        return "complete"
    if key in HARMONIC_SOURCE_CALCS:
        return "harmonic"
    if key in ENERGY_SOURCE_CALCS:
        return "energy"
    if key in TOP_N_SOURCE_CALCS:
        return "top_n"
    return "basic"


def parse_js_json_parse_array(js_source: str) -> list[dict[str, Any]]:
    """Extract the array passed to `JSON.parse(...)` inside a bundled JS chunk."""
    # Backtick template literal: JSON.parse(`[...]`)
    m = re.search(r"JSON\.parse\(`(\[.*\])`\)", js_source, re.DOTALL)
    if m:
        raw = m.group(1)
        # Unescape JS template-literal escapes (`\``, `\$`, `\\`) carefully
        raw = re.sub(r"\\([`$\\])", r"\1", raw)
        return json.loads(raw)

    # Single-quoted literal: JSON.parse('[...]')
    m = re.search(r"JSON\.parse\('(\[.*\])'\)", js_source, re.DOTALL)
    if m:
        raw = m.group(1)
        raw = re.sub(r"\\(['\\])", r"\1", raw)
        return json.loads(raw)

    # Double-quoted literal: JSON.parse("[...]")
    m = re.search(r'JSON\.parse\("(\[.*\])"\)', js_source, re.DOTALL)
    if m:
        # Decode outer JS string literal first, then JSON-parse its payload
        inner = json.loads(f'"{m.group(1)}"')
        return json.loads(inner)

    raise RuntimeError("Could not locate JSON.parse([...]) payload in evxl.app chunk")


def discover_evxl_kovaaks_benchmarks() -> list[dict[str, Any]]:
    """Discover and download evxl.app's bundled KovaaK's benchmark manifest JSON."""
    print(f"Fetching {EVXL_KOVAAKS_GROUP_URL} ...")
    html = http_get_text(EVXL_KOVAAKS_GROUP_URL)

    # Identify the SvelteKit page node ID from the hydration script (e.g. node_ids: [0, 10])
    node_id_match = re.search(r"node_ids\s*:\s*\[\s*\d+\s*,\s*(\d+)\s*\]", html)
    target_node_id = node_id_match.group(1) if node_id_match else "10"

    node_href_match = re.search(
        rf'href="([^"]*?_app/immutable/nodes/{re.escape(target_node_id)}\.[^"]+\.js)"',
        html,
    )
    if not node_href_match:
        raise RuntimeError(
            f"Could not find preloaded SvelteKit node {target_node_id} chunk in {EVXL_KOVAAKS_GROUP_URL}"
        )

    node_url = urllib.parse.urljoin(EVXL_KOVAAKS_GROUP_URL, node_href_match.group(1))
    print(f"Inspecting SvelteKit route chunk: {node_url}")
    node_js = http_get_text(node_url)

    # Collect all chunk imports: import { c as Se } from "../chunks/XXXX.js"
    ident_to_chunk: dict[str, str] = {}
    all_chunks: list[str] = []
    for m in re.finditer(r'import\s*\{([^}]+)\}\s*from\s*"([^"]+\.js)"', node_js):
        bindings, rel_path = m.group(1), m.group(2)
        chunk_url = urllib.parse.urljoin(node_url, rel_path)
        all_chunks.append(chunk_url)
        for part in bindings.split(","):
            part = part.strip()
            if " as " in part:
                _, alias = part.split(" as ", 1)
                ident_to_chunk[alias.strip()] = chunk_url
            elif part:
                ident_to_chunk[part] = chunk_url

    # Fast path: node 10 merges [...kovaaks, ...aimbeast] right at the top.
    candidate_urls: list[str] = []
    spread_match = re.search(r"\[\s*\.\.\.([A-Za-z0-9_$]+)\s*,\s*\.\.\.([A-Za-z0-9_$]+)\s*\]", node_js)
    if spread_match:
        for ident in (spread_match.group(1), spread_match.group(2)):
            url = ident_to_chunk.get(ident)
            if url and url not in candidate_urls:
                candidate_urls.append(url)

    for url in all_chunks:
        if url not in candidate_urls:
            candidate_urls.append(url)

    for chunk_url in candidate_urls:
        chunk_js = http_get_text(chunk_url)
        if '"kovaaksBenchmarkId"' in chunk_js and '"Voltaic' in chunk_js:
            data = parse_js_json_parse_array(chunk_js)
            print(f"Discovered KovaaK's manifest chunk ({len(data)} benchmarks): {chunk_url}")
            return data

    raise RuntimeError("Failed to discover KovaaK's benchmark manifest chunk on evxl.app")


def compute_rank_energy_thresholds(
    source_calc: str | None,
    difficulties: list[dict[str, Any]],
    diff_idx: int,
    rank_names: list[str],
) -> tuple[list[float], float, bool]:
    """Compute per-rank energy thresholds, lower offset, and uncapped flag
    matching evxl.app's rank calculation rules."""
    calc_key = (source_calc or "basic").strip().lower()
    diff = difficulties[diff_idx]
    diff_name = str(diff.get("difficultyName", "")).strip().lower()

    if not rank_names:
        return [], 0.0, False

    if calc_key == "vt-energy":
        lower_names = [r.strip().lower() for r in rank_names]
        for ladder in VOLTAIC_RANK_LADDERS:
            if lower_names[0] in ladder:
                start = ladder.index(lower_names[0])
                if all(
                    start + i < len(ladder) and ladder[start + i] == name
                    for i, name in enumerate(lower_names)
                ):
                    offset_base = 1000.0 if ladder[0] == "nova" else 100.0
                    thresholds = [offset_base + (start + i) * 100.0 for i in range(len(lower_names))]
                    lower_offset = 0.0 if diff_name == "novice" else 100.0
                    uncapped = diff_name in ("advanced", "elite (unofficial)")
                    return thresholds, lower_offset, uncapped

        # Fallback Voltaic offset by difficulty index
        prior_ranks = sum(len((d.get("rankColors") or {})) for d in difficulties[:diff_idx])
        thresholds = [float((prior_ranks + i + 1) * 100) for i in range(len(rank_names))]
        lower_offset = 0.0 if diff_idx == 0 else 100.0
        return thresholds, lower_offset, diff_name == "advanced"

    if calc_key in ("generic-energy", "generic-energy-uncapped"):
        prior_ranks = sum(len((d.get("rankColors") or {})) for d in difficulties[:diff_idx])
        thresholds = [float((prior_ranks + i + 1) * 100) for i in range(len(rank_names))]
        lower_offset = 100.0 if thresholds and thresholds[0] > 100.0 else 0.0
        return thresholds, lower_offset, calc_key == "generic-energy-uncapped"

    # Default 100-point steps per rank
    thresholds = [float((i + 1) * 100) for i in range(len(rank_names))]
    return thresholds, 0.0, False


def fetch_kovaaks_difficulty(benchmark_id: int) -> dict[str, Any]:
    """Fetch scenario list and score thresholds for a single KovaaK's benchmark ID."""
    url = (
        f"{KOVAAKS_BENCHMARK_API}"
        f"?benchmarkId={benchmark_id}&steamId={PUBLIC_STEAM_ID}&page=0&max=100"
    )
    return json.loads(http_get_text(url))


def normalize_benchmark(
    raw_bench: dict[str, Any],
    delay_secs: float,
) -> dict[str, Any]:
    """Fetch all difficulties for a benchmark and emit our normalized JSON schema."""
    bench_name = str(raw_bench["benchmarkName"]).strip()
    bench_id = slugify(bench_name)
    source_calc = raw_bench.get("rankCalculation")
    norm_calc = normalize_rank_calculation(source_calc)
    raw_diffs = raw_bench.get("difficulties") or []

    normalized_diffs: list[dict[str, Any]] = []
    for diff_idx, raw_diff in enumerate(raw_diffs):
        diff_name = str(raw_diff.get("difficultyName", "All")).strip()
        kovaaks_id = raw_diff.get("kovaaksBenchmarkId")
        if not isinstance(kovaaks_id, int) or kovaaks_id <= 0:
            print(f"  [skip] {bench_name} / {diff_name}: invalid kovaaksBenchmarkId={kovaaks_id}", file=sys.stderr)
            continue

        if delay_secs > 0:
            time.sleep(delay_secs)

        try:
            api_data = fetch_kovaaks_difficulty(kovaaks_id)
        except Exception as err:
            print(
                f"  [warn] Failed fetching {bench_name} / {diff_name} (id={kovaaks_id}): {err}",
                file=sys.stderr,
            )
            continue

        # Preserve exact insertion order of scenarios returned by KovaaK's API
        flat_scenarios: list[tuple[str, dict[str, Any]]] = []
        api_categories = api_data.get("categories") or {}
        if isinstance(api_categories, dict):
            for cat_obj in api_categories.values():
                if not isinstance(cat_obj, dict):
                    continue
                scenarios_map = cat_obj.get("scenarios") or {}
                if isinstance(scenarios_map, dict):
                    for scen_name, scen_obj in scenarios_map.items():
                        if isinstance(scen_obj, dict):
                            flat_scenarios.append((scen_name, scen_obj))

        # Rank tiers from evxl.app's rankColors (falling back to KovaaK's ranks[1:])
        raw_rank_colors = raw_diff.get("rankColors") or {}
        if isinstance(raw_rank_colors, dict) and raw_rank_colors:
            rank_pairs = [(str(k).strip(), str(v).strip()) for k, v in raw_rank_colors.items()]
        else:
            api_ranks = (api_data.get("ranks") or [])[1:]
            rank_pairs = [
                (str(r.get("name", f"Rank {i + 1}")).strip(), str(r.get("color", "#ffffff")).strip())
                for i, r in enumerate(api_ranks)
                if isinstance(r, dict)
            ]

        energy_thresholds, lower_offset, uncapped = compute_rank_energy_thresholds(
            source_calc, raw_diffs, diff_idx, [name for name, _ in rank_pairs]
        )

        ranks = [
            {
                "name": r_name,
                "color": r_color,
                "energy_threshold": energy_thresholds[i] if i < len(energy_thresholds) else None,
            }
            for i, (r_name, r_color) in enumerate(rank_pairs)
        ]

        # Slice flat scenarios sequentially into evxl.app's categories -> subcategories
        cursor = 0
        normalized_cats: list[dict[str, Any]] = []
        for raw_cat in raw_diff.get("categories") or []:
            cat_name = str(raw_cat.get("categoryName", "")).strip()
            cat_color = raw_cat.get("color")
            normalized_subs: list[dict[str, Any]] = []
            for raw_sub in raw_cat.get("subcategories") or []:
                sub_name = str(raw_sub.get("subcategoryName", "")).strip()
                sub_color = raw_sub.get("color")
                expected_count = int(raw_sub.get("scenarioCount") or 0)
                sub_scenarios: list[dict[str, Any]] = []
                for _ in range(expected_count):
                    if cursor >= len(flat_scenarios):
                        break
                    scen_name, scen_obj = flat_scenarios[cursor]
                    cursor += 1
                    raw_maxes = scen_obj.get("rank_maxes") or []
                    thresholds = [float(x) for x in raw_maxes]
                    leaderboard_id = scen_obj.get("leaderboard_id")
                    sub_scenarios.append(
                        {
                            "name": scen_name,
                            "leaderboard_id": int(leaderboard_id) if isinstance(leaderboard_id, int) else None,
                            "thresholds": thresholds,
                        }
                    )
                normalized_subs.append(
                    {
                        "name": sub_name,
                        "color": sub_color,
                        "scenarios": sub_scenarios,
                    }
                )
            normalized_cats.append(
                {
                    "name": cat_name,
                    "color": cat_color,
                    "subcategories": normalized_subs,
                }
            )

        if cursor != len(flat_scenarios):
            print(
                f"  [note] {bench_name} / {diff_name}: consumed {cursor}/{len(flat_scenarios)} API scenarios",
                file=sys.stderr,
            )

        raw_sel = raw_diff.get("scenarioSelection")
        scenario_selection = None
        if isinstance(raw_sel, dict):
            scenario_selection = {
                "enabled": bool(raw_sel.get("enabled", True)),
                "select_count": int(raw_sel.get("selectCount", 0)),
                "base_rank_score_count": int(raw_sel.get("baseRankScoreCount", 0)),
                "full_pool_rank_score_count": (
                    int(raw_sel["fullPoolRankScoreCount"])
                    if raw_sel.get("fullPoolRankScoreCount") is not None
                    else None
                ),
                "min_per_category": int(raw_sel.get("minPerCategory", 0)),
                "min_per_subcategory": int(raw_sel.get("minPerSubcategory", 0)),
            }

        normalized_diffs.append(
            {
                "name": diff_name,
                "kovaaks_benchmark_id": kovaaks_id,
                "sharecode": raw_diff.get("sharecode") or None,
                "ranks": ranks,
                "energy_lower_offset": lower_offset,
                "uncapped_energy": uncapped,
                "scenario_selection": scenario_selection,
                "categories": normalized_cats,
            }
        )

    return {
        "schema_version": SCHEMA_VERSION,
        "id": bench_id,
        "name": bench_name,
        "abbreviation": raw_bench.get("abbreviation"),
        "color": raw_bench.get("color"),
        "spreadsheet_url": raw_bench.get("spreadsheetURL"),
        "date_added": raw_bench.get("dateAdded"),
        "last_updated": raw_bench.get("lastUpdated"),
        "rank_calculation": norm_calc,
        "source_rank_calculation": source_calc,
        "difficulties": normalized_diffs,
    }


def count_scenarios(pack: dict[str, Any]) -> int:
    total = 0
    for diff in pack.get("difficulties", []):
        for cat in diff.get("categories", []):
            for sub in cat.get("subcategories", []):
                total += len(sub.get("scenarios", []))
    return total


def write_json_atomic(path: Path, payload: dict[str, Any]) -> None:
    tmp_path = path.with_suffix(path.suffix + ".tmp")
    tmp_path.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    tmp_path.replace(path)


def rebuild_index(output_dir: Path) -> Path:
    """Scan all synced benchmark JSON files in `output_dir` and write `index.json`."""
    entries: list[dict[str, Any]] = []
    for path in sorted(output_dir.glob("*.json")):
        if path.name in ("index.json", "example.json"):
            continue
        try:
            pack = json.loads(path.read_text(encoding="utf-8"))
        except Exception as err:
            print(f"  [warn] Skipping unreadable {path.name} in index: {err}", file=sys.stderr)
            continue
        entries.append(
            {
                "id": pack.get("id", path.stem),
                "name": pack.get("name", path.stem),
                "file": path.name,
                "abbreviation": pack.get("abbreviation"),
                "color": pack.get("color"),
                "rank_calculation": pack.get("rank_calculation", "basic"),
                "source_rank_calculation": pack.get("source_rank_calculation"),
                "difficulty_count": len(pack.get("difficulties", [])),
                "scenario_count": count_scenarios(pack),
            }
        )

    entries.sort(key=lambda e: e["name"].lower())
    manifest = {
        "schema_version": SCHEMA_VERSION,
        "source": EVXL_BASE_URL,
        "synced_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "benchmark_count": len(entries),
        "benchmarks": entries,
    }
    index_path = output_dir / "index.json"
    write_json_atomic(index_path, manifest)
    return index_path


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Sync KovaaK's benchmark definitions from evxl.app into local JSON files."
    )
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=Path("benchmarks"),
        help="Destination directory for normalized benchmark JSON files (default: benchmarks/)",
    )
    parser.add_argument(
        "--filter",
        action="append",
        default=[],
        help="Case-insensitive substring filter on benchmark name (repeatable).",
    )
    parser.add_argument(
        "--include-hidden",
        action="store_true",
        help="Include hidden benchmarks from evxl.app.",
    )
    parser.add_argument(
        "--skip-existing",
        action="store_true",
        help="Skip benchmarks whose JSON file already exists in --output-dir.",
    )
    parser.add_argument(
        "--delay",
        type=float,
        default=0.15,
        help="Polite delay in seconds between KovaaK's API requests (default: 0.15).",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=None,
        help="Optional maximum number of benchmarks to sync.",
    )
    args = parser.parse_args()

    output_dir: Path = args.output_dir
    output_dir.mkdir(parents=True, exist_ok=True)

    raw_benchmarks = discover_evxl_kovaaks_benchmarks()
    selected: list[dict[str, Any]] = []
    filters = [f.lower() for f in args.filter]
    for b in raw_benchmarks:
        if not args.include_hidden and b.get("hidden") is True:
            continue
        name = str(b.get("benchmarkName", ""))
        if filters and not any(flt in name.lower() for flt in filters):
            continue
        selected.append(b)

    if args.limit is not None:
        selected = selected[: args.limit]

    print(f"Syncing {len(selected)} KovaaK's benchmark(s) into {output_dir}/ ...")

    used_slugs: set[str] = set()
    synced = 0
    skipped = 0

    for idx, raw_bench in enumerate(selected, start=1):
        name = str(raw_bench.get("benchmarkName", "")).strip()
        slug = slugify(name)
        if slug in used_slugs:
            suffix = 2
            while f"{slug}_{suffix}" in used_slugs:
                suffix += 1
            slug = f"{slug}_{suffix}"
        used_slugs.add(slug)

        target_path = output_dir / f"{slug}.json"
        if args.skip_existing and target_path.exists():
            skipped += 1
            continue

        diffs_count = len(raw_bench.get("difficulties") or [])
        print(f"[{idx}/{len(selected)}] {name} ({diffs_count} diff(s)) -> {target_path.name}")
        pack = normalize_benchmark(raw_bench, delay_secs=args.delay)
        pack["id"] = slug
        if not pack["difficulties"]:
            print(f"  [warn] Skipping {name}: no difficulties fetched", file=sys.stderr)
            continue

        write_json_atomic(target_path, pack)
        synced += 1

    index_path = rebuild_index(output_dir)
    print(
        f"Done! Synced {synced} benchmark(s), skipped {skipped}, "
        f"manifest written to {index_path}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
