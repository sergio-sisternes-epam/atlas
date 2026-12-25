"""Markdown reference-definition destinations and their source spans."""

from __future__ import annotations

import re
from collections.abc import Iterator
from string import punctuation

_DEFINITION = re.compile(r"^ {0,3}\[(?:\\.|[^\]\\\n])+\]:[ \t]*")
_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
_TITLE = re.compile(r'''^[ \t]+(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\((?:\\.|[^)\\])*\))[ \t]*$''')
_PUNCTUATION_ESCAPE = re.compile(rf"\\([{re.escape(punctuation)}])")


def decode_reference_destination(destination: str) -> str:
    if destination.startswith("<"):
        destination = destination[1:-1]
    return _PUNCTUATION_ESCAPE.sub(r"\1", destination)


def encode_reference_destination(destination: str, *, angled: bool) -> str:
    angled = angled or any(char.isspace() for char in destination)
    escape = "\\<>`" if angled else "\\<>`()"
    encoded = "".join("\\" + char if char in escape else char for char in destination)
    return f"<{encoded}>" if angled else encoded


def reference_destinations(text: str) -> Iterator[tuple[int, int, str]]:
    """Yield destination spans for reference definitions outside fenced code."""
    lines = text.splitlines(keepends=True)
    offset = 0
    fence: str | None = None
    index = 0
    while index < len(lines):
        line = lines[index]
        marker = _FENCE.match(line)
        if marker:
            run = marker.group(1)
            if fence is None:
                fence = run
            elif run[0] == fence[0] and len(run) >= len(fence) and not line[marker.end():].strip():
                fence = None
        match = _DEFINITION.match(line) if fence is None and not marker else None
        if match:
            start = match.end()
            destination_line = line
            destination_offset = offset
            if not line[start:].strip() and index + 1 < len(lines):
                destination_line = lines[index + 1]
                destination_offset += len(line)
                start = len(destination_line) - len(destination_line.lstrip(" \t"))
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
            rest = destination_line[end:].rstrip("\r\n")
            if end > start and (not rest.strip() or _TITLE.fullmatch(rest)):
                yield destination_offset + start, destination_offset + end, destination_line[start:end]
        offset += len(line)
        index += 1
