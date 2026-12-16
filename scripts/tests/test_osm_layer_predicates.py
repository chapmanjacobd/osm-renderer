"""Check representative OSM layer predicates against SQLite."""

from __future__ import annotations

import sqlite3
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts"))

from osm_layers import LAYER_SPECS, OSM_TAG_FIELDS

LAYER_WHERE = {spec.name: str(spec.where) for spec in LAYER_SPECS}
COLUMNS = tuple(field.replace(":", "_") for field in OSM_TAG_FIELDS)


def matches(layer: str, tags: dict[str, str]) -> bool:
    connection = sqlite3.connect(":memory:")
    columns = ", ".join(f"{column} TEXT" for column in COLUMNS)
    connection.execute(f"CREATE TABLE osm ({columns})")
    names = [field.replace(":", "_") for field in tags]
    values = list(tags.values())
    placeholders = ", ".join("?" for _ in values)
    connection.execute(
        f"INSERT INTO osm ({', '.join(names)}) VALUES ({placeholders})",
        values,
    )
    row = connection.execute(f"SELECT {LAYER_WHERE[layer]} FROM osm").fetchone()
    connection.close()
    return bool(row[0])


def test_recovered_mapping_fixes_match_expected_tags() -> None:
    cases = [
        ("osm_nightclubs", {"amenity": "nightclub"}, True),
        ("osm_fashion_beauty", {"shop": "clothes"}, True),
        ("osm_fashion_beauty", {"shop": "beauty"}, True),
        ("osm_vegetarian", {"diet:vegetarian": "yes"}, True),
        ("osm_vegetarian", {"diet:vegan": "only"}, True),
        ("osm_community_orgs", {"operator:type": "private_non_profit"}, True),
        ("osm_cuisine_seafood", {"shop": "seafood"}, True),
        ("osm_schools", {"amenity": "driving_school"}, True),
        ("osm_hospitals", {"healthcare:speciality": "cardiology"}, True),
        ("osm_emergency", {"emergency": "yes"}, True),
        ("osm_emergency", {"emergency": "no"}, False),
        ("osm_covered", {"covered": "partial"}, True),
        ("osm_covered", {"covered": "no"}, False),
        ("osm_seasonal", {"seasonal": "summer"}, True),
        ("osm_seasonal", {"seasonal": "no"}, False),
        ("osm_power", {"power_supply": "yes"}, True),
        ("osm_construction", {"construction": "residential"}, True),
    ]
    for layer, tags, expected in cases:
        assert matches(layer, tags) is expected, f"{layer} with {tags}"
