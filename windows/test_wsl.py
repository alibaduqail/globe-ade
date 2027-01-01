"""Exercise the embedded helper using synthetic data, never a real distribution."""

import base64
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import wsl


def encoded(path):
    return base64.b64encode(str(path).encode()).decode("ascii")


def elf(machine=62, body=b"test"):
    header = bytearray(64)
    header[:7] = b"\x7fELF\x02\x01\x01"
    header[16:20] = bytes((3, 0, machine, 0))
    return bytes(header) + body


class Distribution(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="Globe space Ω & $ ")
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.managed = self.home / ".globe-ade-wsl/globe"
        self.existing = self.home / ".local/bin/globe-ade"
        self.existing.parent.mkdir(parents=True)
        self.existing.write_bytes(elf(body=b"existing"))
        self.existing.chmod(0o700)
        self.project = self.home / "日本語 $HOME; a'b & (folder) "
        self.project.mkdir()
        for replacement in (
            patch.object(wsl.os, "geteuid", return_value=1234),
            patch.object(wsl.platform, "machine", return_value="x86_64"),
            patch.dict(os.environ, HOME=str(self.home), DISPLAY=":0"),
        ):
            replacement.start()
            self.addCleanup(replacement.stop)

    def archive(self, binary=elf(), *, arch="x86_64", extra=(), mode=0o755):
        root = "globe-0.3.0-linux-" + arch
        path = self.home / (root + ".tar.xz")
        with tarfile.open(path, "w:xz", format=tarfile.GNU_FORMAT, preset=0) as package:
            def add(name, kind=tarfile.REGTYPE, data=b"", mode=0o644):
                item = tarfile.TarInfo(name)
                item.mode = mode
                item.type = kind
                item.size = len(data)
                if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                    item.linkname = str(self.existing)
                package.addfile(item, io.BytesIO(data))

            add(root, tarfile.DIRTYPE)
            for name in ("LICENSE", "THIRD_PARTY_LICENSES.txt", "NotoSans-OFL.txt",
                         "LICENSE-provider-artwork", "app.globe-ade.globe.desktop",
                         "app.globe-ade.globe.png", "install.sh"):
                add(root + "/" + name, data=b"never execute")
            if binary is not None:
                add(root + "/globe", data=binary, mode=mode)
            for suffix, kind in extra:
                add(suffix.format(root=root), kind)
        return ["install", encoded(path), hashlib.sha256(path.read_bytes()).hexdigest()]

    def test_install_upgrade_and_remove_leave_existing_app_and_chats_alone(self):
        original = self.existing.read_bytes()
        chat = self.home / "chat.json"
        chat.write_text("keep")
        with patch("wsl.subprocess.Popen") as process:
            wsl.run(self.archive())
            self.assertEqual(self.managed.read_bytes(), elf())
            self.assertEqual(self.managed.stat().st_mode & 0o777, 0o700)
            wsl.run(self.archive(elf(body=b"upgrade")))
            self.assertEqual(self.managed.read_bytes(), elf(body=b"upgrade"))
            self.assertFalse((self.managed.parent / "install.sh").exists())
            wsl.run(["uninstall"])
            wsl.run(["uninstall"])
            process.assert_not_called()
        self.assertFalse(self.managed.parent.exists())
        self.assertEqual(self.existing.read_bytes(), original)
        self.assertEqual(chat.read_text(), "keep")

    def test_accepts_arm64_only_in_a_matching_distribution(self):
        arm = self.archive(elf(183), arch="aarch64")
        with self.assertRaises(ValueError):
            wsl.run(arm)
        with patch("wsl.platform.machine", return_value="aarch64"):
            wsl.run(arm)
            self.assertEqual(self.managed.read_bytes(), elf(183))

    def test_unsafe_members_after_the_binary_do_not_replace_the_previous_version(self):
        wsl.run(self.archive())
        for entry in (
            ("../outside", tarfile.REGTYPE), ("/absolute", tarfile.REGTYPE),
            ("{root}/../other", tarfile.REGTYPE), ("{root}/sub/file", tarfile.REGTYPE),
            ("wrong/globe", tarfile.REGTYPE), ("{root}/globe", tarfile.REGTYPE),
            ("{root}/x", tarfile.SYMTYPE), ("{root}/x", tarfile.LNKTYPE),
            ("{root}/x", tarfile.FIFOTYPE), ("{root}/x", tarfile.CHRTYPE),
            ("{root}/bad\\path", tarfile.REGTYPE),
        ):
            with self.subTest(entry=entry), self.assertRaises(ValueError):
                wsl.run(self.archive(elf(body=b"unsafe"), extra=[entry]))
            self.assertEqual(self.managed.read_bytes(), elf())
        self.assertEqual(self.existing.read_bytes(), elf(body=b"existing"))
        self.assertFalse(list(self.home.glob(".globe-setup-*")))

    def test_rejects_missing_wrong_and_non_executable_files_and_corrupt_archives(self):
        with self.assertRaises(ValueError):
            wsl.run(self.archive(binary=None))
        for body, mode in [(elf(183), 0o755), (b"#!/bin/sh", 0o755), (elf(), 0o644)]:
            with self.assertRaises(ValueError):
                wsl.run(self.archive(body, mode=mode))
        request = self.archive()
        with self.assertRaises(ValueError):
            wsl.run(request[:2] + ["0" * 64])
        with patch("wsl.LIMIT", 4096), self.assertRaises(ValueError):
            wsl.run(request)
        archive = next(self.home.glob("*.tar.xz"))
        archive.write_bytes(archive.read_bytes()[:-10])
        with self.assertRaises(ValueError):
            wsl.run(request)
        self.assertFalse(self.managed.parent.exists())

    def test_refuses_foreign_directory_and_links_on_install_or_remove(self):
        self.managed.parent.symlink_to(self.existing.parent, target_is_directory=True)
        for request in (self.archive(), ["uninstall"]):
            with self.assertRaises(ValueError):
                wsl.run(request)
        self.managed.parent.unlink()
        self.managed.parent.mkdir()
        self.managed.write_bytes(b"unrelated")
        for request in (self.archive(), ["uninstall"]):
            with self.assertRaises(ValueError):
                wsl.run(request)
        self.assertEqual(self.managed.read_bytes(), b"unrelated")
        self.assertEqual(self.existing.read_bytes(), elf(body=b"existing"))

    def test_uninstall_does_not_follow_links_or_erase_extra_user_files(self):
        wsl.run(self.archive())
        self.managed.unlink()
        self.managed.symlink_to(self.existing)
        for request in (self.archive(), ["uninstall"]):
            with self.assertRaises(ValueError):
                wsl.run(request)
        self.assertEqual(self.existing.read_bytes(), elf(body=b"existing"))
        self.managed.unlink()
        wsl.run(self.archive())
        other = self.managed.parent / "my-file"
        other.write_text("keep")
        self.managed.parent.chmod(0o777)
        with self.assertRaises(ValueError):
            wsl.run(["uninstall"])
        self.assertTrue(self.managed.exists())
        self.managed.parent.chmod(0o700)
        wsl.run(["uninstall"])
        self.assertFalse(self.managed.exists())
        self.assertEqual(other.read_text(), "keep")

    def test_duplicate_directory_and_mismatched_release_names_fail_before_install(self):
        request = self.archive(extra=[("{root}", tarfile.DIRTYPE)])
        with self.assertRaises(ValueError):
            wsl.run(request)
        request = self.archive()
        renamed = self.home / "globe-1.0.0-linux-x86_64.tar.xz"
        next(self.home.glob("*.tar.xz")).rename(renamed)
        with self.assertRaises(ValueError):
            wsl.run(["install", encoded(renamed), request[2]])
        self.assertFalse(self.managed.parent.exists())

    def test_both_launch_modes_keep_the_whole_project_in_one_argument(self):
        wsl.run(self.archive())
        with patch("wsl.subprocess.Popen") as popen:
            popen.return_value.wait.side_effect = subprocess.TimeoutExpired(["globe"], 2)
            wsl.run(["check"])
            popen.assert_not_called()
            wsl.run(["launch"])
            self.assertEqual(popen.call_args.args[0], [str(self.managed)])
            wsl.run(["launch-installed", encoded(self.project)])
            self.assertEqual(popen.call_args.args[0], [str(self.existing), str(self.project)])
            self.assertFalse(popen.call_args.kwargs.get("shell", False))
            self.assertEqual(popen.call_args.kwargs["cwd"], self.home)

    def test_windows_drive_path_converted_as_data_with_trailing_spaces_preserved(self):
        path = "D:/Work & 自分/O'Brien $(start);  "
        result = subprocess.CompletedProcess([], 0, stdout=(str(self.project) + "\n").encode())
        with patch("wsl.subprocess.run", return_value=result) as convert:
            with patch("wsl.subprocess.Popen") as popen:
                popen.return_value.wait.return_value = 0
                wsl.run(["launch-installed", encoded(path)])
                self.assertEqual(convert.call_args.args[0], ["/usr/bin/wslpath", "-u", path])
                self.assertEqual(popen.call_args.args[0], [str(self.existing), str(self.project)])

    def test_conversion_failure_does_not_fall_back_to_another_directory(self):
        with patch("wsl.subprocess.run", side_effect=FileNotFoundError):
            with patch("wsl.subprocess.Popen") as popen, self.assertRaisesRegex(ValueError, "wslpath"):
                wsl.run(["launch-installed", encoded("C:/unmounted")])
            popen.assert_not_called()

    def test_invalid_setup_and_failed_launch_are_visible(self):
        with patch.dict(os.environ, DISPLAY="", WAYLAND_DISPLAY=""), self.assertRaises(ValueError):
            wsl.run(["check"])
        with patch("wsl.os.geteuid", return_value=0), self.assertRaises(ValueError):
            wsl.run(["check"])
        with patch("wsl.subprocess.Popen") as popen:
            for request in (["launch"], ["launch-installed", encoded(self.home / "missing")],
                            ["launch-installed", encoded("--help")], ["unknown"]):
                with self.assertRaises(ValueError):
                    wsl.run(request)
            popen.assert_not_called()
            popen.return_value.wait.return_value = 127
            with self.assertRaisesRegex(ValueError, "127"):
                wsl.run(["launch-installed"])
            popen.side_effect = FileNotFoundError()
            with self.assertRaisesRegex(ValueError, "Linux runtime"):
                wsl.run(["launch-installed"])

    def test_embedded_transport_reports_a_bad_request_and_never_executes_it(self):
        script = Path(wsl.__file__).read_bytes()
        for preamble in (b"", b"\xef\xbb\xbf"):
            with self.subTest(preamble=preamble):
                result = subprocess.run(
                    [sys.executable, "-I", "-S", "-B", "-X", "utf8", "-", "invalid"],
                    input=preamble + script, env={"HOME": str(self.home), "DISPLAY": ":0"},
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn(b"Globe ADE:", result.stderr)
                self.assertEqual(result.stdout, b"")


def verify_release(archive):
    """Exercise a release job's actual tarball without starting its executable."""
    with tempfile.TemporaryDirectory(prefix="Globe release ") as directory:
        home = Path(directory)
        checksum = hashlib.sha256()
        with archive.open("rb") as stream:
            for chunk in iter(lambda: stream.read(65536), b""):
                checksum.update(chunk)
        arch = {"arm64": "aarch64"}.get(wsl.platform.machine(), wsl.platform.machine())
        wsl.install(home, archive, checksum.hexdigest(), arch)
        wsl.check_elf(home / ".globe-ade-wsl/globe", arch)
        wsl.remove(home)
        if list(home.iterdir()):
            raise RuntimeError("Release uninstall left files in the test home.")
        print(f"Globe WSL install and uninstall passed for {archive.name}")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--release":
        verify_release(Path(sys.argv[2]))
    else:
        unittest.main()
