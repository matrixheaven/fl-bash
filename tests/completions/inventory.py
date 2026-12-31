"""Regenerate S100 from the frozen source revision and the current working tree."""
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
SRC = "completions/external.json"
BASE = "2f462ba"


def catalog(data):
    return {r["command"]: r for r in json.loads(data)}


def slots(node, path):
    yield path, node
    for child in node.get("subcommands", []):
        yield from slots(child, path + " " + child["name"])


def summary(rule):
    rows = list(slots(rule, rule["command"]))
    options = [v for _, node in rows for v in node.get("options", [])]
    values = sum(len(node.get("positions", [])) for _, node in rows)
    values += sum(len(v.get("values", [])) for v in options if isinstance(v, dict))
    notes = sum("description" in node for _, node in rows)
    notes += sum("description" in opt for opt in options if isinstance(opt, dict))
    return len(rows)-1, len(options), values, notes


old = catalog(subprocess.check_output(["git", "show", BASE+":"+SRC], cwd=ROOT))
new = catalog((ROOT/SRC).read_bytes())
for cmd in old:
    if "--detail" in sys.argv:
        for rev, source in ((BASE, old), ("working-tree", new)):
            for name, node in slots(source[cmd], cmd):
                print(rev, name, json.dumps({k:v for k,v in node.items() if k != "subcommands"},
                                            ensure_ascii=False, sort_keys=True))
    else:
        print("|", cmd, "|", " | ".join(f"{a} → {b}" for a, b in
              zip(summary(old[cmd]), summary(new[cmd]))), "|")
