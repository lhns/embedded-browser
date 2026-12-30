//! `ReadableStream` and its readers (net/readable.rs): the patterns Next.js and React's flight
//! client use, the spec's queueing rules and the caps.

use embedded_browser::ScriptHost;

use super::Page;

/// Runs `js` (an async body) in a page and returns what it logged.
fn go(js: &str) -> Vec<String> {
    let mut p = Page::open("<p>x</p><script>0</script>");
    p.run(&format!(
        "(async () => {{ {js} }})().catch(e => console.log('FAILED', e && e.name, e && e.message))"
    ));
    p.advance(50);
    p.info()
}

#[test]
fn a_start_enqueue_close_source_is_read_in_a_loop() {
    let got = go("const s = new ReadableStream({ start(c) {
             const enc = new TextEncoder();
             for (const t of ['a', 'bc']) if (c.desiredSize === null || c.desiredSize >= 0) c.enqueue(enc.encode(t));
             c.close();
           } });
         const r = s.getReader(), dec = new TextDecoder(), out = [];
         for (;;) { const { done, value } = await r.read(); if (done) break; out.push(dec.decode(value)); }
         console.log(out.join('|'), s instanceof ReadableStream, typeof r.read);");
    assert_eq!(got, ["a|bc true function"]);
}

#[test]
fn an_async_pull_source_wraps_another_reader() {
    let got = go("const inner = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } }).getReader();
         const s = new ReadableStream({ start(c) { c.enqueue(0); },
           async pull(c) { const r = await inner.read(); r.done ? c.close() : c.enqueue(r.value); } });
         const out = [], r = s.getReader();
         for (;;) { const x = await r.read(); if (x.done) break; out.push(x.value); }
         console.log(out.join());");
    assert_eq!(got, ["0,1,2"]);
}

#[test]
fn for_await_reads_and_an_early_break_cancels_the_source() {
    let got = go("let log = [];
         const mk = end => new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.enqueue('c'); if (end) c.close(); },
                                                cancel(r) { log.push('cancel:' + r); } }, { highWaterMark: 5 });
         const all = []; const s1 = mk(true); for await (const x of s1) all.push(x);
         console.log(all.join(), s1.locked);
         const s2 = mk(); for await (const x of s2) { all.push(x); break; }
         console.log(log.join(), s2.locked);
         const s3 = mk(); for await (const x of s3.values({ preventCancel: true })) break;
         console.log(log.length, s3.locked);
         console.log(typeof s3[Symbol.asyncIterator], s3[Symbol.asyncIterator] === s3.values);");
    assert_eq!(
        got,
        [
            "a,b,c false",
            "cancel:undefined false",
            "1 false",
            "function true"
        ]
    );
}

#[test]
fn cancel_passes_its_reason_and_closes() {
    let got = go("let seen;
         const s = new ReadableStream({ cancel(r) { seen = r; return new Promise(ok => setTimeout(ok, 1)); } });
         const r = s.getReader();
         const closed = r.closed.then(() => 'closed');
         const v = await r.cancel('why');
         console.log(seen, v, await closed, JSON.stringify(await r.read()));
         const t = new ReadableStream({ cancel(r) { seen = 't' + r; } });
         await t.cancel('x'); console.log(seen);
         const l = new ReadableStream(); l.getReader();
         try { await l.cancel() } catch (e) { console.log('locked', e.name) }");
    assert_eq!(
        got,
        [
            "why undefined closed {\"done\":true}",
            "tx",
            "locked TypeError"
        ]
    );
}

#[test]
fn desired_size_follows_the_strategy() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c; } }, { highWaterMark: 3 });
         const d = [c0.desiredSize]; c0.enqueue('a'); d.push(c0.desiredSize); c0.enqueue('b'); c0.enqueue('c'); d.push(c0.desiredSize);
         c0.enqueue('d'); d.push(c0.desiredSize);
         await s.getReader().read(); d.push(c0.desiredSize);
         console.log(d.join());
         let c1; new ReadableStream({ start(c) { c1 = c; } }, { highWaterMark: 10, size: x => x.length });
         c1.enqueue('abcd'); console.log(c1.desiredSize);
         let c2; new ReadableStream({ start(c) { c2 = c; } });
         console.log(c2.desiredSize); c2.close(); console.log(c2.desiredSize);
         let c3; const s3 = new ReadableStream({ start(c) { c3 = c; } }); c3.error(1); console.log(c3.desiredSize);
         let c4; new ReadableStream({ start(c) { c4 = c; } }, { highWaterMark: 0 }); console.log(c4.desiredSize);");
    assert_eq!(got, ["3,2,0,-1,0", "6", "1", "0", "null", "0"]);
}

