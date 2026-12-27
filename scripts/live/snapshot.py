"""Content-addressed stage snapshots. Source files are regenerated, never executed from cache."""
import hashlib
import json
import os
import tempfile
from pathlib import Path


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def inputs(paths):
    h = hashlib.sha256()
    for root in map(Path, paths):
        files = sorted(root.rglob("*")) if root.is_dir() else [root]
        for path in files:
            if path.is_file() and "__pycache__" not in path.parts and ".git" not in path.parts:
                h.update(str(path).encode() + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    return h.hexdigest()


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False) as tmp:
        tmp.write(text)
    os.replace(tmp.name, path)


class Cache:
    def __init__(self, root, refresh=False):
        self.root, self.refresh = root, refresh

    def stage(self, name, depends, run):
        key = digest([name, depends])
        file = self.root / name / (key + ".json")
        if not self.refresh:
            try:
                meta = json.loads(file.read_text())
                if meta["key"] == key and digest(meta["data"]) == meta["sha"]:
                    return "CACHED", meta["data"], digest([key, meta["sha"]])
            except (OSError, ValueError, KeyError, TypeError):
                pass
        # A failed forced rerun must not silently revive the previous result.
        file.unlink(missing_ok=True)
        data = run()
        sha = digest(data)
        write(file, json.dumps(dict(key=key, inputs=depends, sha=sha, data=data), indent=2))
        return "PASS", data, digest([key, sha])
