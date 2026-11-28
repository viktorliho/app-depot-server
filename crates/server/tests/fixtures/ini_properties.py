"""Reference adapter for the deliberately narrow iniProperties/1 dialect."""
import re

BOM = b"\xef\xbb\xbf"


def property_line(data, section, key, case="exact"):
    """Locate a single unambiguous scalar without normalizing unrelated bytes."""
    raw = data.removeprefix(BOM)
    text = raw.decode("utf-8")
    if "\x00" in text or "\r" in text.replace("\r\n", ""):
        raise ValueError("unsupported encoding or newline")
    normalize = (lambda s: s) if case == "exact" else (
        lambda s: s.translate(str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz")))
    lines = text.splitlines(keepends=True)
    selected = seen = False
    found = None
    for index, line in enumerate(lines):
        body = line.rstrip("\r\n")
        stripped = body.strip()
        if stripped.startswith("["):
            header = re.fullmatch(r"\[([^\[\]]+)\]", stripped)
            if not header:
                raise ValueError("ambiguous section")
            selected = normalize(header[1]) == normalize(section)
            if selected and seen:
                raise ValueError("repeated selected section")
            seen |= selected
        elif selected and stripped and not stripped.startswith((";", "#")):
            if "=" not in body or body.endswith("\\"):
                raise ValueError("unsupported continuation or property")
            name, value = body.split("=", 1)
            if normalize(name.strip()) == normalize(key):
                if found is not None or any(c in value for c in ";#") or value != value.strip():
                    raise ValueError("ambiguous selected value")
                found = (index, value)
    return lines, found


def read(data, section, key, case="exact"):
    _, found = property_line(data, section, key, case)
    return None if found is None else found[1].encode("utf-8")


def replace(data, section, key, content, case="exact"):
    lines, found = property_line(data, section, key, case)
    if found is None:
        if content is None:
            return data
        raise ValueError("creating a missing local property requires a supported template")
    i, _ = found
    line = lines[i]
    if content is None:
        lines.pop(i)
    else:
        value = content.decode("utf-8")
        if value != value.strip() or value.endswith("\\") or any(ord(c)<32 or c in ";#" for c in value):
            raise ValueError("unsafe scalar")
        lines[i] = line.split("=",1)[0] + "=" + value + line[len(line.rstrip("\r\n")):]
    return (BOM if data.startswith(BOM) else b"") + "".join(lines).encode("utf-8")
