"""Package the matching compiler and prebuilt engine for lazy, Cargo-free modules."""
from pathlib import Path
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile

root = Path(__file__).resolve().parents[1]
version = json.loads((root / "package.json").read_text())["version"]
target = "x86_64-unknown-linux-gnu"
assert subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0] == target
toolchain = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
messages = [json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()]
assert messages[-1] == {"reason": "build-finished", "success": True}
files = {}

def add(source, name):
    source = Path(source)
    assert source.is_file(), source
    if name in files:
        assert files[name].resolve() == source.resolve(), name
    files[name] = source

add(toolchain / "bin/rustc", "toolchain/bin/rustc")
for folder in ["lib", "share/doc/rust"]:
    for path in (toolchain / folder).rglob("*"):
        if path.is_file():
            add(path, "toolchain/" + str(path.relative_to(toolchain)))
# Only compiler outputs, never Cargo or crate sources. All Rust and native
# dependencies were built in the same invocation as the release executable.
externs = {}
for msg in messages:
    if msg["reason"] == "compiler-artifact":
        for f in map(Path, msg.get("filenames", [])):
            if f.suffix in (".rlib", ".so"):
                add(f, "deps/" + f.name)
                name = msg["target"]["name"]
                if name in ("spark_ssr_html_rust", "tokio") and f.suffix == ".rlib":
                    externs[name] = "deps/" + f.name
    elif msg["reason"] == "build-script-executed":
        for link_path in msg.get("linked_paths", []):
            folder = Path(link_path.removeprefix("native="))
            for library in folder.glob("*.a"):
                add(library, "native/" + library.name)
assert set(externs) == {"spark_ssr_html_rust", "tokio"}
# The startup object comes from the same Linux development environment.
# Rust's bundled LLD links to runtime libraries already present on the host.
crt = subprocess.check_output(["cc", "-print-file-name=Scrt1.o"], text=True).strip()
add(crt, "native/Scrt1.o")
copyright = Path("/usr/share/doc/libc6-dev/copyright")
if copyright.is_file():
    add(copyright, "licenses/glibc-copyright.txt")
else:
    for file in Path("/usr/share/licenses/glibc").glob("*"):
        if file.is_file():
            add(file, "licenses/glibc-" + file.name)
notice = root / "target/module-sdk-system-notices.txt"
notice.write_text("The Linux startup object Scrt1.o comes from the host glibc development package.\n"
                  "GNU C Library source: https://ftp.gnu.org/gnu/glibc/\n"
                  "Ubuntu source package: https://launchpad.net/ubuntu/+source/glibc\n"
                  "Arch source package: https://gitlab.archlinux.org/archlinux/packaging/packages/glibc\n"
                  "Rust compiler and standard library source: https://github.com/rust-lang/rust\n")
add(notice, "licenses/system-sources.txt")
add(root / "THIRD-PARTY-NOTICES.txt", "licenses/THIRD-PARTY-NOTICES.txt")
add(root / "LICENSE", "licenses/spark-LICENSE.txt")
# Preserve the precise OpenSSL shared-library ABI of the packaged engine.
ldd = subprocess.check_output(["ldd", str(root / "target/release/spark-ssr-html-rust")], text=True)
libs = {"gcc_s": "libgcc_s.so.1", "util": "libutil.so.1", "rt": "librt.so.1",
        "pthread": "libpthread.so.0", "m": "libm.so.6", "dl": "libdl.so.2", "c": "libc.so.6"}
for name in ("ssl", "crypto"):
    matches = re.findall(r"^\s*(lib" + name + r"\.so\.\S+)\s+=>", ldd, re.M)
    assert len(matches) == 1, (name, ldd)
    libs[name] = matches[0]
meta = {"version": version, "target": target, "externs": externs, "libraries": libs,
        "compiler": subprocess.check_output(["rustc", "--version"], text=True).strip()}
manifest = root / "target/module-sdk-info.json"
manifest.write_text(json.dumps(meta, indent=2) + "\n")
add(manifest, "sdk.json")
archive = root / f"spark-module-sdk-{version}-linux-x64.tar.gz"
with tarfile.open(archive, "w:gz", compresslevel=3, dereference=True) as tar:
    for name, source in sorted(files.items()):
        info = tar.gettarinfo(str(source.resolve()), arcname=name)
        assert info.isfile()
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        info.mtime = 0
        info.mode = 0o755 if os.access(source, os.X_OK) else 0o644
        with source.open("rb") as f:
            tar.addfile(info, f)
with archive.open("rb") as f:
    digest = hashlib.file_digest(f, "sha256").hexdigest()
(root / "module-sdk.json").write_text(json.dumps({
    "version": version, "archive": archive.name, "bytes": archive.stat().st_size, "sha256": digest
}, indent=2) + "\n")
print(f"Prepared {archive.name}: {archive.stat().st_size / 1024**2:.1f} MiB")
