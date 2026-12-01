from __future__ import annotations

import re


_WIKILINK = re.compile(r"!\[\[([^\]]+)\]\]|\[\[([^\]]+)\]\]")
_BOLD_PAIR = re.compile(r"(?<![A-Za-z0-9])\*\*(?=\S)(.+?)(?<=\S)\*\*(?![A-Za-z0-9])", re.DOTALL)
_DOUBLE_UNDERSCORE_PAIR = re.compile(r"(?<![A-Za-z0-9])__(?=\S)(.+?)(?<=\S)__(?![A-Za-z0-9])", re.DOTALL)
_BLOCKQUOTE_LINE = re.compile(r"(?m)^[ \t]*>+[ \t]?")


def _find_closing_bracket(text: str, start: int) -> int | None:
    depth = 1
    index = start + 1
    while index < len(text):
        if text[index] == "\\":
            index += 2
            continue
        if text[index] == "[":
            depth += 1
        elif text[index] == "]":
            depth -= 1
            if depth == 0:
                return index
        index += 1
    return None


def _find_inline_destination_close(text: str, start: int) -> int | None:
    """Find the closing parenthesis of a CommonMark inline link."""
    index = start + 1
    if index < len(text) and text[index].isspace():
        while index < len(text) and text[index].isspace():
            index += 1

    if index < len(text) and text[index] == "<":
        index += 1
        while index < len(text):
            if text[index] == "\\":
                index += 2
                continue
            if text[index] == ">":
                index += 1
                break
            if text[index] in "\r\n":
                return None
            index += 1
        else:
            return None
    else:
        depth = 0
        while index < len(text):
            char = text[index]
            if char == "\\":
                index += 2
                continue
            if char == "(":
                depth += 1
            elif char == ")":
                if depth == 0:
                    return index
                depth -= 1
            elif char.isspace() and depth == 0:
                break
            index += 1

    while index < len(text) and text[index].isspace():
        index += 1
    if index >= len(text):
        return None
    if text[index] == ")":
        return index
    if text[index] not in "\"'(":
        return None

    quote = text[index]
    close_quote = ")" if quote == "(" else quote
    index += 1
    while index < len(text):
        char = text[index]
        if char == "\\":
            index += 2
            continue
        if char == close_quote:
            index += 1
            break
        index += 1
    else:
        return None
    while index < len(text) and text[index].isspace():
        index += 1
    return index if index < len(text) and text[index] == ")" else None


def _replace_inline_links(text: str) -> str:
    output: list[str] = []
    index = 0
    while index < len(text):
        marker = index
        if text[index] == "[":
            label_start = index
        elif text[index] == "!" and index + 1 < len(text) and text[index + 1] == "[":
            label_start = index + 1
        else:
            output.append(text[index])
            index += 1
            continue

        close = _find_closing_bracket(text, label_start)
        if close is None or close + 1 >= len(text) or text[close + 1] != "(":
            output.append(text[marker:index + 1])
            index += 1
            continue
        end = _find_inline_destination_close(text, close + 1)
        if end is None:
            output.append(text[marker:index + 1])
            index += 1
            continue
        label = text[label_start + 1:close]
        label = _replace_inline_links(label)
        output.append(label)
        index = end + 1
    return "".join(output)


def _strip_inline_links(text: str) -> str:
    output: list[str] = []
    index = 0
    while index < len(text):
        label_start = index + 1 if text[index] == "!" and index + 1 < len(text) and text[index + 1] == "[" else index
        if text[index] != "[" and label_start != index + 1:
            output.append(text[index])
            index += 1
            continue
        close = _find_closing_bracket(text, label_start)
        if close is None or close + 1 >= len(text) or text[close + 1] != "(":
            output.append(text[index])
            index += 1
            continue
        end = _find_inline_destination_close(text, close + 1)
        if end is None:
            output.append(text[index])
            index += 1
            continue
        index = end + 1
    return "".join(output)


def _inline_link_labels(text: str) -> list[str]:
    labels: list[str] = []
    index = 0
    while index < len(text):
        label_start = index + 1 if text[index] == "!" and index + 1 < len(text) and text[index + 1] == "[" else index
        if text[index] != "[" and label_start != index + 1:
            index += 1
            continue
        close = _find_closing_bracket(text, label_start)
        if close is None or close + 1 >= len(text) or text[close + 1] != "(":
            index += 1
            continue
        end = _find_inline_destination_close(text, close + 1)
        if end is None:
            index += 1
            continue
        label = text[label_start + 1:close]
        nested = _inline_link_labels(label)
        labels.extend(nested or [_replace_inline_links(label).strip()])
        index = end + 1
    return labels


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
        content = re.sub(r"\r\n|\r|\n", " ", text[opening_end:next_tick])
        placeholders[placeholder] = f"{opening}{content}{text[next_tick:closing_end]}"
        output.append(placeholder)
        index = closing_end
    return "".join(output)


