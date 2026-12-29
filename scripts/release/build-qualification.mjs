// The existing build identity identifies source/version/protocol, not profile.
// For new package inspections only, require the actual binary's additive
// qualification marker. This is a guard against accidental wrong-build
// packaging, not a substitute for signed artifact or physical verification.
const prefix = Buffer.from("MP_BUILD_QUALIFICATION_V1|");
export function expectedBuildQualification(platform, source, version) {
  if (!/^[0-9a-f]{40}$/.test(source) || !/^\d+\.\d+\.\d+$/.test(version))
    throw Error("Invalid exact build qualification identity");
  const transport = platform === "macos-aarch64" ? "system-curl" :
    platform === "windows-x64" ? "legacy-cli" : null;
  if (!transport) throw Error("Unknown build qualification platform");
  return "MP_BUILD_QUALIFICATION_V1|" + source + "|" + version +
    "|release|" + transport + "|tracked-clean-source|";
}
export function inspectBuildQualification(binary, platform, source, version) {
  const expected = expectedBuildQualification(platform, source, version);
  const bytes = Buffer.from(expected);
  let count = 0;
  // Reject an absent marker or any conflicting developer/route/source marker,
  // even if the correct marker was separately present. Duplicate identical
  // strings may be retained by a native linker and are not a conflict.
  for (let at = binary.indexOf(prefix); at >= 0; at = binary.indexOf(prefix, at + prefix.length)) {
    if (!binary.subarray(at, at + bytes.length).equals(bytes))
      throw Error("Conflicting or unqualified binary build qualification: " + platform);
    count++;
  }
  if (!count) throw Error("Missing exact release build qualification: " + platform);
  return expected;
}
