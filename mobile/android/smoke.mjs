// Run with the fixture listening, the APK installed and ANDROID_SERIAL set to a test emulator.
import { execFileSync } from 'node:child_process';
import { setTimeout as wait } from 'node:timers/promises';
import assert from 'node:assert/strict';

const adb = (...args) => execFileSync('adb', args, { encoding: 'utf8', timeout: 30000 });
const shell = (...args) => adb('shell', ...args);
const input = (...args) => shell('input', ...args);
const back = () => input('keyevent', 'BACK');
const endpoint = 'ws://127.0.0.1:17677/ws';
assert.equal(shell('getprop', 'ro.kernel.qemu').trim(), '1', 'Use a test emulator');

async function screen() {
    await wait(350);
    const xml = shell('uiautomator dump /sdcard/hexu-ui.xml >/dev/null && cat /sdcard/hexu-ui.xml');
    assert(xml.includes('package="ai.hexu.mobile"'), 'hexu must be visible');
    return [...xml.matchAll(/<node [^>]+>/g)].map(([tag]) =>
        Object.fromEntries([...tag.matchAll(/([\w-]+)="([^"]*)"/g)].map(([, k, v]) => [k, v])));
}

async function find(label) {
    for (let i = 0; i < 3; ++i) {
        const node = (await screen()).find(n => typeof label === 'string'
            ? n.text === label || n['content-desc'] === label : label(n));
        if (node) return node;
    }
    throw Error('Missing ' + label);
}

async function tap(label) {
    const node = await find(label);
    const [x, y, r, b] = node.bounds.match(/\d+/g).map(Number);
    input('tap', String((x + r) >> 1), String((y + b) >> 1));
    console.log('Tapped', typeof label === 'string' ? label : node.class);
}

async function type(label, text) {
    await tap(label);
    await wait(450);
    input('keycombination', 'KEYCODE_CTRL_LEFT', 'KEYCODE_A');
    await wait(300);
    input('keyevent', 'KEYCODE_DEL');
    await wait(200);
    input('text', text);
    await wait(250);
    back();
}

adb('reverse', 'tcp:17677', 'tcp:17677');
try {
    shell('am', 'start', '-S', '-W', '-n', 'ai.hexu.mobile/.MainActivity');
    const address = n => n.class === 'android.widget.EditText' && n.password === 'false';
    await type(address, 'invalid');
    await tap('Connect');
    await find('Enter a WebSocket URL or a valid pairing link');
    await type(address, endpoint);
    await type(n => n.class === 'android.widget.EditText' && n.password === 'true', 'wait');
    await tap('Connect');
    await tap('Cancel');
    await type(n => n.class === 'android.widget.EditText' && n.password === 'true', 'bad');
    await tap('Connect');
    await find(n => n.text && n.text.includes('Invalid password'));
    await tap('Connect');
    await find('Mobile test');
    const search = n => n['resource-id'] === 'android:id/search_src_text';
    await type(search, 'absent');
    await find('No matching agents');
    await type(search, 'hexu-ui');
    await find('Mobile test');
    await tap('Clear query');
    await tap('Mobile test');
    await find('Ready for a message.');
    await type('Message', 'reject');
    await tap('Send');
    await find('Message rejected');
    await tap('‹ Agents');
    await tap('Mobile test');
    await type('reject', 'Hello');
    await tap('Send');
    await find('You');
    await find('Hello');
    back();
    await tap('Disconnect');
    await find('Connect');
    console.log('Android smoke test passed');
} finally {
    adb('reverse', '--remove', 'tcp:17677');
}
