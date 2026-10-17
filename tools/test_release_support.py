"""Failure-path tests; synthetic executables are audit fixtures, never shipped."""
import contextlib
import io
import hashlib
import importlib.util
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock

import release_support as release
_linux_spec = importlib.util.spec_from_file_location("linux_release", Path(__file__).with_name("linux-release.py"))
linux_release = importlib.util.module_from_spec(_linux_spec)
_linux_spec.loader.exec_module(linux_release)


class AudioImportTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="chemgame audio release tests ")
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name)
        self.sound = self.repo / "assets/sounds/sound_test.ogg"
        self.sound.parent.mkdir(parents=True)
        # Header-only audit fixture. Playback decoding is tested with the real clips.
        data = b"OggS" + b"\0" * 24 + b"\x01vorbis" + b"audit fixture"
        self.sound.write_bytes(data)
        revision = "a" * 40
        self.pinned = f"https://github.com/fulpstation/fulpstation/blob/{revision}/"
        self.record = {"file": "sounds/sound_test.ogg", "upstream_path": "sound/test.ogg", "upstream_url": self.pinned + "sound/test.ogg",
                       "sha256": hashlib.sha256(data).hexdigest(), "git_blob_sha1": hashlib.sha1(b"blob " + str(len(data)).encode() + b"\0" + data).hexdigest(),
                       "asset_license": "CC0-1.0", "license_basis": "explicit per-file metadata", "credit": "Test recorder",
                       "chemgame_changes": "unmodified audio", "attribution_urls": [self.pinned + "sound/attribution.txt"]}
        self.manifest = {"schema_version": 1, "upstream_repository": "https://github.com/fulpstation/fulpstation", "revision": revision, "files": [self.record]}
        for directory in ("tools", "release", "src/audio"):
            (self.repo / directory).mkdir(parents=True)
        self.write_manifest()
        (self.repo / "CREDITS.md").write_text(f"1 `.ogg` files\n| `sound_test.ogg` | CC0 1.0 | Test recorder | {self.record['upstream_url']} |\n", encoding="utf-8")
        (self.repo / "release/assets.ron").write_text('required_public_files: ["sounds/sound_test.ogg"]', encoding="utf-8")
        (self.repo / "src/audio/selected.rs").write_text('"sounds/sound_test.ogg"', encoding="utf-8")

    def write_manifest(self):
        release.write_json(self.repo / release.AUDIO_SOURCES, self.manifest)

    def verify(self):
        with contextlib.redirect_stdout(io.StringIO()):
            return release.verify_audio(self.repo)

    def test_credited_registered_pinned_import_passes(self):
        self.assertEqual(self.verify(), {"imports": 1, "ogg_files": 1})

    def test_terminal_import_needs_the_same_credits_registration_and_public_requirement(self):
        data = self.sound.read_bytes()
        self.sound.unlink()
        self.sound = self.sound.with_name("terminal_error.ogg")
        self.sound.write_bytes(data)
        self.record["file"] = "sounds/terminal_error.ogg"
        self.record["upstream_path"] = "sound/machines/terminal/terminal_error.ogg"
        self.record["upstream_url"] = self.pinned + self.record["upstream_path"]
        self.write_manifest()
        (self.repo / "CREDITS.md").write_text(f"1 `.ogg` files\n| `terminal_error.ogg` | CC0 1.0 | Test recorder | {self.record['upstream_url']} |\n", encoding="utf-8")
        (self.repo / "release/assets.ron").write_text('required_public_files: ["sounds/terminal_error.ogg"]', encoding="utf-8")
        (self.repo / "src/audio/selected.rs").write_text('"sounds/terminal_error.ogg"', encoding="utf-8")
        self.assertEqual(self.verify(), {"imports": 1, "ogg_files": 1})
        for name in ("CREDITS.md", "release/assets.ron", "src/audio/selected.rs"):
            path = self.repo / name
            original = path.read_text(encoding="utf-8")
            path.write_text("1 `.ogg` files", encoding="utf-8")
            with self.subTest(missing=name), self.assertRaises(ValueError):
                self.verify()
            path.write_text(original, encoding="utf-8")

    def test_uncredited_terminal_import_cannot_hide_outside_the_inventory(self):
        self.sound.with_name("terminal_uncredited.ogg").write_bytes(self.sound.read_bytes())
        credits = self.repo / "CREDITS.md"
        credits.write_text(credits.read_text(encoding="utf-8").replace("1 `.ogg`", "2 `.ogg`"), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "inventory/registration differs"):
            self.verify()

    def test_changed_recording_fails_even_if_it_still_has_a_vorbis_header(self):
        self.sound.write_bytes(self.sound.read_bytes() + b"changed")
        with self.assertRaisesRegex(ValueError, "hash changed"):
            self.verify()

    def test_updating_only_the_local_hash_does_not_claim_modified_audio_is_upstream(self):
        self.sound.write_bytes(self.sound.read_bytes() + b"changed")
        self.record["sha256"] = release.digest(self.sound)
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "pinned upstream blob"):
            self.verify()

    def test_correct_total_count_does_not_hide_a_missing_credit_row(self):
        (self.repo / "CREDITS.md").write_text("1 `.ogg` files", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "credit row"):
            self.verify()

    def test_import_cannot_ship_without_runtime_registration_or_public_requirement(self):
        for path in ("src/audio/selected.rs", "release/assets.ron"):
            with self.subTest(path=path):
                file = self.repo / path
                original = file.read_text(encoding="utf-8")
                file.write_text("", encoding="utf-8")
                with self.assertRaises(ValueError):
                    self.verify()
                file.write_text(original, encoding="utf-8")

    def test_extra_import_and_unsupported_license_are_rejected(self):
        extra = self.sound.with_name("sound_uncredited.ogg")
        extra.write_bytes(self.sound.read_bytes())
        credits = self.repo / "CREDITS.md"
        credits.write_text(credits.read_text(encoding="utf-8").replace("1 `.ogg`", "2 `.ogg`"), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "inventory/registration differs"):
            self.verify()
        extra.unlink()
        credits.write_text(credits.read_text(encoding="utf-8").replace("2 `.ogg`", "1 `.ogg`"), encoding="utf-8")
        self.record["asset_license"] = "CC-BY-NC-3.0"
        self.write_manifest()
        with self.assertRaisesRegex(ValueError, "incomplete audio attribution"):
            self.verify()


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="chemgame release tests ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.repo = self.root / "working tree"
        self.repo.mkdir()
        for name in ("Cargo.toml", "Cargo.lock", "build.rs", "CREDITS.md", "EULA.md", "PRIVACY.md", "release/assets.ron", "assets/sounds/untracked.ogg", "src/main.rs",
                     "art-source/life-between-departments/inventory.json", "art-source/medical-intake/inventory.json"):
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(name, encoding="utf-8")
        self.run = self.root / "run"
        self.source = self.run / "source"
        self.addCleanup(mock.patch.stopall)
        mock.patch.object(release.subprocess, "check_output", return_value="test-head\n").start()
        mock.patch.object(release.subprocess, "run", return_value=mock.Mock(returncode=0)).start()

    def snapshot(self):
        with contextlib.redirect_stdout(io.StringIO()):
            return release.snapshot(self.repo, self.source)

    def package(self, platform="Linux"):
        manifest = self.snapshot()
        packs = self.run / "packs"
        packs.mkdir()
        (packs / "content_00.cgp").write_bytes(b"test pack")
        release.write_json(packs.with_suffix(".inventory.json"), {"content_00.cgp": release.digest(packs / "content_00.cgp")})
        binary_root = self.root / "binaries"
        binary_root.mkdir()
        for name in release.BINARIES[platform]:
            header = bytearray(80)
            if platform == "Linux":
                header[:6] = b"\x7fELF\x02\x01"
                struct.pack_into("<H", header, 18, 62)
            else:
                header[:2] = b"MZ"
                struct.pack_into("<I", header, 60, 64)
                header[64:70] = b"PE\0\0\x64\x86"
            (binary_root / name).write_bytes(header)
        stage = self.run / (platform.lower() + "-content")
        with contextlib.redirect_stdout(io.StringIO()):
            release.stage(self.source, packs, binary_root, platform, stage, True)
        return stage, manifest["snapshot_id"]

    def test_snapshot_includes_untracked_assets_excludes_local_secrets_and_freezes_edits(self):
        (self.repo / "tools").mkdir()
        (self.repo / "tools/release.local.psd1").write_text("local settings")
        (self.repo / "assets/.env").write_text("private environment")
        manifest = self.snapshot()
        self.assertIn("assets/sounds/untracked.ogg", manifest["files"])
        self.assertNotIn("assets/.env", manifest["files"])
        self.assertNotIn("tools/release.local.psd1", manifest["files"])
        (self.repo / "src/main.rs").write_text("later edit")
        self.assertEqual(release.verify_snapshot(self.source)["snapshot_id"], manifest["snapshot_id"])
        self.assertNotEqual((self.repo / "src/main.rs").read_bytes(), (self.source / "src/main.rs").read_bytes())

    def test_edit_during_capture_aborts_without_manifest(self):
        original = release.shutil.copyfile
        def changing_copy(source, target):
            result = original(source, target)
            if source.name == "main.rs": source.write_text("concurrent change")
            return result
        with mock.patch.object(release.shutil, "copyfile", side_effect=changing_copy):
            with self.assertRaisesRegex(ValueError, "source changed"):
                self.snapshot()
        self.assertFalse((self.run / "snapshot.json").exists())

    def test_glb_test_inventories_are_frozen_without_other_authoring_files(self):
        names = ("art-source/life-between-departments/inventory.json", "art-source/medical-intake/inventory.json")
        for name in names:
            (self.repo / name).with_name("private-source.blend").write_bytes(b"authoring only")
        manifest = self.snapshot()
        for name in names:
            with self.subTest(inventory=name):
                self.assertIn(name, manifest["files"])
                self.assertEqual((self.source / name).read_bytes(), (self.repo / name).read_bytes())
                self.assertFalse((self.source / name).with_name("private-source.blend").exists())
                (self.repo / name).write_text("later authoring edit", encoding="utf-8")
        self.assertEqual(release.verify_snapshot(self.source)["snapshot_id"], manifest["snapshot_id"])

    def test_missing_glb_test_inventory_fails_before_creating_a_snapshot(self):
        for name in ("art-source/life-between-departments/inventory.json", "art-source/medical-intake/inventory.json"):
            with self.subTest(inventory=name):
                inventory = self.repo / name
                original = inventory.read_bytes()
                inventory.unlink()
                try:
                    with self.assertRaisesRegex(ValueError, "missing snapshot input: art-source/"):
                        self.snapshot()
                    self.assertFalse(self.source.exists())
                finally:
                    inventory.write_bytes(original)

    def test_stage_changes_extras_missing_and_mismatched_snapshot_fail(self):
        stage, snapshot_id = self.package()
        self.assertTrue(release.read_json(stage.with_suffix(".stage.json"))["tests_skipped"])
        with self.assertRaisesRegex(ValueError, "different snapshot"):
            release.audit(stage, "stale")
        extra = stage / "private.ron"
        extra.write_text("unexpected")
        with self.assertRaisesRegex(ValueError, "extra files"): release.audit(stage, snapshot_id)
        extra.unlink()
        pack = stage / "content_00.cgp"
        pack.write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "changed"): release.audit(stage, snapshot_id)
        pack.unlink()
        with self.assertRaisesRegex(ValueError, "missing"): release.audit(stage, snapshot_id)

    def test_invalid_depot_ids_and_stale_packages_prevent_vdf(self):
        stage, _ = self.package()
        for depot in ("", "0", "5103230", "5103231", "12\n3"):
            with self.assertRaises(ValueError): release.make_vdf(self.run, "Linux", depot)
            self.assertFalse((self.run / "app_build.vdf").exists())
        (stage / "chemgame").unlink()
        with self.assertRaises(ValueError): release.make_vdf(self.run, "Linux", "123456")
        self.assertFalse((self.run / "app_build.vdf").exists())

    def test_playtest_target_uses_its_own_app_depot_and_branch(self):
        stage, snapshot_id = self.package("Windows")
        release.make_vdf(self.run, "Windows", "", target="playtest")
        app = (self.run / "app_build.vdf").read_text()
        self.assertIn('"AppID" "5226590"', app)
        # Same deliberate two-step as the parent game: land on candidate, then
        # promote by hand. "default" must never be emitted -- Steam rejects the
        # commit after the content has already uploaded.
        self.assertIn('"SetLive" "candidate"', app)
        self.assertNotIn('"SetLive" "default"', app)
        self.assertIn("5226591", app)
        # The parent game's numbers must never leak into a playtest build.
        self.assertNotIn("5103230", app)
        self.assertNotIn("5103231", app)
        # A build log for the wrong app cannot be read back as this one's success.
        out = self.run / "build-output"
        out.mkdir(exist_ok=True)
        (out / "app.log").write_text("Successfully finished AppID 5103230 build (BuildID 999).")
        with self.assertRaises(ValueError): release.record_upload(self.run, 0, "playtest")
        (out / "app.log").write_text("Successfully finished AppID 5226590 build (BuildID 777).")
        release.record_upload(self.run, 0, "playtest")
        report = release.read_json(self.run / "upload-result.json")
        self.assertEqual(report["steam_build_id"], "777")
        self.assertEqual(report["app_id"], "5226590")
        self.assertEqual(report["outcome"], "uploaded_candidate")

    def test_setlive_default_is_refused_and_branch_can_be_overridden(self):
        self.package("Windows")
        # Steam rejects a commit with SetLive "default"; fail before uploading.
        with self.assertRaisesRegex(ValueError, "cannot be 'default'"):
            release.make_vdf(self.run, "Windows", "", target="playtest", branch="default")
        # "-" uploads without assigning the build to any branch.
        release.make_vdf(self.run, "Windows", "", target="playtest", branch="-")
        self.assertIn('"SetLive" ""', (self.run / "app_build.vdf").read_text())
        # An explicit branch overrides the target default.
        release.make_vdf(self.run, "Windows", "", target="playtest", branch="testers")
        self.assertIn('"SetLive" "testers"', (self.run / "app_build.vdf").read_text())

    def test_unknown_target_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "unknown target"): release.target_config("bogus")

    def test_linux_preflight_rejects_missing_tools_and_missing_sdk_library(self):
        release.write_json(self.repo / "release/linux-build.json", {
            "image": "registry.gitlab.steamos.cloud/steamrt/steamrt4/sdk@sha256:" + "0" * 64,
        })
        with mock.patch.object(linux_release.os, "getuid", return_value=1000, create=True):
            with mock.patch.object(linux_release.shutil, "which", return_value=None):
                with self.assertRaisesRegex(ValueError, "missing Linux prerequisite"):
                    linux_release.preflight(self.repo, self.root / "missing sdk")
            with mock.patch.object(linux_release.shutil, "which", return_value="/usr/bin/tool"):
                with self.assertRaisesRegex(ValueError, "library missing"):
                    linux_release.preflight(self.repo, self.root / "missing sdk")

    def test_binary_architecture_and_short_header_rejected(self):
        path = self.root / "binary"
        path.write_bytes(b"MZ")
        with self.assertRaises(ValueError): release.validate_binary(path, "Windows")
        path.write_bytes(b"\x7fELF\x01\x01" + bytes(74))
        with self.assertRaises(ValueError): release.validate_binary(path, "Linux")

    def test_traversal_and_absolute_manifest_paths_rejected(self):
        for path in ("../secret", "/outside", "a/../b", "a\\b", "C:/secret", "a//b"):
            with self.assertRaises(ValueError): release.safe_path(self.root, path)

    @unittest.skipIf(os.name == "nt", "Linux permission/case/symlink contract")
    def test_linux_case_permissions_and_links(self):
        stage, snapshot_id = self.package()
        exe = stage / "chemgame"
        exe.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "executable bit"): release.audit(stage, snapshot_id)
        exe.chmod(0o755)
        (stage / "Content_00.cgp").write_bytes(b"wrong case")
        with self.assertRaisesRegex(ValueError, "extra files"): release.audit(stage, snapshot_id)
        (stage / "linked").symlink_to(self.repo, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "linked"): release.audit(stage, snapshot_id)

    def test_upload_requires_current_successful_build_id(self):
        self.snapshot()
        out = self.run / "build-output"
        out.mkdir()
        with self.assertRaisesRegex(ValueError, "not confirmed"): release.record_upload(self.run, 0)
        (out / "app.log").write_text("Successfully finished AppID 5103230 build (BuildID 123456).")
        with self.assertRaisesRegex(ValueError, "not confirmed"): release.record_upload(self.run, 1)
        release.record_upload(self.run, 0)
        self.assertEqual(release.read_json(self.run / "upload-result.json")["steam_build_id"], "123456")

if __name__ == "__main__": unittest.main()
