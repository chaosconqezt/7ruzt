#!/usr/bin/env python3
"""Verify hashes for every file pinned in vendor/7zip/manifest.json."""

from __future__ import annotations

import hashlib
import json
import re
import sys
from pathlib import Path

# Вывод не должен зависеть от кодовой страницы консоли: на виндоровых
# раннерах stdout/stderr по умолчанию cp1252, и русское сообщение (в том
# числе итоговое «все совпало») роняет скрипт с UnicodeEncodeError вместо
# честного кода возврата.
for _stream in (sys.stdout, sys.stderr):
    if hasattr(_stream, "reconfigure"):
        _stream.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "vendor" / "7zip" / "manifest.json"
HASH_RE = re.compile(r"^[0-9a-f]{64}$")
PLATFORM_DIRS = {"windows-x64": "win-x64"}


def main() -> int:
    try:
        manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        print(f"Не удалось прочитать {MANIFEST}: {error}", file=sys.stderr)
        return 1

    platforms = manifest.get("platforms")
    if not isinstance(platforms, dict) or not platforms:
        print("В манифесте нет таблицы platforms", file=sys.stderr)
        return 1

    failures: list[str] = []
    for platform, details in platforms.items():
        files = details.get("runtime", {}).get("files", {})
        if not isinstance(files, dict) or not files:
            failures.append(f"{platform}: runtime.files отсутствует или пуст")
            continue

        for name, expected in files.items():
            platform_dir = PLATFORM_DIRS.get(platform, platform)
            path = ROOT / "vendor" / "7zip" / platform_dir / name
            try:
                path.resolve().relative_to(ROOT.resolve())
            except ValueError:
                failures.append(f"{platform}/{name}: путь выходит за пределы репозитория")
                continue
            if not isinstance(expected, str) or not HASH_RE.fullmatch(expected):
                failures.append(f"{platform}/{name}: неверный SHA-256 в манифесте")
                continue
            try:
                actual = hashlib.sha256(path.read_bytes()).hexdigest()
            except OSError as error:
                failures.append(f"{platform}/{name}: не удалось прочитать файл: {error}")
                continue
            if actual != expected:
                failures.append(
                    f"{platform}/{name}: ожидался {expected}, получен {actual}"
                )
            else:
                print(f"OK {platform}/{name}")

    if failures:
        for failure in failures:
            print(f"ERROR {failure}", file=sys.stderr)
        return 1
    print("Все runtime-файлы совпадают с SHA-256 в манифесте.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