def _strip_blockquote_prefixes(text: str) -> str:
    """Strip blockquote prefixes outside fenced blocks and inline code spans."""
    fence_protected = [False] * len(text)
    in_fence = False
    fence_char = ""
    fence_length = 0

    offset = 0
    for line_with_end in text.splitlines(keepends=True):
        line = line_with_end.rstrip("\r\n")
        candidate = line
        prefix = _BLOCKQUOTE_LINE.match(candidate)
        if prefix:
            candidate = candidate[prefix.end():]

        if in_fence:
            fence_protected[offset:offset + len(line_with_end)] = [True] * len(line_with_end)
            closing = re.match(r"^ {0,3}(`+|~+)[ \t]*$", candidate)
            if (closing and closing.group(1)[0] == fence_char
                    and len(closing.group(1)) >= fence_length):
                in_fence = False
                fence_char = ""
                fence_length = 0
        else:
            opening = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", candidate)
            if opening:
                fence_char = opening.group(1)[0]
                fence_length = len(opening.group(1))
                in_fence = True
                fence_protected[offset:offset + len(line_with_end)] = [True] * len(line_with_end)

        offset += len(line_with_end)

    inline_protected = fence_protected.copy()
    index = 0
    while index < len(text):
        if inline_protected[index] or text[index] != "`":
            index += 1
            continue

        opening_end = index
        while opening_end < len(text) and text[opening_end] == "`":
            opening_end += 1
        opening_length = opening_end - index

        search = opening_end
        closing_end = None
        while search < len(text):
            if fence_protected[search]:
                search += 1
                continue
            next_tick = text.find("`", search)
            if next_tick == -1:
                break
            if fence_protected[next_tick]:
                search = next_tick + 1
                continue
            run_end = next_tick
            while run_end < len(text) and text[run_end] == "`":
                run_end += 1
            if run_end - next_tick == opening_length:
                closing_end = run_end
                break
            search = run_end

        if closing_end is None:
            index = opening_end
            continue

        inline_protected[index:closing_end] = [True] * (closing_end - index)
        index = closing_end

    output: list[str] = []
    offset = 0
    for line_with_end in text.splitlines(keepends=True):
        line = line_with_end.rstrip("\r\n")
        newline = line_with_end[len(line):]
        if not any(fence_protected[offset:offset + len(line)]):
            match = _BLOCKQUOTE_LINE.match(line)
            if match and not inline_protected[offset + match.start()]:
                line = line[match.end():]
        output.append(line + newline)
        offset += len(line_with_end)

    if not text or text.endswith(("\n", "\r")):
        return "".join(output)
    return "".join(output)


