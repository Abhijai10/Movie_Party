// Message authentication: the only code allowed to touch a session key.

/** The pairing secret is 32 bytes; anything else cannot be a key. */
export function decodeSecret(text) {
  if (typeof text !== "string") return null;
  const trimmed = text.trim();
  if (trimmed.length !== 43 || !/^[A-Za-z0-9_-]+$/.test(trimmed)) return null;
  const binary = atob(trimmed.replace(/-/g, "+").replace(/_/g, "/") + "=");
  const bytes = Uint8Array.from(binary, (character) => character.charCodeAt(0));
  return bytes.length === 32 ? bytes : null;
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
    secret.slice(0, 32),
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