#[test]
fn enqueue_or_close_after_close_is_a_type_error() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c; c.enqueue(1); c.close(); } });
         for (const f of [() => c0.enqueue(2), () => c0.close()]) try { f() } catch (e) { console.log(e.name) }
         const r = s.getReader();
         console.log(JSON.stringify(await r.read()), JSON.stringify(await r.read()));");
    assert_eq!(
        got,
        [
            "TypeError",
            "TypeError",
            "{\"value\":1,\"done\":false} {\"done\":true}"
        ]
    );
}

#[test]
fn an_errored_stream_rejects_reads_and_the_closed_promise() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c; } });
         const r = s.getReader();
         const pending = r.read().catch(e => 'pending:' + e);
         const closed = r.closed.catch(e => 'closed:' + e);
         c0.error('boom');
         console.log(await pending, await closed);
         console.log(await r.read().catch(e => 'read:' + e));
         c0.error('again'); // no effect
         try { c0.enqueue(1) } catch (e) { console.log(e.name) }
         const t = new ReadableStream({ start() { throw new RangeError('start threw') } });");
    // A throwing start rejects the constructor.
    assert_eq!(got[0], "pending:boom closed:boom");
    assert_eq!(got[1], "read:boom");
    assert_eq!(got[2], "TypeError");
    assert_eq!(got[3], "FAILED RangeError start threw");
}

#[test]
fn a_start_that_returns_a_rejected_promise_errors_the_stream() {
    let got = go(
        "const s = new ReadableStream({ start() { return Promise.reject(new Error('nope')) } });
         console.log(await s.getReader().read().catch(e => e.message));
         const p = new ReadableStream({ pull() { throw new Error('pull failed') } });
         console.log(await p.getReader().read().catch(e => e.message));
         const q = new ReadableStream({ async pull() { throw new Error('async pull failed') } });
         console.log(await q.getReader().read().catch(e => e.message));",
    );
    assert_eq!(got, ["nope", "pull failed", "async pull failed"]);
}

#[test]
fn pull_waits_for_start_and_is_never_reentrant() {
    let got = go(
        "let live = 0, max = 0, calls = 0, started = false, early = false;
         const s = new ReadableStream({
           start(c) { return new Promise(ok => setTimeout(() => { started = true; ok(); }, 3)); },
           async pull(c) {
             if (!started) early = true;
             calls++; live++; max = Math.max(max, live);
             c.enqueue(calls); c.enqueue(-calls);          // each enqueue asks for another pull
             await new Promise(ok => setTimeout(ok, 1));
             live--;
             if (calls >= 4) c.close();
           } }, { highWaterMark: 10 });
         const r = s.getReader(); let n = 0;
         for (;;) { const x = await r.read(); if (x.done) break; n++; }
         console.log(early, max, calls, n);",
    );
    assert_eq!(got, ["false 1 4 8"]);
}

#[test]
fn a_stream_has_one_reader_at_a_time() {
    let got = go("const s = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); } });
         console.log(s.locked);
         const r1 = s.getReader(); console.log(s.locked);
         try { s.getReader() } catch (e) { console.log(e.name) }
         console.log((await r1.read()).value);
         r1.releaseLock();
         console.log(s.locked, await r1.read().catch(e => e.name), await r1.closed.catch(e => e.name));
         const r2 = s.getReader();
         console.log((await r2.read()).value);
         r1.releaseLock(); // an old reader's release does nothing
         console.log(s.locked);
         const t = new ReadableStream(), r3 = t.getReader();
         const pending = r3.read().catch(e => 'rejected:' + e.name), closed = r3.closed.catch(e => 'closed:' + e.name);
         r3.releaseLock();
         console.log(await pending, await closed, t.locked);");
    assert_eq!(
        got,
        [
            "false",
            "true",
            "TypeError",
            "1",
            "false TypeError TypeError",
            "2",
            "true",
            "rejected:TypeError closed:TypeError false"
        ]
    );
}

#[test]
fn a_byob_reader_is_refused_and_bytes_streams_are_accepted() {
    let got = go("const s = new ReadableStream({ type: 'bytes', start(c) { d = c; } });
         var d;
         try { s.getReader({ mode: 'byob' }) } catch (e) { console.log(e.name) }
         const r = (() => { try { return s.getReader({ mode: 'byob' }) } catch (e) { return s.getReader() } })();
         d.enqueue(new Uint8Array([1, 2, 3]));
         console.log((await r.read()).value.length, d.byobRequest, typeof ReadableStreamDefaultController);
         try { new ReadableStream({ type: 'other' }) } catch (e) { console.log(e.name) }
         try { new ReadableStream({}).getReader({ mode: 'x' }) } catch (e) { console.log(e.name) }
         try { new ReadableStream({}, { highWaterMark: -1 }) } catch (e) { console.log(e.name) }
         try { new ReadableStream(5) } catch (e) { console.log(e.name) }
         console.log(typeof new ReadableStream().tee, typeof new ReadableStream().pipeTo, typeof new ReadableStream().pipeThrough);");
    assert_eq!(
        got,
        [
            "TypeError",
            "3 null function",
            "RangeError",
            "TypeError",
            "RangeError",
            "TypeError",
            "undefined undefined undefined"
        ]
    );
}

#[test]
fn a_read_before_an_enqueue_waits_for_it() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c; } });
         const r = s.getReader();
         const a = r.read(), b = r.read();
         c0.enqueue('x'); c0.enqueue('y'); c0.enqueue('z'); c0.close();
         console.log(JSON.stringify([await a, await b, await r.read(), await r.read()]));
         console.log(Object.keys(await r.read()).join());");
    assert_eq!(
        got,
        [
            "[{\"value\":\"x\",\"done\":false},{\"value\":\"y\",\"done\":false},{\"value\":\"z\",\"done\":false},{\"done\":true}]",
            "value,done"
        ]
    );
}

