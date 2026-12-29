"""Deterministic data for the reader checks."""
from __future__ import annotations

import random

SEED = 20260101

# ---------------------------------------------------------------------------------
# Generated data.
# ---------------------------------------------------------------------------------

LATIN = ["Zürich", "São Paulo", "naïve", "Ærø", "señor", "Łódź", "crème brûlée"]
CJK = ["東京", "数据", "한국어", "データ分析", "北京大学"]
EMOJI = ["😀", "🚀 launch", "👩‍🔬", "a🙂b", "🇦🇺"]
PLAIN = ["alpha", "beta", "gamma", "delta", "x", "North West", "O'Neil", "a b  c"]
WORDS = PLAIN + LATIN + CJK + EMOJI
AWKWARD_NAMES = [
    "plain",
    "with space",
    "comma, inside",
    'quote "inside"',
    "größe",
    "列名",
    "emoji 😀",
    "semi;colon",
    "tab\there",
    "'apostrophe",
    "1starts_with_digit",
    "UPPER lower",
]


def rng(name):
    """A generator of its own for every table, so that tables do not depend on order."""
    return random.Random(f"{SEED}:{name}")


def some_floats(r, n):
    pool = [0.0, -0.0, 0.1, -0.1, 1 / 3, 1e-300, -1e300, 5e-324, 1.7976931348623157e308,
            123456789.125, 2.5, 1e15, 1e16, 1e17, 9007199254740993.0, 0.00001, 0.000009]
    return [r.choice(pool) if r.random() < 0.3 else r.uniform(-1e6, 1e6) for _ in range(n)]


def some_words(r, n, pool=WORDS):
    return [r.choice(pool) + (str(r.randrange(1000)) if r.random() < 0.5 else "") for _ in range(n)]


def holes(r, values, share=0.15):
    return [None if r.random() < share else v for v in values]
