"""Shared, standard-library-only snapshot, stage and SteamPipe audit tooling.

Never reads secrets. All output directories are fresh; this tool never recursively
deletes a directory. Content inventories live outside the Steam content root.
"""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import stat
import struct
import subprocess
import sys

# The GLB tests read these inventories; freeze them without copying the rest of
# the art-source tree. Keep this list aligned with src/lab/tb_map.rs.
ASSET_INVENTORIES = (
    "art-source/life-between-departments/inventory.json",
    "art-source/medical-intake/inventory.json",
    "art-source/lab-equipment/inventory.json",
)
ROOT_FILES = ("Cargo.toml", "Cargo.lock", "build.rs", "CREDITS.md", "EULA.md", "PRIVACY.md", "rust-toolchain.toml", *ASSET_INVENTORIES)
ROOT_DIRS = ("src", "crates", "assets", "release", "tools", "docs")
BINARIES = {"Windows": ("chemgame.exe", "steam_api64.dll"), "Linux": ("chemgame", "libsteam_api.so")}
AUDIO_SOURCES = "tools/fulp_audio_sources.json"
AUDIO_LICENSES = {"CC0-1.0": "CC0 1.0", "CC-BY-3.0": "CC BY 3.0", "CC-BY-4.0": "CC BY 4.0", "CC-BY-SA-3.0": "CC BY-SA 3.0"}

def digest(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()

def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))

def write_json(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")

def linked(path):
    # Python 3.10 does not have Path.is_junction; Windows reparse attributes do.
    attributes = getattr(path.lstat(), "st_file_attributes", 0) if path.exists() else 0
    return path.is_symlink() or bool(attributes & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0))

def safe_path(root, relative):
    # Always interpret manifest paths as portable relative paths.
    if not relative or "\\" in relative or ":" in relative:
        raise ValueError(f"invalid relative path: {relative!r}")
    parts = relative.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise ValueError(f"invalid relative path: {relative!r}")
    result = root.joinpath(*parts)
    if not result.resolve().is_relative_to(root.resolve()):
        raise ValueError(f"path escapes root: {relative}")
    for p in [result, *result.parents]:
        if p == root.parent: break
        if linked(p): raise ValueError(f"linked path rejected: {p}")
    return result

def walk(root, prune=False):
    root = Path(root)
    if linked(root): raise ValueError(f"linked root rejected: {root}")
    result = []
    for current, directories, filenames in os.walk(root, followlinks=False):
        if prune:
            directories[:] = [d for d in directories if d not in ("target", ".git", "__pycache__", "node_modules")]
        for name in directories + filenames:
            path = Path(current) / name
            if linked(path): raise ValueError(f"linked path rejected: {path}")
        result.extend(Path(current) / name for name in filenames)
    return sorted(result)

def input_files(repo):
    paths = [repo / name for name in ROOT_FILES if (repo / name).is_file()]
    if (repo / ".cargo/config.toml").is_file(): paths.append(repo / ".cargo/config.toml")
    for name in ROOT_DIRS:
        if (repo / name).is_dir(): paths.extend(walk(repo / name, prune=True))
    out = {}
    for path in sorted(paths):
        relative = path.relative_to(repo).as_posix()
        parts = path.relative_to(repo).parts
        if any(p in ("target", ".git", "__pycache__", "node_modules") for p in parts): continue
        if path.name.startswith(".env") or ".local." in path.name or path.suffix in (".pem", ".key", ".pfx", ".dpapi"): continue
        safe_path(repo, relative)
        out[relative] = digest(path)
    for name in ("Cargo.toml", "Cargo.lock", "build.rs", "CREDITS.md", "EULA.md", "PRIVACY.md", "release/assets.ron", *ASSET_INVENTORIES):
        if name not in out: raise ValueError(f"missing snapshot input: {name}")
    return out

