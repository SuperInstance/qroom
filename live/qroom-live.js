/* qroom-live.js — the qroom L4 LAN tier: the one code path that can WRITE.
 *
 * This file is deliberately OUTSIDE the published tree. The public build
 * (tools/l4-tutorials/public-build.mjs) stages web/ and nothing else, and it
 * scans every code file it stages for a write-capable construct. This file
 * never enters that tree, so the public tier structurally cannot write.
 *
 * The tier rule:
 *   - PUBLIC (Pages) = REPLAY ONLY. Static files. No writable endpoint.
 *   - LAN             = LIVE. A qroomd on 127.0.0.1 (the --listen opt-in),
 *                       never a tunnel, never public.
 *
 * This page refuses any host but 127.0.0.1 or localhost: the daemon binds
 * the loopback only, and a tunneled or public endpoint is a DIFFERENT BUILD,
 * not a flag on this one.
 *
 * One code path: the browser (global QroomLive) and node (module.exports) run
 * the same functions, so the headless smoke (tools/l4-tutorials/live-smoke.mjs)
 * exercises the same requests the page's buttons make.
 */
(function (root, factory) {
  var mod = factory();
  if (typeof module !== 'undefined' && module.exports) { module.exports = mod; }
  else { root.QroomLive = mod; }
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  var VERSION = 'qroom-live.js/v1';
  var LOOPBACK = ['127.0.0.1', 'localhost', '[::1]', '::1'];

  function isLoopback(base) {
    var m = /^([a-zA-Z0-9_.-]+):\/\/([^/:]+)(?::(\d+))?/.exec(String(base || ''));
    if (!m) return false;
    return LOOPBACK.indexOf(m[2]) >= 0;
  }

  function normBase(base) {
    var b = String(base || '').replace(/\/+$/, '');
    if (!/^https?:\/\//.test(b)) b = 'http://' + b;
    return b;
  }

  async function http(url, opts) {
    if (typeof fetch !== 'function') throw new Error('no fetch in this context');
    var res = await fetch(url, opts);
    var text = await res.text();
    var body = null;
    try { body = JSON.parse(text); } catch (e) { body = { _raw: text }; }
    return { status: res.status, body: body };
  }

  /* Pair a session. The pairing code ROTATES after every successful pairing,
     so the caller reads the fresh code from the state dir each time. */
  async function pair(base, code, role, name) {
    var b = normBase(base);
    if (!isLoopback(b)) throw new Error('this tier binds 127.0.0.1 only');
    var r = await http(b + '/session', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code: code, role: role, name: name })
    });
    if (!r.body || !r.body.token) throw new Error('pairing failed: ' + JSON.stringify(r.body));
    return { token: r.body.token, session: r.body.session, status: r.status };
  }

  /* One kernel action. */
  async function rpc(base, token, action, args) {
    var b = normBase(base);
    if (!isLoopback(b)) throw new Error('this tier binds 127.0.0.1 only');
    var r = await http(b + '/rpc', {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: 'Bearer ' + token },
      body: JSON.stringify({ action: action, args: args === undefined ? null : args })
    });
    return { status: r.status, receipt: r.body };
  }

  /* The approvals waiting for the owner. */
  async function pending(base, token) {
    var r = await rpc(base, token, 'approval.list', null);
    if (!r.receipt || r.receipt.ok !== true) return { status: r.status, approvals: [], receipt: r.receipt };
    var list = (r.receipt.result && r.receipt.result.approvals) || [];
    return { status: r.status, approvals: list, receipt: r.receipt };
  }

  /* THE WRITE: the owner's grant or decline. One grant buys one call. */
  async function decide(base, token, id, approve) {
    var r = await rpc(base, token, 'approval.decide', { id: id, approve: approve === true });
    return { status: r.status, receipt: r.receipt };
  }

  function receiptCode(receipt) {
    if (!receipt) return null;
    if (receipt.ok === true) return null;
    if (receipt.code) return receipt.code;
    if (receipt.error && receipt.error.code) return receipt.error.code;
    return null;
  }

  return {
    VERSION: VERSION,
    isLoopback: isLoopback,
    normBase: normBase,
    pair: pair,
    rpc: rpc,
    pending: pending,
    decide: decide,
    receiptCode: receiptCode
  };
});
