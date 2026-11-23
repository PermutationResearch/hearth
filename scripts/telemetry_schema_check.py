#!/usr/bin/env python3
"""Check the telemetry v1 fixtures against the checked schema.

The schema is the contract (docs/contracts/telemetry-v1.md): every valid fixture
must pass, and every invalid fixture must be refused with a reason. This keeps
the forbidden-field list enforceable instead of prose.

    python3 scripts/telemetry_schema_check.py

Exit 0 when every fixture behaves, 1 otherwise. No dependencies.
"""

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "docs" / "fixtures" / "telemetry-v1"


def pointer(root, ref):
    node = root
    for part in ref.removeprefix("#/").split("/"):
        node = node[part]
    return node


def validate(value, schema, root, path="$"):
    errors = []
    if "$ref" in schema:
        return validate(value, pointer(root, schema["$ref"]), root, path)

    expected = schema.get("type")
    if expected == "object":
        if not isinstance(value, dict):
            return [f"{path}: expected object"]
        properties = schema.get("properties", {})
        for name in schema.get("required", []):
            if name not in value:
                errors.append(f"{path}: missing {name}")
        if schema.get("additionalProperties") is False:
            for name in value:
                if name not in properties:
                    errors.append(f"{path}: unknown field {name}")
        for name, item in value.items():
            if name in properties:
                errors.extend(validate(item, properties[name], root, f"{path}.{name}"))
    elif expected == "array":
        if not isinstance(value, list):
            return [f"{path}: expected array"]
        if "minItems" in schema and len(value) < schema["minItems"]:
            errors.append(f"{path}: fewer than {schema['minItems']} items")
        if "maxItems" in schema and len(value) > schema["maxItems"]:
            errors.append(f"{path}: more than {schema['maxItems']} items")
        for index, item in enumerate(value):
            errors.extend(validate(item, schema["items"], root, f"{path}[{index}]"))
    elif expected == "string":
        if not isinstance(value, str):
            errors.append(f"{path}: expected string")
        elif "pattern" in schema and not re.search(schema["pattern"], value):
            errors.append(f"{path}: does not match {schema['pattern']}")
    elif expected == "integer":
        if isinstance(value, bool) or not isinstance(value, int):
            errors.append(f"{path}: expected integer")
        else:
            if "minimum" in schema and value < schema["minimum"]:
                errors.append(f"{path}: below {schema['minimum']}")
            if "maximum" in schema and value > schema["maximum"]:
                errors.append(f"{path}: above {schema['maximum']}")

    if "const" in schema and value != schema["const"]:
        errors.append(f"{path}: must be {schema['const']!r}")
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{path}: not one of {schema['enum']}")
    return errors


def forbidden(value, names, path="$"):
    errors = []
    if isinstance(value, dict):
        for name, item in value.items():
            if name in names:
                errors.append(f"{path}: forbidden field {name}")
            errors.extend(forbidden(item, names, f"{path}.{name}"))
    elif isinstance(value, list):
        for index, item in enumerate(value):
            errors.extend(forbidden(item, names, f"{path}[{index}]"))
    return errors


def check(path, schema):
    value = json.loads(path.read_text())
    return validate(value, schema, schema) + forbidden(
        value, set(schema.get("x-forbidden-keys", []))
    )


def property_names(node):
    """Every key declared as a property anywhere in the schema."""
    names = set()
    if isinstance(node, dict):
        properties = node.get("properties")
        if isinstance(properties, dict):
            names |= set(properties)
        for item in node.values():
            names |= property_names(item)
    elif isinstance(node, list):
        for item in node:
            names |= property_names(item)
    return names


def main():
    schema = json.loads((FIXTURES / "schema.json").read_text())
    # A forbidden name must never become an allowed property: that would make
    # the list decorative and let the field through the schema.
    overlap = property_names(schema) & set(schema.get("x-forbidden-keys", []))
    if overlap:
        print(
            f"FAIL schema: forbidden names declared as properties: {sorted(overlap)}",
            file=sys.stderr,
        )
        return 1
    failures = []
    for path in sorted((FIXTURES / "valid").glob("*.json")):
        errors = check(path, schema)
        if errors:
            failures.append((path, "expected to pass", errors))
        else:
            print(f"ok       {path.relative_to(ROOT)}")
    for path in sorted((FIXTURES / "invalid").glob("*.json")):
        errors = check(path, schema)
        if not errors:
            failures.append((path, "expected to be refused", []))
        else:
            print(f"refused  {path.name}: {errors[0]}")
    if failures:
        for path, why, errors in failures:
            print(f"FAIL {path.relative_to(ROOT)}: {why}", file=sys.stderr)
            for error in errors[:3]:
                print(f"     {error}", file=sys.stderr)
        return 1
    print(f"telemetry schema check: ok ({len(list((FIXTURES / 'valid').glob('*.json')))} valid, "
          f"{len(list((FIXTURES / 'invalid').glob('*.json')))} invalid)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