def snapshot(repo, destination):
    repo, destination = Path(repo).resolve(), Path(destination).resolve()
    if destination.exists(): raise ValueError("snapshot destination must be new")
    before = input_files(repo)
    destination.mkdir(parents=True)
    for name in before:
        target = safe_path(destination, name)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(safe_path(repo, name), target)
    after = input_files(repo)
    copied = {name: digest(safe_path(destination, name)) for name in before}
    if before != after or before != copied:
        raise ValueError("source changed during snapshot; discard this incomplete release and retry")
    head = subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True).strip()
    tracked = set(subprocess.check_output(["git", "-C", str(repo), "ls-files"], text=True).splitlines())
    dirty = subprocess.run(["git", "-C", str(repo), "diff", "--quiet", "HEAD", "--", *ROOT_FILES, *ROOT_DIRS, ".cargo/config.toml"]).returncode != 0
    dirty |= any(name not in tracked for name in before)
    identity = hashlib.sha256(json.dumps(before, sort_keys=True).encode()).hexdigest()
    manifest = {"snapshot_id": identity, "git_head": head, "dirty_inputs": dirty, "files": before}
    write_json(destination.parent / "snapshot.json", manifest)
    print(f"Frozen {len(before)} input files; snapshot {identity}; modified inputs: {dirty}")
    return manifest

def verify_snapshot(source):
    source = Path(source)
    manifest = read_json(source.parent / "snapshot.json")
    actual = input_files(source)
    if actual != manifest["files"]: raise ValueError("snapshot contents do not match snapshot.json")
    identity = hashlib.sha256(json.dumps(actual, sort_keys=True).encode()).hexdigest()
    if identity != manifest["snapshot_id"]: raise ValueError("snapshot identity is invalid")
    return manifest

def verify_audio(source):
    """Verify approved imports and notices before either platform builds."""
    source = Path(source).resolve()
    assets = source / "assets"
    credits = (source / "CREDITS.md").read_text(encoding="utf-8-sig")
    audio = [path for path in walk(assets / "sounds") if path.suffix.lower() == ".ogg"]
    marker = f"{len(audio)} `.ogg` files"
    if marker not in credits:
        raise ValueError(f"CREDITS.md does not declare the audio count ({marker})")
    manifest = read_json(source / AUDIO_SOURCES)
    if manifest.get("schema_version") != 1 or not re.fullmatch(r"[0-9a-f]{40}", manifest.get("revision", "")):
        raise ValueError("invalid pinned audio provenance manifest")
    upstream = manifest.get("upstream_repository")
    if upstream != "https://github.com/fulpstation/fulpstation":
        raise ValueError("unexpected audio upstream repository")
    pinned = f"{upstream}/blob/{manifest['revision']}/"
    public_section = re.search(r"required_public_files:\s*\[(.*?)\]", (source / "release/assets.ron").read_text(encoding="utf-8"), re.S)
    required = set(re.findall(r'"([^"\n]+)"', public_section[1])) if public_section else set()
    prefixes = ("sound_", "terminal_")
    registered = set(re.findall(r'"(sounds/(?:sound_|terminal_)[^"\n]+\.ogg)"', (source / "src/audio/selected.rs").read_text(encoding="utf-8")))
    imported = {path.relative_to(assets).as_posix() for path in audio if path.name.startswith(prefixes)}
    declared = set()
    for record in manifest["files"]:
        name = record["file"]
        path = safe_path(assets, name)
        if name in declared or not name.startswith(tuple("sounds/" + prefix for prefix in prefixes)) or path.suffix != ".ogg":
            raise ValueError(f"invalid or duplicate audio import: {name}")
        declared.add(name)
        if not path.is_file(): raise ValueError(f"missing approved audio: {name}")
        data = path.read_bytes()
        if not data.startswith(b"OggS") or b"\x01vorbis" not in data[:128]:
            raise ValueError(f"approved audio is not OGG Vorbis: {name}")
        if hashlib.sha256(data).hexdigest() != record["sha256"]:
            raise ValueError(f"approved audio hash changed: {name}")
        blob = hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest()
        if blob != record["git_blob_sha1"]:
            raise ValueError(f"approved audio differs from its pinned upstream blob: {name}")
        license_name = AUDIO_LICENSES.get(record.get("asset_license"))
        if not license_name or not record.get("license_basis") or not record.get("credit") or not record.get("chemgame_changes"):
            raise ValueError(f"incomplete audio attribution: {name}")
        safe_path(Path("."), record["upstream_path"])
        if record["upstream_url"] != pinned + record["upstream_path"] or not record.get("attribution_urls"):
            raise ValueError(f"missing pinned audio source/attribution: {name}")
        if any(not url.startswith(pinned) for url in record["attribution_urls"]):
            raise ValueError(f"audio attribution is not pinned: {name}")
        row = next((row for row in credits.splitlines() if f"`{path.name}`" in row), "")
        if license_name not in row or record["upstream_url"] not in row or record["credit"] not in row:
            raise ValueError(f"missing or stale audio credit row: {name}")
        if name not in required: raise ValueError(f"approved audio must be required public audio: {name}")
    if declared != imported or declared != registered:
        raise ValueError(f"approved audio inventory/registration differs: missing={sorted((imported | registered) - declared)}, extra={sorted(declared - (imported & registered))}")
    print(f"Verified {len(declared)} approved audio imports and credits for {len(audio)} OGG files")
    return {"imports": len(declared), "ogg_files": len(audio)}

