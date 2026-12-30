"""Independently reproduce build.rs output and report byte budgets."""
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]


def pack():
    pool, body = bytearray(), bytearray()
    strings, index = {}, {}

    def intern(value):
        if value not in strings:
            strings[value] = len(pool)
            pool.extend(value + b"\0")
        return strings[value].to_bytes(2, "little")

    def unique(pairs):
        obj = dict(pairs)
        assert len(pairs) == len(obj), "duplicate JSON key"
        return obj

    for group in ("applets", "shell", "external"):
        src = (ROOT / "completions" / (group + ".json")).read_text(encoding="utf8")
        for rule in json.loads(src, object_pairs_hook=unique):
            for name in [rule["command"], *rule.get("aliases", [])]:
                assert name not in index, name
                index[name] = len(body).to_bytes(2, "little")
            data = json.dumps(rule, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
            body.extend(re.sub(rb'"(?:[^"\\]|\\.)*"', lambda m: b"\xff" + intern(m[0]), data))
            body.append(0)
    keys = b"".join(intern(k.encode()) + index[k] for k in sorted(index))
    return {"index": keys, "pool": pool, "rules": body}


def check(binary):
    output = Path(binary).resolve().parent / "build"
    dirs = [p.parent for p in output.rglob("completion.index")]
    expected = pack()
    assert any(all((d / ("completion." + k)).read_bytes() == v for k, v in expected.items())
               for d in dirs), (output, "no matching deterministic build output")
    print("embedded bytes", {k: len(v) for k, v in expected.items()})


if __name__ == "__main__":
    check(sys.argv[1])