def normalise_claim_text(text: str) -> str:
    """Return deterministic, idempotent plain text for exact gist claims."""

    text = _strip_blockquote_prefixes(text)

    placeholders: dict[str, str] = {}
    text = _protect_inline_code(text, placeholders)
    text = _replace_inline_links(text)
    text = _BOLD_PAIR.sub(r"\1", text)
    text = _DOUBLE_UNDERSCORE_PAIR.sub(r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()
    for placeholder, code in placeholders.items():
        text = text.replace(placeholder, code)
    return text


def normalised_contains(needle: str, haystack: str) -> bool:
    """Match an exact claim after whitespace and common Markdown normalisation."""
    normalised_needle = normalise_claim_text(needle)
    return bool(normalised_needle) and normalised_needle in normalise_claim_text(haystack)


_NAV_LABELS = {
    "back", "back to index", "back to top", "next", "previous", "prev",
    "up", "home", "index", "top", "contents", "table of contents", "toc",
}
_LINK_ONLY_SEPARATORS = re.compile(r"^[\s·•|_\-*→←«»><\u203a\u00bb/]*$")
_BREADCRUMB_SEPARATOR = re.compile(r"^[ \t]*[>\u203a\u00bb/][ \t]*$")


def _inline_link_spans(text: str) -> list[tuple[int, int]]:
    spans: list[tuple[int, int]] = []
    index = 0
    while index < len(text):
        label_start = index + 1 if text[index] == "!" and index + 1 < len(text) and text[index + 1] == "[" else index
        if text[index] != "[" and label_start != index + 1:
            index += 1
            continue
        close = _find_closing_bracket(text, label_start)
        if close is None or close + 1 >= len(text) or text[close + 1] != "(":
            index += 1
            continue
        end = _find_inline_destination_close(text, close + 1)
        if end is None:
            index += 1
            continue
        spans.append((index, end + 1))
        index = end + 1
    return spans


def _link_spans(text: str) -> list[tuple[int, int]]:
    spans = _inline_link_spans(text)
    spans.extend((match.start(), match.end()) for match in re.finditer(r"!?\[\[[^\]]+\]\]", text))
    return sorted(spans)


def is_navigation_line(line: str) -> bool:
    """Conservative navigation test: nav labels or breadcrumb markup only."""
    text = re.sub(r"^\s*(?:>\s*)+", "", line)
    text = re.sub(r"^\s*(?:[-*+]|\d+[.)])\s+", "", text)

    labels = _inline_link_labels(text)
    wikilabels = _WIKILINK.findall(text)
    for group in wikilabels:
        labels.append(next((part for part in group if part), ""))
    if not labels:
        return False

    remaining = _strip_inline_links(text)
    remaining = _WIKILINK.sub("", remaining)
    spans = _link_spans(text)
    if len(spans) >= 2:
        if text[:spans[0][0]].strip():
            return False
        gaps = [
            text[spans[index][1]:spans[index + 1][0]]
            for index in range(len(spans) - 1)
        ]
        if all(_BREADCRUMB_SEPARATOR.fullmatch(gap) for gap in gaps):
            tail = text[spans[-1][1]:].strip()
            if not tail:
                return True
            separator = re.match(r"^([>\u203a\u00bb/])[ \t]*(.+)$", tail)
            if separator:
                label = separator.group(2).strip()
                if (
                    len(label.split()) <= 6
                    and not re.search(r"[.!?;:,]", label)
                    and not _link_spans(label)
                ):
                    return True
            return False
    if not _LINK_ONLY_SEPARATORS.fullmatch(remaining):
        return False

    for label in labels:
        normalised = re.sub(r"^[\s«»←→]+|[\s«»←→]+$", "", label, flags=re.I).strip().lower()
        if normalised not in _NAV_LABELS:
            return False
    return True


def navigation_only_lines(body: str) -> set[int]:
    """Return line numbers belonging to navigation-only blocks."""
    if not isinstance(body, str):
        return set()

    lines = body.splitlines()
    result: set[int] = set()
    index = 0
    fence_char = ""
    fence_length = 0
    list_re = re.compile(r"^\s*(?:[-*+]|\d+[.)])\s+")

    while index < len(lines):
        line = lines[index]
        opening = re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", line)
        if fence_char:
            closing = re.match(r"^ {0,3}(`+|~+)[ \t]*$", line)
            if closing and closing.group(1)[0] == fence_char and len(closing.group(1)) >= fence_length:
                fence_char = ""
                fence_length = 0
            index += 1
            continue
        if opening:
            fence_char = opening.group(1)[0]
            fence_length = len(opening.group(1))
            index += 1
            continue

        if not line.strip() or re.match(r"^ {0,3}#{1,6}(?:\s|$)", line):
            index += 1
            continue

        if list_re.match(line):
            end = index + 1
            while end < len(lines):
                if not lines[end].strip():
                    break
                if re.match(r"^ {0,3}#{1,6}(?:\s|$)", lines[end]) or list_re.match(lines[end]):
                    break
                if opening_match := re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", lines[end]):
                    break
                end += 1
            block = [list_re.sub("", item).strip() for item in lines[index:end]]
            if block and all(is_navigation_line(item) for item in block):
                result.update(range(index + 1, end + 1))
            index = end
            continue

        end = index + 1
        while end < len(lines):
            candidate = lines[end]
            if not candidate.strip():
                break
            if re.match(r"^ {0,3}#{1,6}(?:\s|$)", candidate):
                break
            if list_re.match(candidate) or candidate.lstrip().startswith(">"):
                break
            if re.match(r"^ {0,3}(`{3,}|~{3,})(.*)$", candidate):
                break
            end += 1

        block = [line.strip() for line in lines[index:end]]
        if block and all(is_navigation_line(item) for item in block):
            result.update(range(index + 1, end + 1))
        index = end
    return result


def evidence_text(body: str) -> str:
    """Drop navigation-only lines outside fenced code blocks."""
    if not isinstance(body, str):
        return ""
    nav_lines = navigation_only_lines(body)
    output: list[str] = []
    fence_char = ""
    fence_length = 0
    for number, line in enumerate(body.splitlines(), 1):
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
        if number not in nav_lines:
            output.append(line)
    return "\n".join(output)