#[test]
fn the_queue_and_the_pending_reads_are_capped() {
    let got = go("let c0, err;
         const s = new ReadableStream({ start(c) { c0 = c; } }, { highWaterMark: 1e9 });
         let n = 0;
         try { for (; n < 5000; n++) c0.enqueue(n) } catch (e) { err = e.name }
         console.log(n, err, c0.desiredSize);
         console.log(await s.getReader().read().catch(e => e.name));
         const t = new ReadableStream();
         const r = t.getReader(); let rejected = 0, names = new Set();
         for (let i = 0; i < 1100; i++) r.read().catch(e => { rejected++; names.add(e.name) });
         await 0; await 0;
         console.log(rejected, [...names].join());");
    assert_eq!(got, ["4096 RangeError null", "RangeError", "76 TypeError"]);
}

#[test]
fn waiting_readers_and_pulls_do_not_leak_the_stream() {
    // The page ends with reads and a pull that never settle; the runtime's teardown asserts that
    // no object is left over.
    let got = go("const inner = new ReadableStream().getReader();
         const s = new ReadableStream({ async pull(c) { await inner.read(); c.enqueue(1); } });
         const r = s.getReader(); r.read(); r.read();
         const t = new ReadableStream(); const it = t.values(); it.next(); it.next();
         const u = new ReadableStream({ pull() { return u.hang = new Promise(() => {}); } }); globalThis.u = u;
         u.getReader().read();
         console.log('waiting');");
    assert_eq!(got, ["waiting"]);
}

#[test]
fn a_page_that_patches_the_built_ins_still_reads_a_stream() {
    // Array.prototype.shift/push, Promise.prototype.then and Function.prototype.bind are the
    // page's to replace; the stream machinery runs on what the host captured at install.
    let mut p = Page::open("<p>x</p><script>0</script>");
    p.run(
        "(async () => {
           const boom = () => { throw new Error('patched') };
           const saved = ['shift', 'push'].map(k => [Array.prototype, k, Array.prototype[k]])
             .concat([[Promise.prototype, 'then', Promise.prototype.then], [Function.prototype, 'bind', Function.prototype.bind]]);
           for (const [o, k] of saved) o[k] = boom;
           const out = [], add = v => { out[out.length] = v };
           try {
             const s = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close() } }, { highWaterMark: 5 });
             const r = s.getReader();
             for (;;) { const x = await r.read(); if (x.done) break; add(x.value) }
             let c1;
             const w = new ReadableStream({ start(c) { c1 = c } }).getReader();
             const p1 = w.read(), p2 = w.read(); c1.enqueue(1); c1.enqueue(2);
             add((await p1).value); add((await p2).value);
             for await (const v of new ReadableStream({ async pull(c) { c.enqueue('p'); c.close() } })) add(v);
             const e = new ReadableStream({ start(c) { c.error(new Error('e')) } }).getReader();
             try { await e.read() } catch (x) { add(x.message) }
             const t = new ReadableStream({ cancel() { return 'c' } });
             await t.cancel('x');
           } catch (e) { add('FAILED ' + e.message) }
           finally { for (const [o, k, f] of saved) o[k] = f }
           console.log(out.join());
         })()",
    );
    p.advance(50);
    assert_eq!(p.info(), ["a,b,1,2,p,e"], "{:?}", p.lines());
}

#[test]
fn four_thousand_chunks_are_read_in_order() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c } }, { highWaterMark: 1e9 });
         for (let i = 0; i < 4000; i++) c0.enqueue(i);
         c0.close();
         const r = s.getReader(); let n = 0, ok = true;
         for (;;) { const x = await r.read(); if (x.done) break; if (x.value !== n++) ok = false }
         console.log(n, ok);");
    assert_eq!(got, ["4000 true"]);
}

