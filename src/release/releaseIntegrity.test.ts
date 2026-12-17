/* eslint-disable @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-unsafe-member-access */
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const script = join(process.cwd(), "scripts", "release", "manifest.mjs");
const committedKey = join(process.cwd(), "docs", "release-public-key.json");
const expectedFingerprint = "f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9";

const dirs: string[] = [];

function tempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "mp-m29b-integrity-"));
  dirs.push(dir);
  return dir;
}

function runCli(args: string[]) {
  return spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
}

function canonical(value: unknown): Buffer {
  const sort = (item: unknown): unknown => {
    if (Array.isArray(item)) return item.map(sort);
    if (item && typeof item === "object") {
      return Object.fromEntries(
        Object.keys(item as Record<string, unknown>)
          .sort()
          .map((key) => [key, sort((item as Record<string, unknown>)[key])]),
      );
    }
    return item;
  };
  return Buffer.from(`${JSON.stringify(sort(value), null, 2)}\n`, "utf8");
}

function writeSignedManifest(
  dir: string,
  manifest: unknown,
  privateKeyPath: string,
): { manifestPath: string; signaturePath: string } {
  mkdirSync(dir, { recursive: true });
  const manifestPath = join(dir, "release-manifest.json");
  const signaturePath = join(dir, "release-manifest.sig");
  const bytes = Buffer.isBuffer(manifest) ? manifest : canonical(manifest);
  const key = crypto.createPrivateKey(readFileSync(privateKeyPath, "utf8"));
  writeFileSync(manifestPath, bytes);
  writeFileSync(signaturePath, `${crypto.sign(null, bytes, key).toString("base64")}\n`);
  return { manifestPath, signaturePath };
}

function setupSignedCandidate() {
  const dir = tempDir();
  const keys = join(dir, "keys");
  const keygen = runCli(["keygen", "--out", keys, "--public-json", join(keys, "public.json")]);
  expect(keygen.status, keygen.stderr).toBe(0);
  const assets = join(dir, "assets");
  mkdirSync(assets, { recursive: true });
  const artifact = join(assets, "Movie-Party-v0.9.9-test-macos-aarch64.app.zip");
  writeFileSync(artifact, crypto.randomBytes(64 * 1024));
  const created = runCli([
    "create",
    "--version",
    "0.9.9",
    "--artifact",
    `macos-aarch64:${artifact}`,
    "--out",
    assets,
    "--key",
    join(keys, "release-signing-key.pem"),
    "--released-at",
    "2026-12-17T00:00:00.000Z",
  ]);
  expect(created.status, created.stderr).toBe(0);
  return {
    dir,
    keys,
    assets,
    artifact,
    manifestPath: join(assets, "release-manifest.json"),
    signaturePath: join(assets, "release-manifest.sig"),
    publicKeyJson: join(keys, "public.json"),
    publicKeyPem: join(keys, "release-public-key.pem"),
    privateKey: join(keys, "release-signing-key.pem"),
  };
}

