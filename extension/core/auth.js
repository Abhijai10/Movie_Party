// Message authentication: the only code allowed to touch a session key.

import { SESSION_KEY_BYTES } from "./protocol.js";

/**
 * Decode the session key the app issued. The app encodes it as base64url, but
 * this accepts standard base64 too and tolerates missing padding, because the
 * alphabet of the transport is not the thing being trusted — the decoded key
 * size is. A key of any other size could never verify a frame, so it is not a
 * key and is refused here rather than failing later with a confusing mismatch.
 */
export function decodeSecret(text) {
  if (typeof text !== "string") return null;
  const body = text.trim().replace(/=+$/, "");
  if (body.length === 0 || !/^[A-Za-z0-9_-]+$/.test(body)) return null;
  const encoded = body.replace(/-/g, "+").replace(/_/g, "/");
  const padded = encoded + "=".repeat((4 - (encoded.length % 4)) % 4);
  let binary;
  try {
    binary = atob(padded);
  } catch {
    return null;
  }
  const bytes = Uint8Array.from(binary, (character) => character.charCodeAt(0));
  return bytes.length === SESSION_KEY_BYTES ? bytes : null;
}

function base64UrlNoPad(bytes) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/**
 * Token for one message, bound to its sequence, kind **and payload**. Derived
 * with WebCrypto HMAC-SHA256, which is the same construction the app verifies
 * against the published RFC 4231 vectors. `payload` is the canonical form from
 * `protocol.js`; leaving it out signs an empty payload, which only the tests do.
 */
export async function deriveToken(secret, sequence, kind, payload = "") {
  const key = await crypto.subtle.importKey(
    "raw",
    secret.slice(0, SESSION_KEY_BYTES),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const signature = await crypto.subtle.sign(
    "HMAC",
    key,
    new TextEncoder().encode(`${String(sequence)}:${String(kind)}:${String(payload)}`),
  );
  return base64UrlNoPad(new Uint8Array(signature));
}
