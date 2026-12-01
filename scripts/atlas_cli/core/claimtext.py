from __future__ import annotations

import re


_IMAGE_LINK = re.compile(r"!\[([^\]]*)\]\([^)]+\)")
_LINK = re.compile(r"\[([^\]]*)\]\([^)]+\)")
_WIKILINK = re.compile(r"!\[\[([^\]]+)\]\]|\[\[([^\]]+)\]\]")
_BOLD_PAIR = re.compile(r"(?<![A-Za-z0-9])\*\*(?=\S)(.+?)(?<=\S)\*\*(?![A-Za-z0-9])", re.DOTALL)
_DOUBLE_UNDERSCORE_PAIR = re.compile(r"(?<![A-Za-z0-9])__(?=\S)(.+?)(?<=\S)__(?![A-Za-z0-9])", re.DOTALL)
_BLOCKQUOTE_LINE = re.compile(r"(?m)^[ \t]*>+[ \t]?")


def _protect_inline_code(text: str, placeholders: dict[str, str]) -> str:
    """Protect CommonMark code spans, including runs of differing lengths."""
    output: list[str] = []
    index = 0
    while index < len(text):
        if text[index] != "`":
            output.append(text[index])
            index += 1
            continue

        opening_end = index
        while opening_end < len(text) and text[opening_end] == "`":
            opening_end += 1
        opening = text[index:opening_end]
        opening_length = len(opening)

        search = opening_end
        closing_end = None
        while search < len(text):
            next_tick = text.find("`", search)
            if next_tick == -1:
                break
            run_end = next_tick
            while run_end < len(text) and text[run_end] == "`":
                run_end += 1
            if run_end - next_tick == opening_length:
                closing_end = run_end
                break
            search = run_end

        if closing_end is None:
            output.append(opening)
            index = opening_end
            continue

        placeholder_index = len(placeholders)
        placeholder = f"\ue000{placeholder_index}\ue001"
        while placeholder in text or placeholder in placeholders:
            placeholder_index += 1
            placeholder = f"\ue000{placeholder_index}\ue001"
        content = re.sub(r"\s+", " ", text[opening_end:next_tick])
        placeholders[placeholder] = f"{opening}{content}{text[next_tick:closing_end]}"
        output.append(placeholder)
        index = closing_end
    return "".join(output)


def normalise_claim_text(text: str) -> str:
    """Return deterministic, idempotent plain text for exact gist claims."""
    text = _BLOCKQUOTE_LINE.sub("", text)

    placeholders: dict[str, str] = {}
    text = _protect_inline_code(text, placeholders)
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


_NAV_WORDS = {
    "back", "next", "previous", "prev", "up", "home", "index", "top",
    "return", "to", "see", "also", "contents", "toc",
}
_NAV_SEPARATORS = re.compile(r"[>\u203a\u00bb/|·•\-→←:]+")


def is_navigation_line(line: str) -> bool:
    """Return whether a line contains only navigation markup/short navigation language."""
    text = _IMAGE_LINK.sub("", line)
    text = _LINK.sub("", text)
    text = _WIKILINK.sub("", text)
    text = re.sub(r"^\s*(?:[-*+]|\d+[.)])\s+", "", text)
    text = _NAV_SEPARATORS.sub(" ", text)
    words = re.findall(r"[^\s]+", text)
    if not words:
        return True
    return all(
        word.strip("[](){}.,;").lower() in _NAV_WORDS
        or word.strip("[](){}.,;").isdigit()
        for word in words
    )


def evidence_text(body: str) -> str:
    """Drop navigation-only lines outside fenced code blocks."""
    if not isinstance(body, str):
        return ""
    output: list[str] = []
    fence_char = ""
    fence_length = 0
    for line in body.splitlines():
        opening = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", line)
        closing = re.match(r"^ {0,3}(`+|~+)[ \t]*$", line) if fence_char else None
        if fence_char:
            if closing and closing.group(1)[0] == fence_char and len(closing.group(1)) >= fence_length:
                fence_char = ""
                fence_length = 0
            output.append(line)
            continue
        if opening:
            fence_char = opening.group(1)[0]
            fence_length = len(opening.group(1))
            output.append(line)
            continue
        if not is_navigation_line(line):
            output.append(line)
    return "\n".join(output)
