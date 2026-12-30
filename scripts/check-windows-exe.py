#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT
"""Checks that the Windows .exe looks like a normal Windows program: no console window of its
own (GUI subsystem), nothing needed beside it that Windows does not have, the icon in all its
sizes, version details and one manifest.

usage: check-windows-exe.py EXE VERSION
"""

import struct
import sys

RT_ICON, RT_GROUP_ICON, RT_VERSION, RT_MANIFEST = 3, 14, 16, 24
# What Windows 10 1903 and newer has itself. Anything else would have to be shipped along: the
# program would not start ("libstdc++-6.dll was not found").
WINDOWS_DLLS = set("""
advapi32 bcrypt bcryptprimitives combase crypt32 d3d11 dwmapi dxgi gdi32 imm32 kernel32 mf mfplat
mfreadwrite mmdevapi msvcrt ntdll ole32 oleaut32 opengl32 propsys rpcrt4 secur32 shell32 shlwapi
user32 userenv uxtheme winmm ws2_32
""".split())
SIZES = {16, 20, 24, 32, 40, 48, 64, 128, 256}


def resources(data):
    """(subsystem, {type id: [bytes of each resource]}, imported DLLs) of a PE32+ file."""
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    assert data[pe : pe + 4] == b"PE\0\0", "not a PE file"
    sections, opt_size = struct.unpack_from("<H12xH", data, pe + 6)
    opt = pe + 24
    assert struct.unpack_from("<H", data, opt)[0] == 0x20B, "not a 64-bit program"
    subsystem = struct.unpack_from("<H", data, opt + 68)[0]
    import_rva = struct.unpack_from("<I", data, opt + 112 + 1 * 8)[0]
    res_rva = struct.unpack_from("<I", data, opt + 112 + 2 * 8)[0]
    table = [struct.unpack_from("<8x4I", data, opt + opt_size + 40 * i) for i in range(sections)]

    def offset(rva):
        for size, start, raw_size, raw in table:
            if start <= rva < start + max(size, raw_size):
                return raw + rva - start
        raise AssertionError(f"address {rva:#x} is in no section")

    dlls = set()
    entry = offset(import_rva) if import_rva else None
    while entry and (name := struct.unpack_from("<12xI", data, entry)[0]):
        at = offset(name)
        dlls.add(data[at : data.index(b"\0", at)].decode().lower())
        entry += 20

    found = {}
    if not res_rva:
        return subsystem, found, dlls
    base = offset(res_rva)

    def walk(at, kind):
        named, numbered = struct.unpack_from("<12x2H", data, at)
        for i in range(named + numbered):
            name, child = struct.unpack_from("<2I", data, at + 16 + 8 * i)
            if child & 0x80000000:
                walk(base + (child & 0x7FFFFFFF), name if kind is None else kind)
            else:
                rva, size = struct.unpack_from("<2I", data, base + child)
                found.setdefault(kind, []).append(data[offset(rva) : offset(rva) + size])

    walk(base, None)
    return subsystem, found, dlls


def problems(data, version):
    subsystem, found, dlls = resources(data)
    out = []
    foreign = sorted(d for d in dlls if not d.startswith("api-ms-win-") and d.removesuffix(".dll") not in WINDOWS_DLLS)
    if foreign:
        out.append(f"needs {', '.join(foreign)}, which Windows does not have")
    if subsystem != 2:
        out.append(f"subsystem {subsystem}, not 2 (Windows GUI): a console window would open")

    sizes = set()
    for group in found.get(RT_GROUP_ICON, []):
        count = struct.unpack_from("<4xH", group)[0]
        sizes |= {group[6 + 14 * i] or 256 for i in range(count)}
    if sizes != SIZES or len(found.get(RT_ICON, [])) < len(SIZES):
        out.append(f"icon sizes {sorted(sizes)}, expected {sorted(SIZES)}")

    info = b"".join(found.get(RT_VERSION, [])).decode("utf-16-le", "replace")
    wanted = ["ProductName\0", "FileDescription\0", "Harmony\0", "ProductVersion\0",
              f"{version}\0", "LegalCopyright\0", "Apache-2.0 OR MIT"]
    missing = [w.rstrip("\0") for w in wanted if w not in info]
    if missing:
        out.append(f"version details lack {missing}")

    manifests = [m.decode("utf-8-sig", "replace") for m in found.get(RT_MANIFEST, [])]
    if len(manifests) != 1:
        out.append(f"{len(manifests)} manifests, expected one")
    else:
        for wanted in ['level="asInvoker"', ">PerMonitorV2<", ">UTF-8<",
                       "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"]:
            if wanted not in manifests[0]:
                out.append(f"the manifest lacks {wanted}")
    return out


if __name__ == "__main__":
    exe, version = sys.argv[1], sys.argv[2]
    with open(exe, "rb") as file:
        bad = problems(file.read(), version)
    for line in bad:
        print(f"{exe}: {line}", file=sys.stderr)
    if not bad:
        print(f"{exe}: GUI program that needs only Windows, with icon, version {version} and manifest")
    sys.exit(1 if bad else 0)
