"""Markdown reference-definition destinations and their source spans."""

from __future__ import annotations

import re
from collections.abc import Iterator
from dataclasses import dataclass
from html import unescape
from string import punctuation
from urllib.parse import unquote

_DEFINITION_START = re.compile(r"^ {0,3}(?=\[)")
_DEFINITION = re.compile(r"^ {0,3}\[((?:\\.|[^\]\\\n])+)\]:")
_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
_TITLE = re.compile(
    r'''(?:[ \t]*\r?\n[ \t]*|[ \t]+)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\((?:\\.|[^)\\])*\))[ \t]*(?=\r?$)''',
    re.MULTILINE,
)
_LINE_END = r"(?:\r\n|\r(?!\n)|\n)"
_BLANK_LINE = re.compile(rf"{_LINE_END}[ \t]*(?={_LINE_END})")
_INLINE_SPACE = re.compile(rf"[ \t]*(?:{_LINE_END}[ \t]*)?")
_PUNCTUATION_ESCAPE = re.compile(rf"\\([{re.escape(punctuation)}])")
_LABEL_TOKEN = re.compile(rf"{_PUNCTUATION_ESCAPE.pattern}|!?\[|\]|{_BLANK_LINE.pattern}")
_REFERENCE_LABEL = re.compile(r"\[((?:\\[\s\S]|[^\[\]\\])*)\]")
_MAX_LABEL_LENGTH = 999
_ESCAPE_OR_REFERENCE = re.compile(
    rf"\\([{re.escape(punctuation)}])|(&(?:#[xX][0-9A-Fa-f]+|#[0-9]+|[A-Za-z][A-Za-z0-9]+);)"
)
_URI_PATH_ESCAPES = str.maketrans({"%": "%25", "#": "%23", "?": "%3F"})


def split_local_destination(destination: str) -> tuple[str, str]:
    """Split off the fragment before decoding percent escapes in the path."""
    path, sep, fragment = destination.partition("#")
    return unquote(path), sep + fragment


def encode_local_path(path: str) -> str:
    """Escape URI delimiters, leaving Markdown escapes to the destination renderer."""
    return path.translate(_URI_PATH_ESCAPES)


def decode_reference_destination(destination: str) -> str:
    if destination.startswith("<"):
        destination = destination[1:-1]
    return _decode_markdown(destination)


def _decode_markdown(text: str) -> str:
    def decode(match: re.Match[str]) -> str:
        escaped, reference = match.groups()
        return escaped if escaped is not None else unescape(reference)

    return _ESCAPE_OR_REFERENCE.sub(decode, text)


def encode_reference_destination(destination: str, *, angled: bool) -> str:
    angled = angled or any(char.isspace() for char in destination)
    escape = "\\<>`&" if angled else "\\<>`&()"
    encoded = "".join("\\" + char if char in escape else char for char in destination)
    return f"<{encoded}>" if angled else encoded


@dataclass
class _Opener:
    start: int
    image: bool
    active: bool = True


def _normalize_label(label: str) -> str:
    return " ".join(_decode_markdown(label).casefold().split())


def _label_length(label: str) -> int:
    return len(label) - label.count("\r\n")


def _resolved_reference_end(text: str, start: int, after: int, labels: set[str]) -> int | None:
    explicit = _REFERENCE_LABEL.match(text, after)
    if explicit and (
        _label_length(explicit[1]) > _MAX_LABEL_LENGTH or _BLANK_LINE.search(text, after, explicit.end())
    ):
        explicit = None
    if explicit and explicit.group(1):
        label = explicit.group(1)
    else:
        # Shortcuts and collapsed references use the link text as a label.
        implicit = _REFERENCE_LABEL.fullmatch(text, start, after)
        if not implicit or _label_length(implicit[1]) > _MAX_LABEL_LENGTH:
            return None
        label = implicit.group(1)
    if _normalize_label(label) not in labels:
        return None
    return explicit.end() if explicit else after


def inline_destinations(text: str) -> Iterator[tuple[int, int, str]]:
    """Yield inline-link destination spans, including balanced parentheses."""
    blocks = list(_reference_definitions(text))
    labels = {_normalize_label(label) for _, _, _, _, label in blocks if _label_length(label) <= _MAX_LABEL_LENGTH}
    labels.discard("")
    definitions = iter(blocks)
    definition = next(definitions, None)
    openers: list[_Opener] = []
    search_from = 0
    while token := _LABEL_TOKEN.search(text, search_from):
        search_from = token.end()
        while definition is not None and definition[1] <= token.start():
            definition = next(definitions, None)
        if definition is not None and definition[0] <= token.start():
            openers.clear()
            search_from = definition[1]
            continue
        bracket = token.group()
        if bracket.startswith("\\"):
            continue
        if bracket in ("[", "!["):
            openers.append(_Opener(start=token.end() - 1, image=bracket == "!["))
            continue
        if bracket != "]":
            openers.clear()
            continue
        if not openers:
            continue
        opener = openers.pop()
        if not opener.active:
            continue
        inline = _inline_destination(text, search_from)
        after = inline[2] if inline else (
            _resolved_reference_end(text, opener.start, search_from, labels) if labels else None
        )
        if after is None:
            continue
        search_from = after
        if not opener.image:
            for enclosing in reversed(openers):
                if not enclosing.image:
                    if not enclosing.active:
                        break
                    enclosing.active = False
        if inline:
            start, end, _ = inline
            yield start, end, text[start:end]