#[test]
fn a_pull_that_throws_errors_the_stream_and_leaves_no_pull_running() {
    let got = go("const getter = new ReadableStream({ get pull() { throw new Error('getter') } });
         const r = getter.getReader();
         let sync = 'no throw';
         let p; try { p = r.read() } catch (e) { sync = 'threw ' + e.message }
         console.log(sync, await p.catch(e => e.message), await r.closed.catch(e => e.message));
         const enq = new ReadableStream({ start(c) { c.enqueue(1) }, get pull() { throw new Error('enq') } }, { highWaterMark: 2 });
         await 0; await 0;
         console.log(await enq.getReader().read().catch(e => e.message));
         let n = 0;
         const again = new ReadableStream({ pull() { if (n++ === 0) throw new Error('first') } });
         console.log(await again.getReader().read().catch(e => e.message), n);");
    assert_eq!(got, ["no throw getter getter", "enq", "first 1"]);
}

#[test]
fn cancel_on_a_locked_or_invalid_stream_rejects_and_never_throws() {
    let got = go("const out = [];
         const settle = async f => { let p; try { p = f() } catch (e) { return 'threw ' + e.name } return p.then(() => 'ok', e => e.name) };
         const locked = new ReadableStream(); const r = locked.getReader();
         out.push(await settle(() => locked.cancel()));
         out.push(await settle(() => ReadableStream.prototype.cancel.call({})));
         const rr = ReadableStreamDefaultReader.prototype.cancel;
         out.push(await settle(() => rr.call({})));
         r.releaseLock();
         out.push(await settle(() => r.cancel()));
         out.push(await settle(() => new ReadableStream({ get cancel() { throw new TypeError('getter') } }).cancel()));
         console.log(out.join());");
    assert_eq!(got, ["TypeError,TypeError,TypeError,TypeError,TypeError"]);
}

#[test]
fn closed_keeps_its_promise_after_release_only_while_readable() {
    let got = go("let c0;
         const s = new ReadableStream({ start(c) { c0 = c } });
         const r = s.getReader(); const p = r.closed;
         const seen = p.then(() => 'resolved', e => e.name);
         r.releaseLock();
         console.log(r.closed === p, await seen);
         const done = new ReadableStream({ start(c) { c.close() } });
         const r2 = done.getReader(); const p2 = r2.closed;
         r2.releaseLock();
         console.log(r2.closed === p2, await r2.closed.then(() => 'resolved', e => e.name));");
    assert_eq!(got, ["true TypeError", "false TypeError"]);
}

#[test]
fn the_caps_say_what_happened() {
    let got = go("let c0;
         new ReadableStream({ start(c) { c0 = c } }, { highWaterMark: 1e9 });
         const s = new ReadableStream({ start(c) { c0 = c } }, { highWaterMark: 1e9 });
         let err; try { for (let n = 0; n < 5000; n++) c0.enqueue(n) } catch (e) { err = e.message }
         console.log(err);
         const r = new ReadableStream().getReader(); let msg;
         for (let i = 0; i < 1100; i++) r.read().catch(e => { msg = e.message });
         await 0; await 0;
         console.log(msg);");
    assert_eq!(
        got,
        [
            "ReadableStream: more than 4096 chunks queued without being read (host limit)",
            "ReadableStream: more than 1024 reads waiting (host limit)"
        ]
    );
}

#[test]
fn the_rust_state_of_streams_is_charged_to_the_meter() {
    // A stream, a reader and an iterator each cost 2 x size_of their Rust box on the meter, and
    // give it back when collected.
    use super::super::net::readable::{IT_BYTES, RD_BYTES, RS_BYTES, charged_now};
    let mut p = Page::open("<p>x</p><script>globalThis.keep = []</script>");
    let meter = p.b.host().meter().unwrap();
    let used = |p: &mut Page| {
        p.b.host_mut().memory_report();
        meter.used()
    };
    let make = "for (let i = 0; i < 500; i++) keep.push(new ReadableStream(), new ReadableStream().getReader(), new ReadableStream().values())";
    p.run(&format!("{make}; keep.length = 0"));
    let (base, boxes) = (used(&mut p), charged_now());
    p.run(make);
    let held = used(&mut p) - base;
    let charged = charged_now() - boxes;
    // Per round: three streams, two readers (one the iterator's) and an iterator.
    assert_eq!(charged, 500 * (3 * RS_BYTES + 2 * RD_BYTES + IT_BYTES));
    assert!(held >= charged, "{held} < {charged}");
    p.run("keep.length = 0");
    let after = used(&mut p);
    assert_eq!(charged_now(), boxes);
    // Some engine-side caches grow a little with the first use; the 500 rounds are gone.
    assert!(after <= base + 4096, "{base} -> {after}");
}
