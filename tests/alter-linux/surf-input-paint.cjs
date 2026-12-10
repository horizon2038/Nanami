/* Check the real fixture's marker contract, not browser rendering or latency.
 * Run: node tests/alter-linux/surf-input-paint.cjs */
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, 'surf-interactive.html'), 'utf8');
const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)];
assert.equal(scripts.length, 1);
const elements = new Map();
for (const id of ['marker', 'text', 'button']) {
    elements.set(id, {
        style: {},
        listeners: new Map(),
        addEventListener(event, callback) { this.listeners.set(event, callback); },
    });
}
const document = {
    title: '',
    getElementById(id) {
        assert.ok(elements.has(id), 'unexpected fixture element: ' + id);
        return elements.get(id);
    },
};
vm.runInNewContext(scripts[0][1], {
    document,
    location: { pathname: '/page' },
    devicePixelRatio: 1,
    scrollY: 0,
    addEventListener() {},
    requestAnimationFrame() {},
}, { filename: 'surf-interactive.html' });
const input = elements.get('text').listeners.get('input');
assert.equal(typeof input, 'function');
for (const value of ['', 'n', 'na', 'nan', 'nana', 'nanam', 'nanami', 'nanamix', '', 'NANAMI', 'nanami']) {
    input({ target: { value } });
    assert.equal(document.title, 'Nanami-Input-' + value);
    const actual = elements.get('marker').style.backgroundColor;
    if (value === 'nanami') {
        assert.equal(actual, '#3a9c57');
    } else {
        assert.notEqual(actual, '#3a9c57', 'earlier or edited input cannot acknowledge final paint');
    }
}
console.log('SURF-INPUT-PAINT-CONTRACT-PASS');
