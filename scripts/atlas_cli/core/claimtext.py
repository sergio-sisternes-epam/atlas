from __future__ import annotations

import re


_IMAGE_LINK = re.compile(r"!\[([^\]]*)\]\([^)]+\)")
_LINK = re.compile(r"\[([^\]]*)\]\([^)]+\)")
_INLINE_CODE = re.compile(r"`([^`]+)`")
_BOLD_PAIR = re.compile(r"(?<![A-Za-z0-9])\*\*(?=\S)(.+?)(?<=\S)\*\*(?![A-Za-z0-9])", re.DOTALL)
_DOUBLE_UNDERSCORE_PAIR = re.compile(r"(?<![A-Za-z0-9])__(?=\S)(.+?)(?<=\S)__(?![A-Za-z0-9])", re.DOTALL)
_BLOCKQUOTE_LINE = re.compile(r"(?m)^[ \t]*>+[ \t]?")


def normalise_claim_text(text: str) -> str:
    """Return deterministic, idempotent plain text for exact gist claims."""
    text = _BLOCKQUOTE_LINE.sub("", text)

    placeholders: dict[str, str] = {}

    def protect(match: re.Match[str]) -> str:
        index = len(placeholders)
        placeholder = f"\ue000{index}\ue001"
        while placeholder in text:
            index += 1
            placeholder = f"\ue000{index}\ue001"
        code = re.sub(r"\s+", " ", match.group(1))
        placeholders[placeholder] = f"`{code}`"
        return placeholder

    text = _INLINE_CODE.sub(protect, text)
    text = _IMAGE_LINK.sub(r"\1", text)
    text = _LINK.sub(r"\1", text)
    text = _BOLD_PAIR.sub(r"\1", text)
    text = _DOUBLE_UNDERSCORE_PAIR.sub(r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()
    for placeholder, code in placeholders.items():
        text = text.replace(placeholder, code)
    return re.sub(r"\s+", " ", text).strip()


def normalised_contains(needle: str, haystack: str) -> bool:
    """Match an exact claim after whitespace and common Markdown normalisation."""
    normalised_needle = normalise_claim_text(needle)
    return bool(normalised_needle) and normalised_needle in normalise_claim_text(haystack)
