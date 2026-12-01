from __future__ import annotations

import re


_IMAGE_LINK = re.compile(r"!\[([^\]]*)\]\([^)]+\)")
_LINK = re.compile(r"\[([^\]]*)\]\([^)]+\)")
_BLOCKQUOTE = re.compile(r"(?m)^\s*>+\s?")


def normalise_claim_text(text: str) -> str:
    """Return deterministic plain text for exact gist-claim comparisons."""
    text = _BLOCKQUOTE.sub("", text)
    text = _IMAGE_LINK.sub(r"\1", text)
    text = _LINK.sub(r"\1", text)
    text = text.replace("**", "").replace("__", "").replace("`", "")
    return re.sub(r"\s+", " ", text).strip()


def normalised_contains(needle: str, haystack: str) -> bool:
    """Match an exact claim after whitespace and common Markdown normalisation."""
    normalised_needle = normalise_claim_text(needle)
    return bool(normalised_needle) and normalised_needle in normalise_claim_text(haystack)
