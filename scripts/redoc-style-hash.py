"""Prints the CSP hash of the <style> element ReDoc's standalone bundle adds for its scrollbar CSS.

The bundle's style-loader writes the CSS followed by its source map as a base64 data URL, so
the element's text is rebuilt here from the CSS string and the source map object in the bundle,
the way JSON.stringify and btoa write them. The bundle is read as text, never run.

    python3 -I scripts/redoc-style-hash.py crates/thermite-core/vendor/redoc/redoc.standalone.js
"""

import base64
import hashlib
import json
import sys

MARKER = 's.push([e.id,"'


def read_string(text, start):
    end = start + 1
    while text[end] != '"':
        end += 2 if text[end] == "\\" else 1
    return json.loads(text[start : end + 1]), end + 1


def object_to_json(text, start):
    # quotes the bare keys of the object literal at `start`, and spells `!0`/`!1` as JSON
    out = []
    depth = 0
    index = start
    while True:
        character = text[index]
        if character == '"':
            value, index = read_string(text, index)
            out.append(json.dumps(value))
            continue
        if character.isalpha() or character == "_":
            end = index
            while text[end].isalnum() or text[end] == "_":
                end += 1
            word = text[index:end]
            out.append(json.dumps(word) if text[end] == ":" else word)
            index = end
            continue
        if character == "!" and text[index + 1] in "01":
            out.append("false" if text[index + 1] == "1" else "true")
            index += 2
            continue
        if character in "{[":
            depth += 1
        elif character in "}]":
            depth -= 1
        out.append(character)
        index += 1
        if depth == 0:
            return "".join(out)


def main():
    bundle = open(sys.argv[1], encoding="utf-8").read()
    if bundle.count(MARKER) != 1:
        sys.exit(f"expected one CSS module in the bundle, found {bundle.count(MARKER)}")
    css, index = read_string(bundle, bundle.index(MARKER) + len(MARKER) - 1)
    separator = ',"",'
    if not bundle.startswith(separator, index):
        sys.exit("the CSS module is not followed by its source map")
    source_map = json.loads(object_to_json(bundle, index + len(separator)))
    encoded = json.dumps(source_map, ensure_ascii=False, separators=(",", ":"))
    data = base64.b64encode(encoded.encode("utf-8")).decode()
    text = f"{css}\n/*# sourceMappingURL=data:application/json;base64,{data} */"
    digest = base64.b64encode(hashlib.sha256(text.encode("utf-8")).digest()).decode()
    print(f"'sha256-{digest}'")


main()
