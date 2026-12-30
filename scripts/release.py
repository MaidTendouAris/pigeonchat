"""Build native bundles and gate GitHub Latest on both signed server manifests."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

TAG = os.environ["TAG"]
VERSION = TAG[1:]
PROTOCOL = int(re.search(r"pub const VERSION: u16 = (\d+);",
                         Path("crates/protocol/src/lib.rs").read_text(encoding="utf8"))[1])
DESKTOP = f"pigeon-desktop-windows-x64-p{PROTOCOL}.exe"
SERVERS = {"windows_x64": "pigeon-server-windows-x64.exe", "linux_x64": "pigeon-server-linux-x64"}
WIN_ZIP = f"PigeonChat-Windows-x64-{TAG}.zip"
LINUX_TAR = f"PigeonChat-Linux-x64-{TAG}.tar.gz"
FILES = {DESKTOP, DESKTOP + ".sha256", WIN_ZIP, LINUX_TAR, *SERVERS.values(),
         "pigeon-update-windows-x64.exe", "pigeon-update-linux-x64"}
DIST = Path("dist")


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def package():
    win = sys.platform == "win32"
    target = "windows_x64" if win else "linux_x64"
    suffix = ".exe" if win else ""
    native = Path("target/release")
    server = native / ("pigeon-server" + suffix)
    updater = native / ("pigeon-update" + suffix)
    build = json.loads(subprocess.check_output([server, "build-info"]))
    require(build == dict(protocol=PROTOCOL, release=VERSION, target=target), build)
    require(subprocess.check_output([updater, "--version"], text=True).strip()
            == f"pigeon-update {VERSION}", "Updater version mismatch")
    DIST.mkdir()
    shutil.copy2(server, DIST / SERVERS[target])
    shutil.copy2(updater, DIST / SERVERS[target].replace("-server-", "-update-"))
    common = [server, updater, Path("LICENSE"), Path("docs/server-updates.md"),
              Path("docs/versioning.md"), Path("docs/r2.md"), Path("docs/release-key.pub"),
              Path("docs/bot-mcp.md")]
    if win:
        desktop = native / "pigeon-desktop.exe"
        require(subprocess.check_output([desktop, "--version"], text=True).strip()
                == f"PigeonChat {VERSION} (protocol {PROTOCOL})", "Desktop version mismatch")
        shutil.copy2(desktop, DIST / DESKTOP)
        (DIST / (DESKTOP + ".sha256")).write_bytes(f"{sha(desktop)}  {DESKTOP}\n".encode())
        with zipfile.ZipFile(DIST / WIN_ZIP, "w", zipfile.ZIP_DEFLATED) as archive:
            for path in common + [desktop, Path("docs/updates.md"), Path("docs/Sonora-LICENSE.txt"),
                                  Path("docs/sound-packs.md")]:
                archive.write(path, path.name)
            archive.write("docs/examples/SoftClick.pcsound", "examples/SoftClick.pcsound")
    else:
        cli = native / "pigeonchat"
        require(subprocess.check_output([cli, "--version"], text=True).strip()
                == f"PigeonChat {VERSION} (protocol {PROTOCOL})", "CLI version mismatch")
        deps = subprocess.check_output(["ldd", cli], text=True)
        print("Linux CLI dependencies", deps, sep="\n", flush=True)
        require(all(name not in deps for name in ("not found", "libopus.", "libasound.", "libX11.", "libwayland-")),
                "Unexpected headless client dependency")
        common.append(cli)
        with tarfile.open(DIST / LINUX_TAR, "w:gz") as archive:
            for path in common:
                archive.add(path, arcname=path.name)
        with tarfile.open(DIST / LINUX_TAR, "r:gz") as archive:
            require(archive.getmember("pigeonchat").mode & 0o111, "Missing executable CLI")
    for path in sorted(DIST.iterdir()):
        print(sha(path), path.name)


def checksums():
    return "".join(f"{sha(DIST / name)}  {name}\n" for name in sorted(FILES)).encode()


def draft():
    require({p.name for p in DIST.iterdir()} == FILES, "Unexpected release assets")
    (DIST / "SHA256SUMS").write_bytes(checksums())
    subprocess.run(["gh", "release", "create", TAG, *sorted(DIST.iterdir()),
                    "--repo", os.environ["GITHUB_REPOSITORY"], "--target", os.environ["GITHUB_SHA"],
                    "--draft", "--title", f"PigeonChat {TAG}",
                    "--notes-file", f"docs/releases/{TAG}.md"], check=True)


def verify_server(target, name):
    binary = DIST / name
    manifest = json.loads((DIST / (name + ".update.json")).read_bytes())
    build = dict(protocol=PROTOCOL, release=VERSION, target=target)
    size, digest = binary.stat().st_size, sha(binary)
    require(manifest == dict(build=build, bytes=size, sha256=digest, signature=manifest["signature"]),
            f"Wrong manifest metadata for {name}")
    msg = ["MaidTendouAris/pigeonchat/server/v1", build, size, digest]
    public = bytes.fromhex(Path("docs/release-key.pub").read_text())
    require(len(public) == 32, "Wrong Ed25519 public key size")
    with tempfile.TemporaryDirectory() as temp:
        wd = Path(temp)
        (wd / "key").write_bytes(bytes.fromhex("302a300506032b6570032100") + public)
        (wd / "sig").write_bytes(bytes.fromhex(manifest["signature"]))
        (wd / "msg").write_bytes(json.dumps(msg, separators=(",", ":")).encode())
        subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER",
                        "-inkey", "key", "-rawin", "-sigfile", "sig", "-in", "msg"], cwd=wd, check=True)


def publish():
    base = "repos/" + os.environ["GITHUB_REPOSITORY"] + "/releases"
    releases = json.loads(subprocess.check_output(["gh", "api", base + "?per_page=100"]))
    release, = [r for r in releases if r["tag_name"] == TAG]
    require(release["draft"] and not release["prerelease"]
            and release["target_commitish"] == os.environ["GITHUB_SHA"], "Wrong draft or commit")
    expected = FILES | {"SHA256SUMS"} | {n + ".update.json" for n in SERVERS.values()}
    assets = release["assets"]
    require(len(assets) == len(expected) and {a["name"] for a in assets} == expected,
            "Missing or unexpected assets")
    DIST.mkdir()
    for asset in assets:
        path = DIST / asset["name"]
        require(asset["state"] == "uploaded" and 0 < asset["size"] <= 128 * 1024**2, path.name)
        if path.name.endswith(".update.json"):
            require(asset["size"] <= 8192, path.name)
        with path.open("xb") as file:
            subprocess.run(["gh", "api", base + "/assets/" + str(asset["id"]),
                            "-H", "Accept: application/octet-stream"], stdout=file, check=True)
        require(asset["size"] == path.stat().st_size and asset["digest"] == "sha256:" + sha(path),
                f"GitHub digest mismatch for {path.name}")
    require((DIST / "SHA256SUMS").read_bytes() == checksums(), "SHA256SUMS mismatch")
    require((DIST / (DESKTOP + ".sha256")).read_text().strip()
            == f"{sha(DIST / DESKTOP)}  {DESKTOP}", "Desktop checksum mismatch")
    for target, name in SERVERS.items():
        verify_server(target, name)
    url = base + "/" + str(release["id"])
    current = json.loads(subprocess.check_output(["gh", "api", url]))
    require(current["draft"] and not current["prerelease"] and current["tag_name"] == TAG
            and current["target_commitish"] == release["target_commitish"]
            and [(a["id"], a["name"], a["digest"]) for a in current["assets"]]
            == [(a["id"], a["name"], a["digest"]) for a in assets], "Draft changed")
    subprocess.run(["gh", "api", "--method", "PATCH", url, "-F", "draft=false",
                    "-f", "make_latest=true", "--jq", ".html_url"], check=True)


if __name__ == "__main__":
    require(re.fullmatch(r"v\d+\.\d+\.\d+", TAG), "Expected vX.Y.Z")
    require(Path(f"docs/releases/{TAG}.md").is_file(), "Missing release notes")
    {"package": package, "build": draft, "publish": publish}[sys.argv[1]]()
