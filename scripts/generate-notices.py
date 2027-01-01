"""Collect the licenses of the locked Linux target dependencies and browser vendors."""
from pathlib import Path
import json
import subprocess

root = Path(__file__).resolve().parents[1]
metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--format-version", "1",
    "--filter-platform", "x86_64-unknown-linux-gnu",
], cwd=root))
sections = ["Spark SSR Rust - third-party notices\n",
            "The following notices cover the locked Linux dependency graph "
            "and the bundled browser vendors. System libraries are provided by the operating system.\n"]
for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    directory = Path(package["manifest_path"]).parent
    paths = {p for p in directory.rglob("*")
             if p.is_file() and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"))
             and p.suffix.lower() not in {".rs", ".c", ".h", ".cc", ".go", ".py"}}
    if package["license_file"]:
        paths.add(directory / package["license_file"])
    if not paths:
        raise RuntimeError(f"Missing notice for {package['name']} {package['version']}")
    sections.append(f"\n=== {package['name']} {package['version']} ({package['license'] or 'license file'}) ===\n")
    seen = set()
    for path in sorted(paths):
        content = path.read_text(errors="replace").strip()
        if content and content not in seen:
            sections.append(f"--- {path.relative_to(directory)} ---\n{content}\n")
            seen.add(content)
noble = (root / "runtime/vendor/ed25519.mjs").read_text().split("*/", 1)[0].removeprefix("/*")
sections.append("\n=== Browser Ed25519 vendor ===\n" + noble.strip())
sections.append("\n=== Browser GIF encoder vendor ===\n" + (root / "runtime/vendor/gifenc-LICENSE.md").read_text().strip())
mit = (root / "LICENSE").read_text()
# QR code upstream source records the copyright and MIT license.
sections.append("\n=== QR Code Generator for JavaScript ===\n"
                "Copyright (c) 2009 Kazuhiko Arase\n"
                "https://www.d-project.com/\nMIT license: https://opensource.org/license/mit\n"
                + mit[mit.index("Permission is hereby granted"):])
(root / "THIRD-PARTY-NOTICES.txt").write_text("\n".join(sections) + "\n")
