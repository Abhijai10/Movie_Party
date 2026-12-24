// Native filesystem paths enter here; all inventory identifiers use a stable
// repository-relative slash form regardless of Windows drive or checkout path.
export function repositoryRelative(pathImplementation, root, file) {
  return pathImplementation.relative(root, file).split(pathImplementation.sep).join("/");
}
export function isDesktopSource(relativeFile) {
  return relativeFile.startsWith("src/");
}