def _skip_inline_space(text: str, start: int) -> int | None:
    match = _INLINE_SPACE.match(text, start)
    assert match is not None
    end = match.end()
    return None if end < len(text) and text[end] in "\r\n" else end


def _inline_destination(text: str, after: int) -> tuple[int, int, int] | None:
    if not text.startswith("(", after):
        return None
    start = _skip_inline_space(text, after + 1)
    if start is None:
        return None
    end = start
    if end < len(text) and text[end] == "<":
        end += 1
        while end < len(text) and text[end] not in ">\r\n":
            if _PUNCTUATION_ESCAPE.match(text, end):
                end += 2
            else:
                end += 1
        if end >= len(text) or text[end] != ">":
            return None
        end += 1
    else:
        depth = 0
        while end < len(text) and text[end] not in " \t\r\n":
            char = text[end]
            if _PUNCTUATION_ESCAPE.match(text, end):
                end += 2
                continue
            if char == "<":
                break
            if char == "(":
                depth += 1
            elif char == ")":
                if depth == 0:
                    break
                depth -= 1
            end += 1
        if depth:
            return None

    close = _skip_inline_space(text, end)
    if close is None:
        return None
    if close < len(text) and text[close] != ")":
        title_delimiter = text[close]
        if title_delimiter not in "\"'(":
            return None
        title_close = ")" if title_delimiter == "(" else title_delimiter
        close += 1
        title_start = close
        depth = 1 if title_delimiter == "(" else 0
        while close < len(text):
            if text[close] == "\\" and close + 1 < len(text):
                close += 2
                continue
            if title_delimiter == "(" and text[close] == "(":
                depth += 1
            elif text[close] == title_close:
                if title_delimiter != "(" or depth == 1:
                    break
                depth -= 1
            close += 1
        if close >= len(text) or _BLANK_LINE.search(text, title_start, close):
            return None
        close = _skip_inline_space(text, close + 1)
        if close is None:
            return None
    if close >= len(text) or text[close] != ")":
        return None
    return start, end, close + 1


def reference_destinations(text: str) -> Iterator[tuple[int, int, str]]:
    """Yield destination spans for reference definitions outside fenced code."""
    for _, _, start, end, _ in _reference_definitions(text):
        yield start, end, text[start:end]


def _definition_label(text: str, line: str, offset: int) -> tuple[str, int] | None:
    # Preserve legacy single-line destinations even for labels too long to resolve.
    match = _DEFINITION.match(line)
    if match:
        return match[1], offset + match.end()
    opening = _DEFINITION_START.match(line)
    if opening is None:
        return None
    start = offset + opening.end()
    match = _REFERENCE_LABEL.match(text, start, start + 2 * _MAX_LABEL_LENGTH + 2)
    if (
        match
        and match.end() > offset + len(line)
        and match[1].strip()
        and _label_length(match[1]) <= _MAX_LABEL_LENGTH
        and text.startswith(":", match.end())
        and not _BLANK_LINE.search(text, start, match.end())
    ):
        return match[1], match.end() + 1
    return None


def _reference_definitions(text: str) -> Iterator[tuple[int, int, int, int, str]]:
    """Yield definition block and destination bounds, and the raw label."""
    lines = text.splitlines(keepends=True)
    offset = 0
    fence: str | None = None
    index = 0
    while index < len(lines):
        line = lines[index]
        block_end = offset + len(line)
        marker = _FENCE.match(line)
        if marker:
            run = marker.group(1)
            if fence is None:
                fence = run
            elif run[0] == fence[0] and len(run) >= len(fence) and not line[marker.end():].strip():
                fence = None
        definition = _definition_label(text, line, offset) if fence is None and not marker else None
        destination_index = index
        destination_offset = offset
        while definition and definition[1] > destination_offset + len(lines[destination_index]):
            destination_offset += len(lines[destination_index])
            destination_index += 1
            if _FENCE.match(lines[destination_index]):
                definition = None
        if definition:
            label, after_colon = definition
            destination_line = lines[destination_index]
            start = after_colon - destination_offset
            if not destination_line[start:].strip() and destination_index + 1 < len(lines):
                following = lines[destination_index + 1]
                if not _FENCE.match(following):
                    destination_offset += len(destination_line)
                    destination_line = following
                    start = 0
            while start < len(destination_line) and destination_line[start] in " \t":
                start += 1
            end = start
            if start < len(destination_line) and destination_line[start] == "<":
                end += 1
                while end < len(destination_line) and destination_line[end] not in ">\n":
                    if _PUNCTUATION_ESCAPE.match(destination_line, end):
                        end += 1
                    end += 1
                if end >= len(destination_line) or destination_line[end] != ">":
                    end = start
                else:
                    end += 1
            else:
                depth = 0
                while end < len(destination_line) and not destination_line[end].isspace():
                    char = destination_line[end]
                    if _PUNCTUATION_ESCAPE.match(destination_line, end):
                        end += 2
                        continue
                    if char in "<>":
                        break
                    if char == "(":
                        depth += 1
                    elif char == ")":
                        depth -= 1
                        if depth < 0:
                            break
                    end += 1
                if depth:
                    end = start
            if end > start:
                title = _TITLE.match(text, destination_offset + end)
                if title and _BLANK_LINE.search(text, title.start(), title.end()):
                    title = None
                if title or not destination_line[end:].strip():
                    block_end = max(destination_offset + len(destination_line), title.end() if title else 0)
                    yield offset, block_end, destination_offset + start, destination_offset + end, label
        while offset < block_end:
            offset += len(lines[index])
            index += 1
