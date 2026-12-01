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
    """Find the closing parenthesis of a CommonMark inline destination."""
    index = start + 1
    depth = 0
    angle = False
    if index < len(text) and text[index].isspace():
        while index < len(text) and text[index].isspace():
            index += 1
    while index < len(text):
        char = text[index]
        if char == "\\":
            index += 2
            continue
        if angle:
            if char == ">":
                angle = False
            index += 1
            continue
        if char == "<" and (index == start + 1 or text[index - 1].isspace()):
            angle = True
        elif char == "(":
            depth += 1
        elif char == ")":
            if depth == 0:
                return index
            depth -= 1
        index += 1
    return None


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
        output.append(text[label_start + 1:close])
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


def normalise_claim_text(text: str) -> str:
    """Return deterministic, idempotent plain text for exact gist claims."""
    text = _BLOCKQUOTE_LINE.sub("", text)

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


_NAV_WORDS = {
    "back", "next", "previous", "prev", "up", "home", "index", "top",
    "return", "to", "see", "also", "contents", "toc", "course", "module",
}
_NAV_SEPARATORS = re.compile(r"[>\u203a\u00bb/|·•\-→←:]+")


def is_navigation_line(line: str) -> bool:
    """Return whether a line contains only navigation markup/short navigation language."""
    text = _strip_inline_links(line)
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

        run_start = index
        while run_start < end:
            if not is_navigation_line(lines[run_start]):
                run_start += 1
                continue
            run_end = run_start
            while run_end < end and is_navigation_line(lines[run_end]):
                run_end += 1
            if run_end - run_start == end - index:
                result.update(range(run_start + 1, run_end + 1))
            elif run_end - run_start > 1:
                result.update(range(run_start + 1, run_end + 1))
            else:
                previous = run_start - 1
                following = run_end
                if previous >= index and following < end:
                    if is_navigation_line(lines[previous]) or is_navigation_line(lines[following]):
                        result.add(run_start + 1)
            run_start = run_end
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
