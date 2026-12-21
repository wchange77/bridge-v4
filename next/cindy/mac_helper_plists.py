"""Set stable identities for the four Electron helpers during offline assembly only."""
import argparse
import os
from pathlib import Path
import plistlib
import stat


APP_ID = "work.bridge.vessel"
BASE_ID = APP_ID + ".helper"
ROLES = {
    "Electron Helper": BASE_ID,
    "Electron Helper (GPU)": BASE_ID + ".gpu",
    "Electron Helper (Plugin)": BASE_ID + ".plugin",
    "Electron Helper (Renderer)": BASE_ID + ".renderer",
}


def check(ok):
    if not ok:
        raise ValueError("Unexpected Electron helper layout or identity")


def regular(path):
    info = path.lstat()
    check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and path.resolve(strict=True) == path)
    return info


def inventory(contents, *, prepared):
    frameworks = Path(contents).absolute() / "Frameworks"
    check(frameworks.resolve(strict=True) == frameworks and frameworks.is_dir())
    found = {p.name for p in frameworks.iterdir() if p.name.startswith("Electron Helper") and p.suffix == ".app"}
    check(found == {name + ".app" for name in ROLES})
    result = []
    for name, identifier in ROLES.items():
        directory = frameworks / (name + ".app") / "Contents"
        info = directory / "Info.plist"
        binary = directory / "MacOS" / name
        check(directory.resolve(strict=True) == directory)
        check(regular(info).st_size in range(1, 1024 * 1024 + 1))
        executable = regular(binary)
        check(executable.st_size > 0 and (os.name == "nt" or executable.st_mode & 0o111))
        metadata = plistlib.loads(info.read_bytes())
        check(isinstance(metadata, dict) and metadata.get("CFBundlePackageType") == "APPL")
        check(metadata.get("CFBundleName") == name)
        check(metadata.get("CFBundleExecutable", name) == name)
        check(metadata.get("CFBundleIdentifier") in ("com.github.Electron.helper", BASE_ID, identifier))
        if prepared:
            check(metadata.get("CFBundleExecutable") == name and metadata["CFBundleIdentifier"] == identifier)
        result.append((info, name, identifier, metadata))
    return result


def prepare_helpers(contents):
    # Validate the complete set before writing. Do not update an installed or already signed copy.
    helpers = inventory(contents, prepared=False)
    check(not os.path.lexists(Path(contents) / "_CodeSignature"))
    for info, _, _, _ in helpers:
        check(not os.path.lexists(info.parent / "_CodeSignature"))
    for info, name, identifier, metadata in helpers:
        expected = dict(metadata, CFBundleExecutable=name, CFBundleIdentifier=identifier,
                        CFBundleDisplayName=name.replace("Electron", "舰桥", 1))
        if expected != metadata:
            info.write_bytes(plistlib.dumps(expected))
    inventory(contents, prepared=True)


def main():
    parser = argparse.ArgumentParser(description="Read-only verification of the four Crush Electron helpers")
    parser.add_argument("contents", type=Path, help="Contents folder of the staged Mac application")
    args = parser.parse_args()
    try:
        inventory(args.contents, prepared=True)
    except (OSError, ValueError, TypeError, plistlib.InvalidFileException):
        print("Electron helper identities or layout failed verification")
        return 1
    print("Verified four distinct Electron helper identities and executable names")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