function verifyArgs(candidate: ReturnType<typeof setupSignedCandidate>) {
  return [
    "verify",
    "--manifest",
    candidate.manifestPath,
    "--signature",
    candidate.signaturePath,
    "--public-key",
    candidate.publicKeyJson,
    "--assets",
    candidate.assets,
  ];
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("release manifest integrity", () => {
  it("tracks the intended public signing key and its recorded fingerprint", () => {
    const result = runCli(["fingerprint", "--public-key", committedKey]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout.trim()).toBe(expectedFingerprint);
    const doc = JSON.parse(readFileSync(committedKey, "utf8"));
    expect(doc.format).toBe("spki-pem");
    expect(doc.algorithm).toBe("ed25519");
    expect(doc.public_key).toMatch(/^-----BEGIN PUBLIC KEY-----/);
    expect(doc.public_key).not.toMatch(/PRIVATE KEY/);
    expect(doc.fingerprint_sha256).toBe(expectedFingerprint);
  });

  it("creates and verifies a signed manifest and streaming artifact digest", () => {
    const candidate = setupSignedCandidate();
    const result = runCli(verifyArgs(candidate));
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toContain("verified Movie Party 0.9.9");
  });

  it("rejects a tampered manifest", () => {
    const candidate = setupSignedCandidate();
    const original = readFileSync(candidate.manifestPath, "utf8");
    writeFileSync(candidate.manifestPath, original.replace("0.9.9", "9.9.9"));
    const result = runCli(verifyArgs(candidate));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("signature does not match");
  });

  it("rejects a substituted artifact of the same size", () => {
    const candidate = setupSignedCandidate();
    const bytes = readFileSync(candidate.artifact);
    bytes[0] = (bytes[0] ?? 0) ^ 0xff;
    writeFileSync(candidate.artifact, bytes);
    const result = runCli(verifyArgs(candidate));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("sha256");
  });

  it("rejects a manifest signed by an unexpected signing key", () => {
    const first = setupSignedCandidate();
    const secondKeys = join(tempDir(), "other-keys");
    expect(runCli(["keygen", "--out", secondKeys]).status).toBe(0);
    const otherOut = join(tempDir(), "other-out");
    const otherCreated = runCli([
      "create",
      "--version",
      "0.9.9",
      "--artifact",
      `macos-aarch64:${first.artifact}`,
      "--out",
      otherOut,
      "--key",
      join(secondKeys, "release-signing-key.pem"),
    ]);
    expect(otherCreated.status, otherCreated.stderr).toBe(0);
    const result = runCli([
      "verify",
      "--manifest",
      join(otherOut, "release-manifest.json"),
      "--signature",
      join(otherOut, "release-manifest.sig"),
      "--public-key",
      first.publicKeyJson,
      "--assets",
      first.assets,
    ]);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("signature does not match");
  });

  it("rejects a manifest whose declared key fingerprint disagrees with the verifying key", () => {
    const candidate = setupSignedCandidate();
    const secondKeys = join(tempDir(), "second-keys");
    expect(runCli(["keygen", "--out", secondKeys]).status).toBe(0);
    const firstFingerprint = runCli(["fingerprint", "--public-key", candidate.publicKeyPem]);
    const manifest = JSON.parse(readFileSync(candidate.manifestPath, "utf8"));
    manifest.signing.public_key_sha256 = firstFingerprint.stdout.trim();
    const signed = writeSignedManifest(candidate.dir, manifest, join(secondKeys, "release-signing-key.pem"));
    const result = runCli([
      "verify",
      "--manifest",
      signed.manifestPath,
      "--signature",
      signed.signaturePath,
      "--public-key",
      join(secondKeys, "release-public-key.pem"),
      "--assets",
      candidate.assets,
    ]);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("was signed for key");
  });

  it("rejects malformed release metadata even when signed", () => {
    const candidate = setupSignedCandidate();
    const base = JSON.parse(readFileSync(candidate.manifestPath, "utf8"));
    const cases: Array<{ label: string; mutate: (m: any) => void; message: string }> = [
      {
        label: "wrong schema",
        mutate: (m) => {
          m.schema = 2;
        },
        message: "unsupported manifest schema",
      },
      {
        label: "path traversal artifact name",
        mutate: (m) => {
          m.artifacts[0].name = "../escape.zip";
        },
        message: "malformed artifact name",
      },
      {
        label: "malformed digest",
        mutate: (m) => {
          m.artifacts[0].sha256 = "not-a-digest";
        },
        message: "malformed sha256",
      },
      {
        label: "missing artifacts",
        mutate: (m) => {
          m.artifacts = [];
        },
        message: "at least one artifact",
      },
      {
        label: "bad timestamp",
        mutate: (m) => {
          m.released_at = "yesterday";
        },
        message: "ISO-8601",
      },
    ];
    for (const testCase of cases) {
      const manifest = structuredClone(base);
      testCase.mutate(manifest);
      const signed = writeSignedManifest(
        join(tempDir(), testCase.label.replace(/\W+/g, "-")),
        manifest,
        candidate.privateKey,
      );
      writeFileSync(signed.manifestPath, canonical(manifest));
      writeFileSync(
        signed.signaturePath,
        `${crypto
          .sign(null, canonical(manifest), crypto.createPrivateKey(readFileSync(candidate.privateKey, "utf8")))
          .toString("base64")}\n`,
      );
      const result = runCli([
        "verify",
        "--manifest",
        signed.manifestPath,
        "--signature",
        signed.signaturePath,
        "--public-key",
        candidate.publicKeyJson,
        "--assets",
        candidate.assets,
      ]);
      expect(result.status, testCase.label).toBe(1);
      expect(result.stderr, testCase.label).toContain(testCase.message);
    }
  });

  it("rejects malformed JSON and malformed signature files", () => {
    const candidate = setupSignedCandidate();
    const badJsonDir = tempDir();
    const signed = writeSignedManifest(badJsonDir, Buffer.from("{not-json"), candidate.privateKey);
    const badJson = runCli([
      "verify",
      "--manifest",
      signed.manifestPath,
      "--signature",
      signed.signaturePath,
      "--public-key",
      candidate.publicKeyJson,
      "--assets",
      candidate.assets,
    ]);
    expect(badJson.status).toBe(1);
    expect(badJson.stderr).toContain("not valid JSON");

    writeFileSync(candidate.signaturePath, "not base64 !!!\n");
    const badSignature = runCli(verifyArgs(candidate));
    expect(badSignature.status).toBe(1);
    expect(badSignature.stderr).toContain("not valid base64");
  });

  it("rejects private key material disguised as a public key", () => {
    const candidate = setupSignedCandidate();
    const result = runCli(["fingerprint", "--public-key", candidate.privateKey]);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("private key material");

    const jsonPath = join(candidate.dir, "bad-public.json");
    writeFileSync(
      jsonPath,
      JSON.stringify({
        format: "spki-pem",
        algorithm: "ed25519",
        public_key: readFileSync(candidate.privateKey, "utf8"),
        fingerprint_sha256: expectedFingerprint,
      }),
    );
    const jsonResult = runCli(["fingerprint", "--public-key", jsonPath]);
    expect(jsonResult.status).toBe(1);
    expect(jsonResult.stderr).toMatch(/private key material|not an SPKI public key/);
  });

  it("rejects a public-key JSON whose fingerprint disagrees with its key", () => {
    const candidate = setupSignedCandidate();
    const doc = JSON.parse(readFileSync(candidate.publicKeyJson, "utf8"));
    doc.fingerprint_sha256 = "0".repeat(64);
    const badPath = join(candidate.dir, "mismatch.json");
    writeFileSync(badPath, JSON.stringify(doc));
    const result = runCli(["fingerprint", "--public-key", badPath]);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("fingerprint mismatch");
  });
});
