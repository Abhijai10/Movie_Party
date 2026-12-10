// Compatibility entry: the implementation moved to `core/` so the Safari
// package can share it. Re-exported here for existing imports and tests.
export {
  PROVIDER_HOSTS,
  REQUIRED_PERMISSIONS,
  isProviderUrl,
  redactUrl,
} from "./core/permissions.js";
export { decodeSecret, deriveToken } from "./core/auth.js";
