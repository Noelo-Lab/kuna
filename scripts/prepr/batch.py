"""Read a decompile-all JSON document one function at a time."""

import json
import re
from typing import Iterator, Optional, TextIO

_CHUNK = 64 * 1024
_SPACE = re.compile(r"[ \t\r\n]*")


class _Reader:
    """Keep only the unread suffix and enough input to decode the next value."""

    def __init__(self, stream: TextIO):
        self.stream = stream
        self.decoder = json.JSONDecoder()
        self.buffer = ""
        self.pos = 0
        self.eof = False

    def _more(self):
        # Double the available text on a retry so a large function is
        # decoded in linear total work, even on a pipe with short reads.
        remaining = self.buffer[self.pos:]
        parts = [remaining]
        needed = max(1, len(remaining))
        while needed > 0:
            chunk = self.stream.read(_CHUNK)
            if not chunk:
                self.eof = True
                break
            parts.append(chunk)
            needed -= len(chunk)
        self.buffer = "".join(parts)
        self.pos = 0

    def peek(self) -> str:
        while True:
            self.pos = _SPACE.match(self.buffer, self.pos).end()
            if self.pos < len(self.buffer) or self.eof:
                return self.buffer[self.pos:self.pos + 1]
            self._more()

    def take(self, char: str):
        if self.peek() != char:
            raise ValueError(f"expected {char!r} in decompile-all JSON")
        self.pos += 1

    def value(self):
        self.peek()
        while True:
            try:
                value, end = self.decoder.raw_decode(self.buffer, self.pos)
            except json.JSONDecodeError as exc:
                # An unfinished string can start far from the boundary.
                # Other syntax errors well inside a chunk cannot be fixed
                # by reading the rest of a large, malformed document.
                if self.eof or (exc.pos + _CHUNK < len(self.buffer) and
                                not exc.msg.startswith("Unterminated string")):
                    raise
            else:
                # Only numbers can extend past a successful decode.
                if (type(value) not in (int, float) or self.eof or
                        end < len(self.buffer) and self.buffer[end] in " \t\r\n,:]}"):
                    self.pos = end
                    return value
                if end + _CHUNK < len(self.buffer):
                    raise ValueError("invalid delimiter in decompile-all JSON")
            self._more()

    def array(self):
        self.take("[")
        if self.peek() != "]":
            while True:
                yield self.value()
                if self.peek() == "]":
                    break
                self.take(",")
        self.take("]")


def functions(stream: TextIO, metadata: Optional[dict] = None) -> Iterator[dict]:
    """Frame the outer object and its arrays. Let json decode each value."""
    reader = _Reader(stream)
    reader.take("{")
    seen = False
    while reader.peek() != "}":
        key = reader.value()
        if not isinstance(key, str):
            raise ValueError("invalid key in decompile-all JSON")
        reader.take(":")
        if key == "functions":
            if seen:
                raise ValueError("duplicate function list")
            seen = True
            for row in reader.array():
                if not isinstance(row, dict):
                    raise ValueError("invalid function record")
                yield row
        elif reader.peek() == "[":
            # JVM archives can include the source of every class after the methods.
            for _ in reader.array():
                pass
        else:
            value = reader.value()
            if metadata is not None and key in ("error", "language"):
                metadata[key] = value
        if reader.peek() == "}":
            break
        reader.take(",")
        if reader.peek() == "}":
            raise ValueError("trailing comma in decompile-all JSON")
    reader.take("}")
    if not seen or reader.peek():
        raise ValueError("missing function list or trailing data in decompile-all JSON")
