from __future__ import annotations

import re


_IMAGE_LINK = re.compile(r"!\[([^\]]*)\]\([^)]+\)")
_LINK = re.compile(r"\[([^\]]*)\]\([^)]+\)")
_BLOCKQUOTE = re.compile(r"(?m)^\s*>+\s?")
_INLINE_CODE = re.compile(r"`([^`]+)`")
_BOLD_PAIR = re.compile(r"(?<![A-Za-z0-9])\*\*(?=\S)(.+?)(?<=\S)\*\*(?![A-Za-z0-9])")
_DOUBLE_UNDERSCORE_PAIR = re.compile(r"(?<![A-Za-z0-9])__(?=\S)(.+?)(?<=\S)__(?![A-Za-z0-9])")
_DUNDER_NAMES = frozenset({
    "init", "new", "main", "name", "str", "repr", "eq", "hash", "len",
    "iter", "next", "call", "enter", "exit", "getattr", "setattr", "slots",
})


def normalise_claim_text(text: str) -> str:
    """Return deterministic plain text for exact gist-claim comparisons."""
    parts: list[str] = []
    cursor = 0
    for match in _INLINE_CODE.finditer(text):
        if match.start() > cursor:
            parts.append(_normalise_markup_segment(text[cursor:match.start()]))
        parts.append(match.group(1))
        cursor = match.end()
    if cursor < len(text):
        parts.append(_normalise_markup_segment(text[cursor:]))
    return re.sub(r"\s+", " ", "".join(parts)).strip()


def _normalise_markup_segment(text: str) -> str:
    text = _BLOCKQUOTE.sub("", text)
    text = _IMAGE_LINK.sub(r"\1", text)
    text = _LINK.sub(r"\1", text)
    text = _BOLD_PAIR.sub(r"\1", text)
    def strip_double_underscores(match: re.Match[str]) -> str:
        inner = match.group(1)
        if inner in _DUNDER_NAMES:
            return match.group(0)
        return inner
    text = _DOUBLE_UNDERSCORE_PAIR.sub(strip_double_underscores, text)
    return re.sub(r"\s+", " ", text)


def normalised_contains(needle: str, haystack: str) -> bool:
    """Match an exact claim after whitespace and common Markdown normalisation."""
    normalised_needle = normalise_claim_text(needle)
    return bool(normalised_needle) and normalised_needle in normalise_claim_text(haystack)
