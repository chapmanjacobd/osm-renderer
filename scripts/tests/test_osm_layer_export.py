"""Keep the native renderer layer catalog in sync with osm_layers.py."""

from __future__ import annotations

import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts"))

from osm_layers import layer_catalog_payload  # noqa: E402


def test_rust_layer_catalog_matches_python_source() -> None:
    expected = json.dumps(layer_catalog_payload(), indent=2, sort_keys=True) + "\n"
    actual = (REPO_ROOT / "apps/osm-renderer/layers.json").read_text(encoding="utf-8")
    assert actual == expected
