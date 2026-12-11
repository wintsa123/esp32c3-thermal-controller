#!/usr/bin/env node
'use strict';

const { createHash, createPrivateKey, createPublicKey, sign } = require('node:crypto');
const { readFileSync, statSync, writeFileSync } = require('node:fs');
const { basename, dirname, join } = require('node:path');

const kinds = ['apk', 'html', 'firmware'];
const limits = { apk: 64 * 1024 * 1024, html: 16 * 1024 * 1024, firmware: 1966080 };
const extensions = { apk: '.apk', html: '.zip', firmware: '.bin' };
const versionPart = '(0|[1-9][0-9]{0,8})';
const firmwareVersion = new RegExp(`^${versionPart}\\.${versionPart}\\.${versionPart}$`);

function requireValid(condition, message) {
  if (!condition) throw new Error(message);
}

function newerFirmware(version, minimum) {
  const a = typeof version === 'string' && firmwareVersion.exec(version);
  const b = typeof minimum === 'string' && firmwareVersion.exec(minimum);
  if (!a || !b) return false;
  for (let i = 1; i <= 3; i++) {
    const delta = Number(a[i]) - Number(b[i]);
    if (delta) return delta > 0;
  }
  return false;
}

function positiveInt(value) {
  return Number.isInteger(value) && value > 0 && value <= 2147483647;
}

function artifactFrom(kind, entry, releaseDir) {
  const { version, revision, minApk, minFirmware, path } = entry;
  requireValid(typeof version === 'string' && /^[A-Za-z0-9._+-]{1,40}$/.test(version), `${kind}: invalid version`);
  requireValid(positiveInt(minApk), `${kind}: invalid minApk`);
  requireValid(typeof path === 'string' && /^[A-Za-z0-9._-]{1,128}$/.test(path) &&
    basename(path) === path && path.endsWith(extensions[kind]), `${kind}: invalid filename`);
  if (kind === 'firmware') {
    requireValid(revision === 0 && newerFirmware(version, minFirmware), 'firmware: invalid revision or version range');
  } else requireValid(positiveInt(revision), `${kind}: invalid revision`);
  const file = join(releaseDir, path);
  const { size } = statSync(file);
  requireValid(size > 0 && size <= limits[kind], `${kind}: invalid file size`);
  const bytes = readFileSync(file);
  requireValid(bytes.length === size, `${kind}: file changed while signing`);
  if (kind === 'html') {
    requireValid(bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b &&
      bytes[2] === 0x03 && bytes[3] === 0x04, 'html: expected a ZIP archive');
  }
  if (kind === 'firmware') {
    requireValid(bytes.length >= 36 && bytes[0] === 0xe9 && bytes.readUInt16LE(12) === 5 &&
      bytes.readUInt32LE(32) === 0xabcd5432, 'firmware: expected ESP32-C3 OTA application image');
  }
  return { version, revision, minApk, path, size, sha256: createHash('sha256').update(bytes).digest('hex'),
    ...(kind === 'firmware' ? { minFirmware } : {}) };
}

function buildManifest(config, releaseDir, key) {
  const { sequence, expiresAt } = config;
  requireValid(Number.isSafeInteger(sequence) && sequence > 0, 'invalid sequence');
  requireValid(typeof expiresAt === 'string' && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{3})?Z$/.test(expiresAt) &&
    Date.parse(expiresAt) > Date.now(), 'invalid or expired expiresAt (use UTC ISO 8601)');
  requireValid(key.type === 'private' && key.asymmetricKeyType === 'ec' &&
    key.asymmetricKeyDetails?.namedCurve === 'prime256v1', 'expected a P-256 EC private key');
  const manifest = { schemaVersion: 1, product: 'thermocontrol-rev-i', sequence, expiresAt };
  for (const kind of kinds) {
    if (Object.hasOwn(config, kind)) manifest[kind] = artifactFrom(kind, config[kind], releaseDir);
  }
  requireValid(new Set(kinds.flatMap(kind => manifest[kind]?.path || [])).size ===
    kinds.filter(kind => manifest[kind]).length, 'artifact filenames must be unique');
  const payload = Buffer.from(JSON.stringify(manifest), 'utf8');
  const signature = sign('sha256', payload, { key, dsaEncoding: 'der' });
  return { payload: payload.toString('base64'), signature: signature.toString('base64') };
}

if (require.main === module) {
  try {
    const [configPath, keyPath, ...extra] = process.argv.slice(2);
    requireValid(configPath && keyPath && extra.length === 0,
      'usage: node scripts/build-mobile-update.cjs <release-dir>/release.json <private-key.pem>');
    const config = JSON.parse(readFileSync(configPath, 'utf8'));
    const key = createPrivateKey({ key: readFileSync(keyPath), passphrase: process.env.UPDATE_KEY_PASSPHRASE });
    const dir = dirname(configPath);
    const manifest = buildManifest(config, dir, key);
    writeFileSync(join(dir, 'manifest.json'), `${JSON.stringify(manifest)}\n`, { flag: 'wx' });
    process.stdout.write(`updatePublicKey=${createPublicKey(key).export({ type: 'spki', format: 'der' }).toString('base64')}\n`);
  } catch (error) {
    process.stderr.write(`Update publication failed: ${error.message}\n`);
    process.exitCode = 1;
  }
}

module.exports = { buildManifest };
