"""Fingerprint the source inputs shared by Unity and its portable native library."""
from hashlib import sha256
from pathlib import Path


def fingerprint(root):
    config = root / "unity/native-build-inputs.txt"
    paths = set()
    for line in config.read_text(encoding="utf-8").splitlines():
        path, _, suffix = line.partition("|")
        if path.endswith("/"):
            paths.update(file for file in (root / path).rglob("*")
                         if file.is_file() and not file.name.startswith(".")
                         and file.name.endswith(suffix))
        else:
            paths.add(root / path)
    digest = sha256()
    for relative in sorted(path.relative_to(root).as_posix() for path in paths):
        content = (root / relative).read_bytes().replace(b"\r\n", b"\n")
        digest.update(f"{relative}\0{sha256(content).hexdigest()}\n".encode("utf-8"))
    return digest.hexdigest()


if __name__ == "__main__":
    print(fingerprint(Path(__file__).resolve().parents[1]))
