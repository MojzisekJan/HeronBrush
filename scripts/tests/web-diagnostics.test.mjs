import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

// Exercise the exact inline controls without a browser, a web server or real timers.
function runPage(script, globals) {
    const source = readFileSync(new URL(script, import.meta.url), 'utf8');
    const body = source.match(/<script type="module">\s*import [^\n]+\n([\s\S]*?)<\/script>/)[1];
    return runInNewContext('(async()=>{'+body+'})()', globals);
}

async function cache(first, second, archive = 0) {
    const result = {};
    let previous;
    for (const [index, bytes] of [[first, 600], [second, archive]]) {
        await runPage('serve_web_bundle_cache.py', {
            load_bundle: async () => Array(120),
            document: {querySelector: () => result},
            location: {reload() {}},
            performance: {getEntriesByType: () => [
                {name: '/startup-'+'a'.repeat(64)+'.bin', transferSize: bytes},
                {name: '/bundle/index.json', transferSize: index}
            ]},
            sessionStorage: {getItem: () => previous, setItem: (_, value) => previous = value}
        });
    }
    return result.textContent;
}

test('cache requires index transfers on both loads and a cached archive on reload', async () => {
    assert.match(await cache(600, 300), /^PASS/);
    assert.match(await cache(600, 300, 600), /^FAIL/);
    assert.match(await cache(600, 0), /^FAIL/);
    assert.match(await cache(0, 300), /^FAIL/);
});

async function probe() {
    let now = 0, tick, metrics = {prepareMs: 42}, busy = false, frame;
    const elements = {}, dataset = {};
    const window = {open: () => ({document: {querySelector: () => frame}})};
    await runPage('serve_web_editor_latency.py', {
        window, setInterval: fn => tick = fn, File: class {},
        performance: {now: () => now},
        document: {documentElement: {dataset}, querySelector: id => elements[id] ??= {}},
        fetch: async () => ({ok:true, arrayBuffer() {}}),
        bridge: {playtest_export_metrics: () => metrics, playtest_export_busy: () => busy,
                 open_playtest: () => window.open()}
    });
    return {
        click: name => elements['#bench-'+name].onclick(),
        export(inProgress = false) { metrics = {prepareMs: 17}; busy = inProgress; },
        ready() { frame = {contentDocument: {documentElement: {dataset: {heronPlaytestTiming:'{"updates":1}'}}}}; },
        advance(ms) {
            now += ms;
            tick();
            return JSON.parse(dataset.heronEditorBenchmark ?? 'null');
        }
    };
}

test('a missing or stuck export times out once and does not report previous metrics', async () => {
    for (const busy of [false, true]) {
        const p = await probe();
        p.click('arm');
        if (busy) p.export(true);
        assert.equal(p.advance(29999), null);
        const result = p.advance(2);
        assert.equal(result?.status, 'EXPORT_TIMEOUT');
        assert.equal(result.prepareMs, undefined);
        assert.deepEqual(p.advance(1000), result);
    }
});

test('viewer timeout, rearming, edit-only duration and successful completion', async () => {
    const p = await probe();
    p.click('play');
    p.export();
    assert.equal(p.advance(30001).status, 'VIEWER_TIMEOUT');
    p.click('edit');
    assert.equal(p.advance(1499), null);
    assert.equal(p.advance(1).status, 'EDITOR_ONLY');
    p.click('arm');
    p.export();
    p.ready();
    const result = p.advance(16);
    assert.equal(result.status, 'COMPLETE');
    assert.equal(result.prepareMs, 17);
});
