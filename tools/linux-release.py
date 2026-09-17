"""WSL platform commands only; release_support owns snapshot and packaging rules."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

import release_support as shared

def checked(args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)

def podman(config, run, sdk, operation, skipped=False):
    cache = Path.home() / ".cache/chemgame"
    for name in ("cargo", "rustup", "target"):
        (cache / name).mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
    key = env.pop("CHEMGAME_ASSET_KEY", "")
    source = run / "source"
    args = ["podman", "--cgroup-manager=cgroupfs", "run", "--rm", "-i", "--userns=keep-id",
            "--volume", f"{cache / 'cargo'}:/cargo", "--volume", f"{cache / 'rustup'}:/rustup",
            "--volume", f"{cache / 'target'}:/build", "--volume", f"{sdk}:/steam-sdk:ro",
            "--volume", f"{run}:/release", "--volume", f"{source}:/release/source:ro",
            "--workdir", "/release/source", config["image"], "bash", "/release/source/tools/linux-container-build.sh",
            operation, config["rust"], str(skipped).lower()]
    # The key is only pipe input, never arguments, files, logs or image metadata.
    checked(args, env=env, input=(key + "\n") if operation == "build" else "", text=True)

def preflight(source, sdk):
    if os.getuid() == 0: raise ValueError("Linux release must run as the rootless build user")
    config = shared.read_json(source / "release/linux-build.json")
    if not re.fullmatch(r"registry\.gitlab\.steamos\.cloud/steamrt/steamrt4/sdk@sha256:[0-9a-f]{64}", config["image"]):
        raise ValueError("Steam SDK image must be pinned to an official repository digest")
    for binary in ("podman", "python3"):
        if not shutil.which(binary): raise ValueError(f"missing Linux prerequisite: {binary}")
    if not (sdk / "redistributable_bin/linux64/libsteam_api.so").is_file(): raise ValueError("Linux Steam SDK library missing")
    checked(["podman", "--cgroup-manager=cgroupfs", "image", "exists", config["image"]])
    return config

def import_run(host_run, run):
    if run.exists(): raise ValueError("Linux release run must be new")
    run.mkdir(parents=True)
    # Linux filesystem keeps sources, build products and upload permission bits.
    for name in ("source", "snapshot.json", "packs", "packs.inventory.json", "windows-content", "windows-content.stage.json"):
        source = host_run / name
        if source.is_dir():
            shared.walk(source)  # reject links before copying
            shutil.copytree(source, run / name)
        elif source.is_file(): shutil.copyfile(source, run / name)
    manifest = shared.verify_snapshot(run / "source")
    if (run / "windows-content").exists(): shared.audit(run / "windows-content", manifest["snapshot_id"])

def import_packages(host_run, run):
    manifest = shared.verify_snapshot(run / "source")
    host = shared.verify_snapshot(host_run / "source")
    if host["snapshot_id"] != manifest["snapshot_id"]: raise ValueError("package copy snapshot mismatch")
    shared.audit(host_run / "windows-content", manifest["snapshot_id"])
    for name in ("packs", "packs.inventory.json", "windows-content", "windows-content.stage.json"):
        source, destination = host_run / name, run / name
        if destination.exists(): raise ValueError("package copy destination must be new")
        if shared.linked(source): raise ValueError("linked package source")
        if source.is_dir():
            shared.walk(source)
            shutil.copytree(source, destination)
        else: shutil.copyfile(source, destination)
    shared.audit(run / "windows-content", manifest["snapshot_id"])

def upload(run, platforms, depot, sdk, user, target="release", branch=None):
    shared.make_vdf(run, platforms, depot, target, branch)
    steam_home = Path.home() / ".local/share/chemgame-steamcmd"
    if not (steam_home / "steamcmd.sh").exists():
        # A writable Linux copy lets SteamCMD update and retain cached login.
        shutil.copytree(sdk / "tools/ContentBuilder/builder_linux", steam_home, dirs_exist_ok=True)
    for path in (steam_home / "steamcmd.sh", steam_home / "linux32/steamcmd"):
        if path.exists(): path.chmod(0o755)
    result = subprocess.run(["bash", str(steam_home / "steamcmd.sh"), "+login", user,
                             "+run_app_build", str(run / "app_build.vdf"), "+quit"], cwd=steam_home)
    shared.record_upload(run, result.returncode, target, branch)

def main():
    p = argparse.ArgumentParser()
    p.add_argument("operation", choices=("preflight", "setup", "import", "packages", "test", "build", "upload"))
    p.add_argument("source", type=Path)
    p.add_argument("run", type=Path)
    p.add_argument("sdk", type=Path)
    p.add_argument("--host-run", type=Path)
    p.add_argument("--skip-tests", action="store_true")
    p.add_argument("--platforms", default="Windows,Linux")
    p.add_argument("--linux-depot", default="")
    p.add_argument("--user", default="")
    p.add_argument("--target", default="release")
    p.add_argument("--branch", default=None)
    args = p.parse_args()
    config = preflight(args.source, args.sdk)
    if args.operation == "preflight": print("Linux preflight passed")
    elif args.operation == "import": import_run(args.host_run, args.run)
    elif args.operation == "packages": import_packages(args.host_run, args.run)
    elif args.operation in ("setup", "test", "build"):
        podman(config, args.run, args.sdk, args.operation, args.skip_tests)
    elif args.operation == "upload": upload(args.run, args.platforms, args.linux_depot, args.sdk, args.user, args.target, args.branch)

if __name__ == "__main__":
    try: main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"Linux release aborted: {error}", file=sys.stderr)
        sys.exit(1)
