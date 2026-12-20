"""Build offline Windows candidates from an audited public kit, never a player directory."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import struct
import subprocess
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile


ROOT = Path(__file__).resolve().parents[1]
NAME = "友纪战力巡查终端"
EXE = NAME + ".exe"
NOTES = "版本更新说明.txt"
NOTICE = "licenses/来源与说明.txt"
RUNTIME = "resources/runtime-data.zip"
KIT_HASH = "85dfca4c0e276a29521dd19f0184db0bbb319f636afd96f17a2c4d443a40af9b"
RUNTIME_HASH = "13310406973ae7ab4043c7c9df0a95d9980bae00027ad815b5cb02032145e54d"
DECLARATION_RUNTIME_HASH = "194d61e530bd00e93971b530a97aa574fdcf69a343316976d25e4b5261eb243b"
MEMORY_RUNTIME_HASH = "55dbe607039ff833f366c9af0ab51fa7cd7d9f76a954c73f65fcb79415b6907d"
KIT_RUNTIME_HASH = "83c0495b97843a26748f634c6f7d47e86d6ebe6f26362a06fb443118cb78ad98"
RUNTIME_FILES = set("""
mask_effects.json controls.json entry_data.json model_data.json object_data.json
pause.png play.png reference.json route_private.json scene_data.json scene_private.json
settings-import.json settings-moon.webp settings-companions.webp settings-orbit.webp
destiny_opening.json controls.html controls-app-icon.png
stop.png settings.png equipment_icons.json desire_data.json event_catalog.json
""".split())


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_runtime(data, *, legacy=False):
    approved = RUNTIME_FILES | {"settings.html", "target_names_tw.json"} if legacy else RUNTIME_FILES
    # The Oracle's source ZIP also contains test fixtures. It is not a shipping asset.
    with ZipFile(io.BytesIO(data)) as archive:
        names = archive.namelist()
        extra = set(names) - approved
        require(not extra, f"未批准的运行资源 {sorted(extra)}")
        require(len(names) == len(set(names)) == len(approved), "运行资源重复或缺失")
        require(archive.testzip() is None, "运行资源损坏")
    accepted = {KIT_RUNTIME_HASH} if legacy else {
        RUNTIME_HASH, DECLARATION_RUNTIME_HASH, MEMORY_RUNTIME_HASH
    }
    require(digest(data) in accepted, "运行资源内容未经复核")


def checked_zip(path, expected):
    data = path.read_bytes()
    require(digest(data) == expected, f"来源包校验失败 {path}")
    return ZipFile(io.BytesIO(data))


def check_release_notes(data, version):
    first = re.search(r"^v([\d.]+)（([\d-]+)）", data.decode("utf-8-sig"), re.M)
    require(first and first[1] == version, "累计说明首个版本不匹配")
    return first[2]


def verify(package, kit, *, legacy=False):
    prefix = NAME + "/"
    with ZipFile(io.BytesIO(package)) as archive:
        paths = archive.namelist()
        require(len(paths) == len(kit) and set(paths) == {prefix + n for n in kit},
                "便携包包含未批准、重复或缺失的文件")
        runtime = archive.read(prefix + RUNTIME)
        check_runtime(runtime, legacy=legacy)
        for name, expected in kit.items():
            require(archive.read(prefix + name) == expected, f"成包后文件不一致 {name}")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def build(args):
    with checked_zip(args.kit, KIT_HASH) as archive:
        kit = {n.removeprefix(NAME + "/"): archive.read(n) for n in archive.namelist()}
    check_runtime(kit[RUNTIME], legacy=True)
    meta = json.loads(kit["release.json"])
    meta.pop("public_source_commit", None)
    if args.repair_019:
        # Only these two files may come from the old attachment.
        with checked_zip(args.repair_019, "f61cacdd63c8ed5ff80a2f1e6a64f9a29b12dcd6dcea9371b4f78260707c55de") as old:
            for n in (EXE, NOTES):
                kit[n] = old.read(NAME + "/" + n)
            commit = json.loads(old.read(NAME + "/release.json"))["commit"]
        version = "0.2.19"
        meta["public_source_commit"] = "882f5091959e27b248874f1ac437c8dc7c23ea48"
    else:
        kit[RUNTIME] = args.runtime.read_bytes()
        check_runtime(kit[RUNTIME])
        require(not git("status", "--porcelain"), "请先检查工作区改动")
        commit = git("rev-parse", "HEAD")
        version = tomllib.loads((ROOT / "apps/sugar-desktop/Cargo.toml").read_text("utf-8"))["package"]["version"]
        kit[EXE] = (ROOT / "target/release/sugar-desktop.exe").read_bytes()
        kit[NOTES] = (ROOT / NOTES).read_bytes()
        require((ROOT / "target/release/WebView2Loader.dll").read_bytes() == kit["WebView2Loader.dll"],
                "请先复核变更后的 WebView2 运行库")

    exe = kit[EXE]
    offset = struct.unpack_from("<I", exe, 60)[0]
    require(exe[offset:offset + 6] == b"PE\0\0\x64\x86" and commit.encode() in exe,
            "EXE 平台或提交不匹配")
    release_date = check_release_notes(kit[NOTES], version)
    kit[NOTICE] = kit[NOTICE].replace(b"0.2.18", version.encode())
    for n, sha in (meta["ocr_models"] | meta["directml_files"]).items():
        require(digest(kit[n]) == sha, f"OCR 组件校验失败 {n}")
    meta.update(version=version, commit=commit, base_commit=commit, source_dirty=False,
                release_date=release_date, test_build=f"v{version}-win-x64", exe_bytes=len(exe),
                exe_sha256=digest(exe), runtime_data_sha256=digest(kit[RUNTIME]))
    kit["release.json"] = (json.dumps(meta, ensure_ascii=False, indent=2) + "\n").encode()

    out = io.BytesIO()
    with ZipFile(out, "w", compression=ZIP_DEFLATED, compresslevel=6) as archive:
        for n, data in kit.items():
            archive.writestr(NAME + "/" + n, data)
    package = out.getvalue()
    verify(package, kit, legacy=bool(args.repair_019))
    filename = f"Sugar-v{version}-win-x64.zip"
    checks = "".join(f"{digest(data)}  {n}\n" for n, data in
                     [(filename, package), (EXE, exe), (RUNTIME, kit[RUNTIME])])
    args.output.mkdir(parents=True, exist_ok=False)
    (args.output / filename).write_bytes(package)
    (args.output / "release.json").write_bytes(kit["release.json"])
    (args.output / "SHA-256.txt").write_bytes(checks.encode())
    print(checks)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="Sugar-v0.2.18-win-x64.zip")
    parser.add_argument("output", type=Path, help="new directory")
    resources = parser.add_mutually_exclusive_group(required=True)
    resources.add_argument("--runtime", type=Path, help="audited CN runtime-data.zip")
    resources.add_argument("--repair-019", type=Path, help="original v0.2.19 release ZIP")
    build(parser.parse_args())
