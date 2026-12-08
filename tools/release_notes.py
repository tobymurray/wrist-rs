"""What release/NOTES.md says that both the gate and the recipe read."""
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]


def stock_version(root=ROOT):
    """The stock version the release notes name, from their `Stock firmware` row, or None."""
    m = re.search(r'^\| \*\*Stock firmware\*\* \| \*\*([0-9.]+)\*\*', (root / 'release/NOTES.md').read_text(), re.M)
    return m[1] if m else None
