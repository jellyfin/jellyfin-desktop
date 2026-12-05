const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');

const helper = path.join(__dirname, '..', 'native', 'connectivityHelper.js');

function getCandidates(input) {
  const context = { window: {}, URL };
  vm.createContext(context);
  vm.runInContext(fs.readFileSync(helper, 'utf8'), context);
  const candidates = context.window.jmpGetServerCandidates(input);
  return JSON.parse(JSON.stringify(candidates));
}

test('adds Jellyfin HTTP and HTTPS default ports to a bare host', () => {
  assert.deepEqual(getCandidates('192.168.1.5'), [
    'http://192.168.1.5/',
    'http://192.168.1.5:8096/',
    'https://192.168.1.5:8920/',
  ]);
});

test('preserves the protocol and base path for HTTPS candidates', () => {
  assert.deepEqual(getCandidates('https://example.com/jellyfin'), [
    'https://example.com/jellyfin',
    'https://example.com:8920/jellyfin',
    'http://example.com:8096/jellyfin',
  ]);
});

test('uses an explicitly configured port as the only candidate', () => {
  assert.deepEqual(getCandidates('http://example.com:8096/jellyfin'), [
    'http://example.com:8096/jellyfin',
  ]);
  assert.deepEqual(getCandidates('https://example.com:443/jellyfin'), [
    'https://example.com/jellyfin',
  ]);
});

test('returns the normalized input when URL parsing fails', () => {
  assert.deepEqual(getCandidates('http://[invalid'), ['http://[invalid']);
});
