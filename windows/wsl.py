"""Globe.exe supplies this file on stdin to an isolated Python in the selected WSL distro."""

import base64
import hashlib
import lzma
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile


LIMIT = 512 * 1024 * 1024
MACHINES = {"x86_64": 62, "aarch64": 183}
# The Linux release is a single flat directory. Its installer is never run.
RELEASE = re.compile(r"globe-\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.+-]+)?-linux-(x86_64|aarch64)")
MARKER = b"app.globe-ade.globe.wsl\n"


def local_path(encoded):
    value = base64.b64decode(encoded, validate=True).decode("utf-8")
    if re.match(r"^[a-zA-Z]:/", value):
        try:
            converted = subprocess.run(
                ["/usr/bin/wslpath", "-u", value], check=True, timeout=10,
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            )
        except (OSError, subprocess.SubprocessError) as exc:
            raise ValueError("WSL could not convert this path. Check wslpath and the drive mount.") from exc
        value = converted.stdout.decode("utf-8").removesuffix("\n")
    if not value.startswith("/") or any(c in value for c in "\0\r\n"):
        raise ValueError("Choose an absolute Linux path or a mounted Windows drive.")
    return Path(value)


def check_elf(path, arch):
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f"Cannot run {path}. Install Globe in this distribution first.")
    with path.open("rb") as program:
        header = program.read(64)
    if (len(header) != 64 or header[:7] != b"\x7fELF\x02\x01\x01"
            or int.from_bytes(header[16:18], "little") not in (2, 3)
            or int.from_bytes(header[18:20], "little") != MACHINES.get(arch)):
        raise ValueError(f"Choose a Linux {arch} Globe executable for this distribution.")


def unpack_xz(archive, digest, output):
    # Bound the dictionary as well as the input and output. The Windows side
    # hashes the file it selected; wslpath must give us those same bytes.
    reader = lzma.LZMADecompressor(format=lzma.FORMAT_XZ, memlimit=128 * 1024 * 1024)
    checksum = hashlib.sha256()
    with archive.open("rb") as stream:
        while not reader.eof:
            data = b""
            if reader.needs_input:
                data = stream.read(65536)
                if not data or stream.tell() > LIMIT:
                    raise ValueError("The Globe archive is incomplete or too large.")
                checksum.update(data)
            chunk = reader.decompress(data, max_length=65536)
            if output.tell() + len(chunk) > LIMIT:
                raise ValueError("The unpacked Globe archive is too large.")
            output.write(chunk)
        if reader.unused_data or stream.read(1):
            raise ValueError("Unexpected data after the Globe archive.")
    if checksum.hexdigest() != digest:
        raise ValueError("The Linux archive does not match its SHA-256 checksum.")
    output.seek(0)


def stage(archive, digest, destination, arch):
    root = archive.name.removesuffix(".tar.xz")
    release = RELEASE.fullmatch(root)
    if not archive.name.endswith(".tar.xz") or not release or release[1] != arch:
        raise ValueError(f"Choose globe-<version>-linux-{arch}.tar.xz for this distribution.")
    if not archive.is_file():
        raise ValueError("WSL cannot read the selected archive. Check the drive mount.")
    with tempfile.TemporaryFile(dir=destination.parent) as raw:
        unpack_xz(archive, digest, raw)
        with tarfile.open(fileobj=raw, mode="r:") as tar:
            names = set()
            for member in tar:
                name = member.name
                if name in names or len(names) >= 64 or member.size < 0:
                    raise ValueError("The Globe archive has duplicate or invalid entries.")
                names.add(name)
                if name == root and member.isdir() and member.size == 0:
                    continue
                if (not name.startswith(root + "/")
                        or not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]*", name[len(root) + 1:])
                        or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                        or member.issparse() or member.size > LIMIT):
                    raise ValueError("The Globe archive has an unexpected path or file type.")
                if name == root + "/globe":
                    if not member.mode & 0o111:
                        raise ValueError("The archived Globe binary is not executable.")
                    with tar.extractfile(member) as src, destination.open("xb") as dst:
                        shutil.copyfileobj(src, dst)
    if not destination.is_file():
        raise ValueError("This archive contains no Globe executable.")
    destination.chmod(0o700)
    check_elf(destination, arch)


def managed(home):
    root = home / ".globe-ade-wsl"
    marker = root / ".owner"
    binary = root / "globe"
    if root.is_symlink() or root.exists() and (
            not root.is_dir() or root.stat().st_uid != home.stat().st_uid
            or root.stat().st_mode & 0o022 or marker.is_symlink() or not marker.is_file()
            or marker.stat().st_size != len(MARKER) or marker.read_bytes() != MARKER
            or binary.is_symlink() or binary.exists() and not binary.is_file()):
        raise ValueError(f"Globe cannot safely change {root}. Check its files and ownership.")
    return binary


def install(home, archive, digest, arch):
    with tempfile.TemporaryDirectory(dir=home, prefix=".globe-setup-") as temporary:
        payload = Path(temporary) / "install"
        payload.mkdir(mode=0o700)
        binary = payload / "globe"
        stage(archive, digest, binary, arch)
        current = managed(home)
        if current.parent.exists():
            os.replace(binary, current)
        else:
            (payload / ".owner").write_bytes(MARKER)
            os.rename(payload, current.parent)


def remove(home):
    binary = managed(home)
    if not binary.parent.exists():
        return
    binary.unlink(missing_ok=True)
    marker = binary.parent / ".owner"
    if all(item == marker for item in binary.parent.iterdir()):
        marker.unlink()
        binary.parent.rmdir()


def run(args):
    if os.geteuid() == 0:
        raise ValueError("Choose a distribution with a regular user as its default account.")
    home = Path.home()
    if args == ["uninstall"]:
        remove(home)
        return
    if not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
        raise ValueError("WSLg is unavailable. Enable GUI apps in this WSL 2 distribution.")
    arch = platform.machine()
    if len(args) == 3 and args[0] == "install":
        install(home, local_path(args[1]), args[2], arch)
        return
    if not 1 <= len(args) <= 2 or args[0] not in ("check", "launch", "launch-installed"):
        raise ValueError("Unknown Globe launcher request.")
    program = managed(home) if args[0] == "launch" else home / ".local/bin/globe-ade"
    check_elf(program, arch)
    if args[0] == "check":
        return
    command = [str(program)]
    if len(args) == 2:
        folder = local_path(args[1])
        if not folder.is_dir():
            raise ValueError("WSL cannot find the project folder. Check its path and drive mount.")
        command.append(str(folder))
    try:
        process = subprocess.Popen(
            command, cwd=home, start_new_session=True, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
    except OSError as exc:
        raise ValueError("Cannot start Globe. Check executable permissions and the Linux runtime.") from exc
    try:
        status = process.wait(timeout=2)
    except subprocess.TimeoutExpired:
        return
    if status:
        raise ValueError(
            f"Globe exited with code {status}. Check WSLg, Vulkan, Linux libraries and any managed policy."
        )


if __name__ == "__main__":
    try:
        run(sys.argv[1:])
        print("Globe ADE OK")
    except (ValueError, OSError, EOFError, tarfile.TarError, lzma.LZMAError) as error:
        sys.exit(f"Globe ADE: {error}")
