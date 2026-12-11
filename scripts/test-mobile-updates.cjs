'use strict';

const assert = require('node:assert/strict');
const { createHash, generateKeyPairSync, verify } = require('node:crypto');
const { mkdtempSync, readFileSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { buildManifest } = require('./build-mobile-update.cjs');

test('release manifest uses the Android product, P-256 signature, and exact artifact hashes', t => {
  const dir = mkdtempSync(join(tmpdir(), 'thermo-updates-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const apk = Buffer.from('test apk');
  const html = Buffer.from([0x50, 0x4b, 0x03, 0x04, 1, 2]);
  const firmware = Buffer.alloc(36);
  firmware[0] = 0xe9;
  firmware.writeUInt16LE(5, 12);
  firmware.writeUInt32LE(0xabcd5432, 32);
  writeFileSync(join(dir, 'test.apk'), apk);
  writeFileSync(join(dir, 'page.zip'), html);
  writeFileSync(join(dir, 'device.bin'), firmware);

  const envelope = buildManifest({
    sequence: 1,
    expiresAt: new Date(Date.now() + 60_000).toISOString(),
    apk: { version: '1.1.7', revision: 8, minApk: 7, path: 'test.apk' },
    html: { version: '1.1.7', revision: 8, minApk: 7, path: 'page.zip' },
    firmware: { version: '1.1.6', revision: 0, minApk: 7, minFirmware: '1.1.5', path: 'device.bin' }
  }, dir, privateKey);
  const payload = Buffer.from(envelope.payload, 'base64');
  const manifest = JSON.parse(payload);

  assert.equal(manifest.product, 'thermocontrol-rev-i');
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.apk.sha256, createHash('sha256').update(apk).digest('hex'));
  assert.equal(manifest.html.sha256, createHash('sha256').update(html).digest('hex'));
  assert.equal(manifest.firmware.revision, 0);
  assert.equal(verify('sha256', payload, publicKey, Buffer.from(envelope.signature, 'base64')), true);
  assert.equal(verify('sha256', Buffer.concat([payload, Buffer.from('tampered')]), publicKey,
    Buffer.from(envelope.signature, 'base64')), false);
});

test('release manifest rejects malformed HTML archives and expired manifests', t => {
  const dir = mkdtempSync(join(tmpdir(), 'thermo-updates-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const { privateKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  writeFileSync(join(dir, 'page.zip'), readFileSync(join(__dirname, '..', 'mobile', 'android', 'build.gradle.kts')));
  const config = {
    sequence: 1,
    expiresAt: new Date(Date.now() + 60_000).toISOString(),
    html: { version: '1.1.7', revision: 8, minApk: 7, path: 'page.zip' }
  };

  assert.throws(() => buildManifest(config, dir, privateKey), /html: expected a ZIP archive/);
  assert.throws(() => buildManifest({
    ...config,
    sequence: 2,
    expiresAt: '2020-01-01T00:00:00Z',
    html: { ...config.html, path: 'page.zip' }
  }, dir, privateKey), /expired expiresAt/);
});
