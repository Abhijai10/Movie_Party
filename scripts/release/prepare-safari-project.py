#!/usr/bin/env python3
"""Validate and customize only a freshly generated macOS Safari project."""
import filecmp
import json
import plistlib
import shutil
import subprocess
import sys
from pathlib import Path

root, project, assets = (Path(s).resolve() for s in sys.argv[1:])
project_file = project / "Movie Party.xcodeproj/project.pbxproj"
app_id = "app.movieparty.safari"
version = json.loads((assets / "manifest.json").read_text())["version"]


def require(condition, message):
    if not condition:
        raise SystemExit("Unsupported generated Safari project: " + message)


data = json.loads(subprocess.check_output(["plutil", "-convert", "json", "-o", "-", str(project_file)]))
objects = data["objects"]
targets = {o["productType"]: o for o in objects.values() if o["isa"] == "PBXNativeTarget"}
require(len(targets) == 2, "expected the macOS app and its extension")
app = targets["com.apple.product-type.application"]
ext = targets["com.apple.product-type.app-extension"]
require(app["name"] == "Movie Party" and ext["name"] == "Movie Party Extension", "unexpected targets")
for target, source_name, replacement, bundle_id in (
    (app, "AppDelegate.swift", "MoviePartyApp.swift", app_id),
    (ext, "SafariWebExtensionHandler.swift", "SafariWebExtensionHandler.swift", app_id + ".Extension"),
):
    sources = [objects[p] for p in target["buildPhases"] if objects[p]["isa"] == "PBXSourcesBuildPhase"]
    require(len(sources) == 1, "missing source phase")
    refs = [objects[objects[f]["fileRef"]] for f in sources[0]["files"]]
    require(sum(r.get("path") == source_name for r in refs) == 1, source_name + " missing from target")
    candidates = list(project.rglob(source_name))
    expected = project / target["name"] / source_name
    require(candidates == [expected], "missing or ambiguous source " + source_name)
    shutil.copyfile(root / "safari" / replacement, expected)
    for config_id in objects[target["buildConfigurationList"]]["buildConfigurations"]:
        settings = objects[config_id]["buildSettings"]
        settings["PRODUCT_BUNDLE_IDENTIFIER"] = bundle_id
        settings["MARKETING_VERSION"] = version
        if target is app:
            # Our SwiftUI @main owns the window; don't load the template's NSApplication storyboard.
            settings.pop("INFOPLIST_KEY_NSMainStoryboardFile", None)

resources = project / ext["name"] / "Resources"
files = lambda base: {p.relative_to(base) for p in base.rglob("*") if p.is_file()}
require(files(assets) == files(resources), "converted extension resource inventory differs")
require(all(filecmp.cmp(assets / p, resources / p, shallow=False) for p in files(assets)),
        "converted extension resources differ")
with (project / ext["name"] / "Info.plist").open("rb") as handle:
    config = plistlib.load(handle)["NSExtension"]
require(config["NSExtensionPointIdentifier"] == "com.apple.Safari.web-extension"
        and config["NSExtensionPrincipalClass"].endswith(".SafariWebExtensionHandler"), "wrong extension entry")
# Xcode accepts an XML property list. Retain the object graph, including target memberships and signing settings.
project_file.write_bytes(plistlib.dumps(data, sort_keys=False))
subprocess.run(["plutil", "-lint", str(project_file)], check=True)
print(f"Verified two target sources, identifiers, version {version}, and {len(files(assets))} exact extension assets.")