def validate_binary(path, platform):
    with path.open("rb") as f:
        header = f.read(64)
        if len(header) < 64: raise ValueError(f"truncated binary: {path}")
        if platform == "Linux":
            if header[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", header, 18)[0] != 62:
                raise ValueError(f"not an x86_64 Linux ELF: {path}")
        else:
            if header[:2] != b"MZ": raise ValueError(f"not a PE binary: {path}")
            f.seek(struct.unpack_from("<I", header, 60)[0])
            if f.read(6) != b"PE\0\0\x64\x86": raise ValueError(f"not an x86_64 Windows binary: {path}")

def stage(source, assets, binaries, platform, destination, skipped):
    source, assets, binaries, destination = map(Path, (source, assets, binaries, destination))
    manifest = verify_snapshot(source)
    if destination.exists(): raise ValueError("stage destination must be new")
    inventory = read_json(assets.with_suffix(".inventory.json"))
    destination.mkdir(parents=True)
    expected = {}
    for name, checksum in inventory.items():
        original = safe_path(assets, name)
        if digest(original) != checksum: raise ValueError(f"asset package changed: {name}")
        target = safe_path(destination, name)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(original, target)
        expected[name] = checksum
    for name in BINARIES[platform]:
        original = binaries / name
        validate_binary(original, platform)
        shutil.copyfile(original, destination / name)
        expected[name] = digest(original)
    config = source / "release/steam-input-files.json"
    if config.exists():
        for name in read_json(config):
            original = safe_path(source / "release", name)
            target = safe_path(destination, name)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(original, target)
            expected[name] = digest(original)
    if platform == "Linux": (destination / "chemgame").chmod(0o755)
    report = {"snapshot_id": manifest["snapshot_id"], "git_head": manifest["git_head"], "platform": platform, "tests_skipped": skipped, "files": expected}
    write_json(destination.with_suffix(".stage.json"), report)
    audit(destination, manifest["snapshot_id"])

def audit(stage_root, snapshot_id):
    stage_root = Path(stage_root)
    report = read_json(stage_root.with_suffix(".stage.json"))
    if report["snapshot_id"] != snapshot_id: raise ValueError("stage belongs to a different snapshot")
    actual = {p.relative_to(stage_root).as_posix(): digest(p) for p in walk(stage_root)}
    for name in report["files"]: safe_path(stage_root, name)
    if actual != report["files"]: raise ValueError(f"stage has missing, changed or extra files: {stage_root}")
    for name in BINARIES[report["platform"]]: validate_binary(stage_root / name, report["platform"])
    if report["platform"] == "Linux" and os.name != "nt" and not os.access(stage_root / "chemgame", os.X_OK):
        raise ValueError("Linux executable bit is missing")
    print(f"Audited {report['platform']}: {len(actual)} files, snapshot {snapshot_id}")
    return report

def vdf_quote(value):
    value = str(value).replace("\\", "/")
    if any(c in value for c in ('"', "\n", "\r")): raise ValueError("unsafe VDF value")
    return '"' + value + '"'

# Upload targets. The release build itself is identical for every target: the
# game always initialises the parent App ID (src/net/steam.rs), and Valve grants
# playtest owners a licence to it, so a playtest upload is a packaging choice
# rather than a different binary.
#
# "branch" is the SetLive value: the build is assigned to that branch on upload,
# and promoting it to the public/default branch stays a deliberate click in
# Steamworks. Both targets use a passworded "candidate" branch.
#
# SetLive must name an existing, non-default branch. "default" is rejected --
# SteamPipe will not set a build live on the default branch from a VDF, and
# reports a bare "Failed to commit build ... : Failure" *after* the content has
# already uploaded, which looks like an upload problem but is not. An empty
# value uploads without assigning the build to anything, which is the safe
# fallback when no branch exists yet.
TARGETS = {
    "release":  {"app": "5103230", "windows_depot": "5103231", "branch": "candidate", "label": "ChemGame"},
    "playtest": {"app": "5226590", "windows_depot": "5226591", "branch": "candidate", "label": "ChemGame Playtest"},
}

def target_config(target, branch=None):
    if target not in TARGETS: raise ValueError(f"unknown target {target!r}; expected one of {', '.join(sorted(TARGETS))}")
    config = dict(TARGETS[target])
    # An explicit branch overrides the target default; "-" means "no branch".
    if branch is not None: config["branch"] = "" if branch == "-" else branch
    if config["branch"] == "default":
        raise ValueError("SetLive cannot be 'default': Steam rejects the commit. Use a real branch, or '-' to upload without assigning it.")
    return config

def make_vdf(run, selected, linux_id, target="release", branch=None):
    run = Path(run).resolve()
    source = read_json(run / "snapshot.json")
    config = target_config(target, branch)
    reserved = {config["app"], config["windows_depot"]}
    depots = {"Windows": config["windows_depot"], "Linux": linux_id}
    lines = []
    for platform in selected.split(","):
        depot = depots[platform]
        if not depot or not depot.isdigit() or depot == "0": raise ValueError(f"configure a real {platform} depot ID before upload")
        if platform == "Linux" and depot in reserved: raise ValueError("Linux depot must be distinct from App ID and Windows depot")
        stage_root = run / (platform.lower() + "-content")
        audit(stage_root, source["snapshot_id"])
        depot_file = run / ("depot_" + platform.lower() + ".vdf")
        depot_file.write_text('"DepotBuild"\n{\n"DepotID" ' + vdf_quote(depot) + '\n"ContentRoot" ' + vdf_quote(stage_root) + '\n"FileMapping"\n{\n"LocalPath" "*"\n"DepotPath" "."\n"Recursive" "1"\n}\n}\n', encoding="utf-8")
        lines.append(vdf_quote(depot) + " " + vdf_quote(depot_file))
    app = run / "app_build.vdf"
    (run / "build-output").mkdir(exist_ok=True)
    app.write_text('"AppBuild"\n{\n"AppID" ' + vdf_quote(config["app"]) + '\n"Desc" ' + vdf_quote(config["label"] + " " + source["snapshot_id"][:16]) + '\n"BuildOutput" ' + vdf_quote(run / "build-output") + '\n"SetLive" ' + vdf_quote(config["branch"]) + '\n"Preview" "0"\n"Depots"\n{\n' + '\n'.join(lines) + '\n}\n}\n', encoding="utf-8")
    print(app)

def record_upload(run, returncode, target="release", branch=None):
    run = Path(run)
    manifest = read_json(run / "snapshot.json")
    config = target_config(target, branch)
    build_ids = set()
    # Only this unique run's output is eligible; old cached Steam logs cannot
    # turn a failed or interrupted upload into a successful release report.
    # The App ID is matched explicitly so a build for the wrong app can never
    # be read back as a success for this one.
    pattern = r"Successfully finished AppID " + re.escape(config["app"]) + r" build \(BuildID (\d+)\)"
    for path in walk(run / "build-output"):
        if path.suffix.lower() not in (".log", ".txt"): continue
        log = path.read_text(encoding="utf-8", errors="replace")
        build_ids.update(re.findall(pattern, log, re.IGNORECASE))
    success = returncode == 0 and len(build_ids) == 1
    report = {"snapshot_id": manifest["snapshot_id"], "steam_exit_code": returncode,
              "target": target, "app_id": config["app"], "branch": config["branch"],
              "steam_build_id": next(iter(build_ids)) if success else None,
              "outcome": ("uploaded_" + (config["branch"] or "unassigned")) if success else "unconfirmed_or_failed"}
    write_json(run / "upload-result.json", report)
    if not success: raise ValueError("Steam upload not confirmed: inspect this run's build-output and Steamworks; do not assume success or retry blindly")
    where = f"branch {config['branch']}" if config["branch"] else "no branch (set it live in Steamworks)"
    print(f"Confirmed Steam build {report['steam_build_id']} uploaded to {where} (app {config['app']})")

def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="command", required=True)
    s = sub.add_parser("snapshot"); s.add_argument("repo"); s.add_argument("destination")
    s = sub.add_parser("verify-snapshot"); s.add_argument("source")
    s = sub.add_parser("verify-audio"); s.add_argument("source")
    s = sub.add_parser("stage")
    for key in ("source", "assets", "binaries", "platform", "destination"): s.add_argument(key)
    s.add_argument("--skip-tests", action="store_true")
    s = sub.add_parser("audit"); s.add_argument("stage"); s.add_argument("snapshot_id")
    s = sub.add_parser("vdf"); s.add_argument("run"); s.add_argument("platforms"); s.add_argument("linux_id", nargs="?", default="")
    s.add_argument("--target", default="release", choices=sorted(TARGETS)); s.add_argument("--branch", default=None)
    s = sub.add_parser("record-upload"); s.add_argument("run"); s.add_argument("returncode", type=int)
    s.add_argument("--target", default="release", choices=sorted(TARGETS)); s.add_argument("--branch", default=None)
    s = sub.add_parser("target-ids"); s.add_argument("target"); s.add_argument("--branch", default=None)
    args = p.parse_args()
    if args.command == "snapshot": snapshot(args.repo, args.destination)
    elif args.command == "verify-snapshot": verify_snapshot(args.source)
    elif args.command == "verify-audio": verify_audio(args.source)
    elif args.command == "stage": stage(args.source, args.assets, args.binaries, args.platform, args.destination, args.skip_tests)
    elif args.command == "audit": audit(args.stage, args.snapshot_id)
    elif args.command == "vdf": make_vdf(args.run, args.platforms, args.linux_id, args.target, args.branch)
    elif args.command == "record-upload": record_upload(args.run, args.returncode, args.target, args.branch)
    elif args.command == "target-ids":
        config = target_config(args.target, args.branch)
        # A literal "-" stands in for an empty branch so the caller always reads
        # exactly three whitespace-separated fields.
        print(config["app"], config["windows_depot"], config["branch"] or "-")

if __name__ == "__main__":
    try: main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"Release aborted: {error}", file=sys.stderr)
        sys.exit(1)
