/* qroom-tutorials.js — the qroom L4 visual tutorials: the model layer.
 *
 * Zero dependency. One code path for the browser (global QroomTutorials) and
 * for node (module.exports), like web/qroom-chain.js and web/sim/qroom-sim.js.
 *
 * WHAT THIS FILE IS:
 *   a) the seven lessons (QB9 §2.5), as STRUCTURED DATA — every step carries
 *      the assertions it makes, so the narration is machine-checked against
 *      the recorded fixtures instead of being prose nobody can test;
 *   b) the evaluator that walks the claims against the walked chain and the
 *      walked observation tape;
 *   c) the T5 tamper: a byte flipped in a SANDBOX COPY of the recorded log.
 *      The recorded file is never written; the copy is a different array.
 *
 * WHERE EVERY NUMBER COMES FROM:
 *   - a log event    : the walked room log (web/qroom-chain.js)
 *   - a tape frame   : the walked observation tape
 *   - a refusal code : a recorded receipt (a refusal leaves no event)
 *   - a digest       : sha256 of the bundle's bytes, against the manifest
 *   - a tool list    : the recorded MCP tools/list response
 * Nothing is smoothed, interpolated or invented.
 */
(function (root, factory) {
  var isNode = (typeof module !== 'undefined' && module.exports);
  var mod = factory(
    isNode ? require('../qroom-chain.js') : root.QroomChain,
    isNode ? require('./qroom-sim.js') : root.QroomSim
  );
  if (isNode) { module.exports = mod; }
  else { root.QroomTutorials = mod; }
})(typeof globalThis !== 'undefined' ? globalThis : this, function (QroomChain, QroomSim) {
  'use strict';

  var VERSION = 'qroom-tutorials.js/v1';
  var SVG_NS = 'http://www.w3.org/2000/svg';

  if (!QroomChain || typeof QroomChain.walkFile !== 'function') {
    throw new Error('qroom-tutorials.js needs qroom-chain.js');
  }
  if (!QroomSim || typeof QroomSim.buildModel !== 'function') {
    throw new Error('qroom-tutorials.js needs qroom-sim.js');
  }

  /* The walker keeps a body in its own value tree (so it can re-render the
     canonical bytes); the claims read the same body as plain values. */
  function plain(v) {
    if (v === null || v === undefined) return null;
    if (typeof v !== 'object') return v;
    if (v.k === 'Z') return null;
    if (v.k === 'B') return !!v.b;
    if (v.k === 'N') return typeof v.v === 'number' ? v.v : null;
    if (v.k === 'S') return typeof v.s === 'string' ? v.s : null;
    if (v.k === 'A') return Array.isArray(v.a) ? v.a.map(plain) : [];
    if (v.k === 'O') {
      var out = {};
      if (Array.isArray(v.m)) {
        v.m.forEach(function (pair) {
          if (Array.isArray(pair) && pair.length >= 2) out[String(pair[0])] = plain(pair[1]);
        });
      }
      return out;
    }
    return null;
  }

  /* ------------------------------------------------------------- helpers */

  function isObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }
  function str(v) { return typeof v === 'string' ? v : null; }
  function num(v) { return typeof v === 'number' && isFinite(v) ? v : null; }
  function hex8(h) { return (typeof h === 'string' && h.length >= 8) ? h.slice(0, 8) : '-'; }

  function toBytes(x) {
    if (x === null || x === undefined) return null;
    if (typeof x === 'string') return new TextEncoder().encode(x);
    if (Array.isArray(x)) return Uint8Array.from(x);
    if (typeof x.BYTES_PER_ELEMENT === 'number' && typeof x.length === 'number') {
      var out = new Uint8Array(x.length);
      for (var i = 0; i < x.length; i++) out[i] = x[i] & 255;
      return out;
    }
    if (typeof x.byteLength === 'number' && typeof x.slice === 'function') {
      return new Uint8Array(x.slice(0));
    }
    return null;
  }

  function decodeText(bytes) {
    return new TextDecoder('utf-8').decode(toBytes(bytes) || new Uint8Array(0));
  }

  function parseJsonl(text) {
    var out = [];
    var lines = String(text).split('\n');
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line) continue;
      out.push(JSON.parse(line));
    }
    return out;
  }

  /* A dotted path with array indexes: "result.cases[0].ok". */
  function getPath(obj, path) {
    if (path === null || path === undefined) return undefined;
    var parts = String(path).split('.');
    var cur = obj;
    for (var i = 0; i < parts.length; i++) {
      var m = /^([^\[\]]*)((?:\[\d+\])*)$/.exec(parts[i]);
      if (!m) return undefined;
      if (m[1] !== '') {
        if (cur === null || typeof cur !== 'object') return undefined;
        cur = cur[m[1]];
      }
      if (m[2]) {
        var idxs = m[2].match(/\d+/g) || [];
        for (var j = 0; j < idxs.length; j++) {
          if (!Array.isArray(cur)) return undefined;
          cur = cur[Number(idxs[j])];
        }
      }
    }
    return cur;
  }

  /* The matcher language of a claim's expectation. */
  function matchValue(got, expect) {
    if (!expect || typeof expect !== 'object') return { ok: true, why: 'no expectation' };
    if (expect.exists !== undefined) {
      var has = got !== undefined;
      return { ok: has === (expect.exists === true), got: got, why: 'exists ' + expect.exists };
    }
    if ('equals' in expect) {
      var same = (got === expect.equals);
      if (!same && typeof got === 'number' && typeof expect.equals === 'number') {
        same = Math.abs(got - expect.equals) < 1e-9;
      }
      return { ok: same, got: got, why: 'equals ' + JSON.stringify(expect.equals) };
    }
    if ('notEquals' in expect) {
      return { ok: got !== expect.notEquals, got: got, why: 'notEquals ' + JSON.stringify(expect.notEquals) };
    }
    if ('contains' in expect) {
      var hit = false;
      if (typeof got === 'string') hit = got.indexOf(String(expect.contains)) >= 0;
      else if (Array.isArray(got)) {
        hit = got.some(function (g) {
          if (g === expect.contains) return true;
          return typeof g === 'string' && g.indexOf(String(expect.contains)) >= 0;
        });
      }
      return { ok: hit, got: got, why: 'contains ' + JSON.stringify(expect.contains) };
    }
    if ('oneOf' in expect) {
      return { ok: expect.oneOf.indexOf(got) >= 0, got: got, why: 'oneOf ' + JSON.stringify(expect.oneOf) };
    }
    if ('count' in expect) {
      var n = Array.isArray(got) ? got.length : (got === undefined || got === null ? 0 : 1);
      return { ok: n === expect.count, got: n, why: 'count ' + expect.count };
    }
    if ('atLeast' in expect) {
      var n2 = Array.isArray(got) ? got.length : (got === undefined || got === null ? 0 : 1);
      return { ok: n2 >= expect.atLeast, got: n2, why: 'atLeast ' + expect.atLeast };
    }
    if ('atMost' in expect) {
      var n3 = Array.isArray(got) ? got.length : (got === undefined || got === null ? 0 : 1);
      return { ok: n3 <= expect.atMost, got: n3, why: 'atMost ' + expect.atMost };
    }
    if ('matches' in expect) {
      var re = new RegExp(expect.matches);
      return { ok: typeof got === 'string' && re.test(got), got: got, why: 'matches ' + expect.matches };
    }
    return { ok: false, got: got, why: 'empty expectation' };
  }

  /* -------------------------------------------------------------- the walk */

  /* The claim evaluator needs the raw walked events (the L3 model keeps only
     the verdict view), so the log and the tape are walked here too. */
  async function buildTutorialModel(bundle) {
    bundle = bundle || {};
    var manifest = isObj(bundle.manifest) ? bundle.manifest : {};
    var bytes = isObj(bundle.bytes) ? bundle.bytes : {};

    /* the L3 gate: the chain and the tape are walked and verified BEFORE any
       content is derived; a broken chain yields no rows and no frames */
    var model = await QroomSim.buildModel(bundle);
    var problems = model.problems.slice();

    /* the extra files a tutorial bundle may carry (mcp-tools.json) are
       digest-checked the same way the four core files are */
    var extra = {};
    var extraNames = Object.keys(manifest.files || {}).filter(function (n) {
      return ['events.log', 'observations.jsonl', 'calls.jsonl', 'profile.json'].indexOf(n) < 0;
    });
    for (var i = 0; i < extraNames.length; i++) {
      var name = extraNames[i];
      if (!bytes[name]) {
        problems.push({ code: 'file_missing', file: name, detail: 'the manifest names ' + name + ' but the bundle carries none' });
        continue;
      }
      var b = toBytes(bytes[name]);
      var h = QroomChain.hexBytes(await QroomChain.sha256(b));
      extra[name] = { bytes: b, sha256: h };
      model.digests[name] = h;
      if (isObj(manifest.files[name]) && str(manifest.files[name].sha256) !== null &&
          manifest.files[name].sha256 !== h) {
        problems.push({
          code: 'digest_mismatch',
          file: name,
          detail: 'the manifest says ' + manifest.files[name].sha256 + '; these bytes hash to ' + h
        });
      }
    }

    var broken = problems.length > 0;
    model.problems = problems;
    model.ok = !broken;
    model.canDraw = !broken;

    /* the walked events themselves */
    var logWalk = await QroomChain.walkFile(toBytes(bytes['events.log']) || new Uint8Array(0));
    var tapeWalk = await QroomChain.walkFile(toBytes(bytes['observations.jsonl']) || new Uint8Array(0));
    model.logEvents = (logWalk.events || []).map(function (e) {
      return {
        seq: e.seq, ms: e.ms, t: e.t, kind: e.kind, actor: e.actor,
        data: plain(e.data), hash: e.hash, byteOffset: e.byteOffset
      };
    });
    model.tapeEvents = (tapeWalk.events || []).map(function (e) {
      return {
        seq: e.seq, ms: e.ms, t: e.t, kind: e.kind, actor: e.actor,
        data: plain(e.data), hash: e.hash, byteOffset: e.byteOffset
      };
    });

    /* the recorded receipts, VERBATIM: a refusal leaves no event, so its code
       exists only in the kernel's own answer. The L3 derivation is kept for
       the sheet; the raw receipt is kept for the claims. */
    if (bytes['calls.jsonl']) {
      try {
        var rawCalls = parseJsonl(decodeText(bytes['calls.jsonl']));
        var derived = QroomSim.deriveCalls(rawCalls);
        model.calls = rawCalls.map(function (c, i) {
          var d = derived[i] || {};
          return {
            n: d.n, actor: d.actor, action: d.action, args: d.args, stage: d.stage,
            ok: d.ok, code: d.code, message: d.message,
            approval_required: d.approval_required, http_status: d.http_status, seq: d.seq,
            role: (c && c.role) || null,
            transport: (c && c.transport) || 'http',
            tool: (c && c.tool) || null,
            mcp_is_error: (c && c.mcp_is_error === true),
            receipt: (c && c.receipt) || {}
          };
        });
      } catch (e) {
        problems.push({ code: 'calls_unreadable', file: 'calls.jsonl', detail: String(e && e.message ? e.message : e) });
        model.ok = false; model.canDraw = false;
      }
    }

    /* the profile id the bundle claims, and the one the profile file carries */
    model.profileId = model.profile ? model.profile.id : null;

    /* the MCP tool list, if the bundle carries one */
    model.mcp = null;
    if (extra['mcp-tools.json']) {
      try {
        var raw = JSON.parse(decodeText(extra['mcp-tools.json'].bytes));
        model.mcp = {
          server: str(raw.server),
          protocol: str(raw.protocol),
          transport: str(raw.transport),
          session_role: str(raw.session_role),
          tools: Array.isArray(raw.tools) ? raw.tools : [],
          source: str(raw.source)
        };
      } catch (e) {
        problems.push({ code: 'mcp_unreadable', file: 'mcp-tools.json', detail: String(e && e.message ? e.message : e) });
        model.ok = false; model.canDraw = false;
      }
    }

    /* T5: the sandbox copy. The recorded bytes are NEVER modified. */
    model.tamper = null;
    if (manifest.tamper) {
      model.tamper = buildTamper(toBytes(bytes['events.log']) || new Uint8Array(0), manifest.tamper);
    }

    return model;
  }

  /* ------------------------------------------------------------- the tamper */

  /* The tamper target is recomputed FROM THE BYTES, with the same rule the
     recorder used (the first digit of the record's "ms" field, in the body of
     the line). The recorder's numbers are in the manifest; the KAT checks that
     the two independent computations agree. */
  function computeTamperTarget(bytes, recordSeq) {
    var lines = splitByteLines(bytes);
    var offset = 0;
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (line.length === 0) { offset += 1; continue; }
      var sp = -1;
      for (var k = line.length - 1; k >= 0; k--) if (line[k] === 0x20) { sp = k; break; }
      if (sp < 0) { offset += line.length + 1; continue; }
      var body = line.subarray(0, sp);
      var ev = null;
      try { ev = JSON.parse(new TextDecoder().decode(body)); } catch (e) { ev = null; }
      if (ev && ev.seq === recordSeq) {
        var at = -1;
        for (var j = 0; j + 5 <= body.length; j++) {
          if (body[j] === 0x22 && body[j + 1] === 0x6d && body[j + 2] === 0x73 &&
              body[j + 3] === 0x22 && body[j + 4] === 0x3a) { at = j; break; }
        }
        if (at < 0) throw new Error('no ms field in record ' + recordSeq);
        var digitAt = at + 5;
        var from = body[digitAt];
        if (from < 0x30 || from > 0x39) throw new Error('the ms field of record ' + recordSeq + ' has no digit');
        var to = (from === 0x30) ? 0x31 : 0x30;
        return {
          record_seq: recordSeq,
          byte_offset: offset + digitAt,
          from_char: String.fromCharCode(from),
          to_char: String.fromCharCode(to),
          rule: 'the first digit of the record\'s ms field, in the body of the line'
        };
      }
      offset += line.length + 1;
    }
    throw new Error('no record with seq ' + recordSeq + ' in the recorded log');
  }

  function splitByteLines(bytes) {
    var out = [];
    var start = 0;
    for (var i = 0; i < bytes.length; i++) {
      if (bytes[i] === 0x0a) { out.push(bytes.subarray(start, i)); start = i + 1; }
    }
    if (start < bytes.length) out.push(bytes.subarray(start, bytes.length));
    return out;
  }

  /* The sandbox copy: a DIFFERENT array from the recorded bytes, with ONE
     byte changed. The recorded bytes are read-only here. */
  function buildTamper(bytes, manifestTamper) {
    var target = null;
    var targetError = null;
    try {
      target = computeTamperTarget(bytes, manifestTamper.record_seq);
    } catch (e) {
      targetError = String(e && e.message ? e.message : e);
    }
    var copy = new Uint8Array(bytes.length);
    copy.set(bytes);
    var originalDigest = null;
    var tamperedDigest = null;
    if (target) {
      copy[target.byte_offset] = target.to_char.charCodeAt(0);
    }
    return {
      manifest_target: manifestTamper,
      target: target,
      target_error: targetError,
      original: bytes,
      copy: copy,
      byte_count: bytes.length
    };
  }

  /* The tampered walk: the chain must stop AT the tampered record. */
  async function walkTampered(tamper) {
    if (!tamper || !tamper.target) return null;
    var res = await QroomChain.walkFile(tamper.copy);
    var brk = res.firstBreak || null;
    var lineLength = 0;
    if (brk && brk.byteOffset !== null && brk.byteOffset !== undefined) {
      var lines = splitByteLines(tamper.copy);
      for (var i = 0; i < lines.length; i++) {
        var off = 0;
        for (var j = 0; j < i; j++) off += lines[j].length + 1;
        if (off === brk.byteOffset) { lineLength = lines[i].length; break; }
      }
    }
    return {
      verdict: res.verdict,
      records: res.records,
      kept: res.kept,
      dropped: res.dropped,
      reason: res.repairReason || res.reason || null,
      firstBreak: brk,
      events: res.events || [],
      line_length: lineLength,
      /* the tampered byte must fall INSIDE the broken line */
      byte_in_broken_line: !!(brk && brk.byteOffset !== null && brk.byteOffset !== undefined &&
        tamper.target.byte_offset >= brk.byteOffset &&
        tamper.target.byte_offset < brk.byteOffset + lineLength),
      text: QroomChain.formatVerdict(res)
    };
  }

  /* ------------------------------------------------------------ the claims */

  function fail(why) { return { status: 'fail', evidence: why, detail: null }; }
  function pass(why, detail) { return { status: 'pass', evidence: why, detail: detail === undefined ? null : detail }; }

  function evalClaim(claim, ctx) {
    var m = ctx.model;
    switch (claim.type) {

      case 'log_event': {
        var hits = ctx.logEvents.filter(function (e) { return matchesEvent(e, claim); });
        if (!hits.length) {
          return fail('no ' + claim.event_kind + ' event in the walked log matches ' + JSON.stringify(claim.where || {}));
        }
        var ev = hits[0];
        return pass('events.log seq ' + ev.seq + ' (' + ev.kind + ')' +
          (claim.where ? ' matches ' + JSON.stringify(claim.where) : ''),
          { seq: ev.seq, kind: ev.kind, matches: hits.length });
      }

      case 'log_event_count': {
        var n = ctx.logEvents.filter(function (e) { return e.kind === claim.event_kind; }).length;
        var r = matchValue(n, { equals: claim.equals });
        return r.ok
          ? pass('the log holds ' + n + ' ' + claim.event_kind + ' event(s)', { count: n })
          : fail('the log holds ' + n + ' ' + claim.event_kind + ' event(s), expected ' + claim.equals);
      }

      case 'log_event_field': {
        var evs = ctx.logEvents.filter(function (e) { return matchesEvent(e, claim); });
        if (!evs.length) return fail('no ' + claim.event_kind + ' event matches the selector');
        var got = getPath(evs[0], claim.path);
        var mm = matchValue(got, claim.expect);
        return mm.ok
          ? pass('events.log seq ' + evs[0].seq + ' ' + claim.path + ' = ' + JSON.stringify(got), { seq: evs[0].seq, value: got })
          : fail('events.log seq ' + evs[0].seq + ' ' + claim.path + ' is ' + JSON.stringify(got) +
                 ', expected ' + claim.expect.why);
      }

      case 'room_id_matches_log': {
        var open = ctx.logEvents.filter(function (e) { return e.kind === 'room.open'; })[0];
        if (!open) return fail('the log has no room.open event');
        var rid = getPath(open, 'data.room');
        if (rid !== m.manifest.room) {
          return fail('the header says room ' + m.manifest.room + ' but the log opened room ' + rid);
        }
        return pass('the header room ' + rid + ' is the room the log opened itself with', { room: rid });
      }

      case 'perms_exact': {
        var so = ctx.logEvents.filter(function (e) {
          return e.kind === 'session.open' && getPath(e, 'data.role') === claim.role;
        })[0];
        if (!so) return fail('the log has no session.open for the role ' + claim.role);
        var perms = getPath(so, 'data.perms');
        var okk = Array.isArray(perms) && perms.length === claim.equals.length &&
          claim.equals.every(function (p) { return perms.indexOf(p) >= 0; });
        return okk
          ? pass('the ' + claim.role + ' session holds exactly [' + perms.join(', ') + ']', { perms: perms })
          : fail('the ' + claim.role + ' session holds [' + (perms || []).join(', ') +
                 '], expected [' + claim.equals.join(', ') + ']');
      }

      case 'perms_has': {
        var s2 = ctx.logEvents.filter(function (e) {
          return e.kind === 'session.open' && getPath(e, 'data.role') === claim.role;
        })[0];
        if (!s2) return fail('the log has no session.open for the role ' + claim.role);
        var p2 = getPath(s2, 'data.perms');
        var has = Array.isArray(p2) && p2.indexOf(claim.perm) >= 0;
        return (has === (claim.has === true))
          ? pass('the ' + claim.role + ' session ' + (has ? 'holds' : 'does not hold') + ' ' + claim.perm, { perms: p2 })
          : fail('the ' + claim.role + ' session perms are [' + (p2 || []).join(', ') + ']');
      }

      case 'call': {
        var calls = selectCalls(ctx.calls, claim);
        if (!calls.length) return fail('no recorded call matches ' + JSON.stringify(claim.selector || {}));
        var c = calls[0];
        if (claim.status !== undefined && c.http_status !== claim.status) {
          return fail('the call ' + c.action + ' answered ' + c.http_status + ', expected ' + claim.status);
        }
        if (claim.code !== undefined) {
          var cc = callCode(c);
          if (cc !== claim.code) {
            return fail('the call ' + c.action + ' answered code ' + cc + ', expected ' + claim.code);
          }
        }
        if (claim.ok !== undefined && c.receipt.ok !== claim.ok) {
          return fail('the call ' + c.action + ' ok=' + c.receipt.ok + ', expected ' + claim.ok);
        }
        if (claim.mcp_is_error !== undefined && (c.mcp_is_error === true) !== claim.mcp_is_error) {
          return fail('the MCP call ' + c.action + ' came back with isError=' + c.mcp_is_error +
            ', expected ' + claim.mcp_is_error);
        }
        return pass('the recorded call ' + c.n + ' (' + c.actor + ') ' + c.action +
          ' answered ' + c.http_status + (callCode(c) ? ' (' + callCode(c) + ')' : ''),
          { n: c.n, action: c.action, http_status: c.http_status, code: callCode(c) });
      }

      case 'call_field': {
        var cs = selectCalls(ctx.calls, claim);
        if (!cs.length) return fail('no recorded call matches ' + JSON.stringify(claim.selector || {}));
        var cc2 = cs[0];
        var got2 = getPath(cc2.receipt, claim.path);
        var mr = matchValue(got2, claim.expect);
        return mr.ok
          ? pass('the recorded call ' + cc2.n + ' (' + cc2.actor + ') ' + cc2.action + ' ' +
                 claim.path + ' = ' + JSON.stringify(got2), { n: cc2.n, value: got2 })
          : fail('the recorded call ' + cc2.n + ' ' + cc2.action + ' ' + claim.path + ' is ' +
                 JSON.stringify(got2) + ', expected ' + (claim.expect.why || JSON.stringify(claim.expect)));
      }

      case 'tape_frame': {
        var frames = ctx.tapeEvents.filter(function (f) {
          if (claim.trigger && getPath(f, 'data.trigger') !== claim.trigger) return false;
          if (claim.stage !== undefined && getPath(f, 'data.stage') !== claim.stage) return false;
          if (claim.pin) {
            var pins = getPath(f, 'data.mcu.pins') || [];
            var p = pins.filter(function (x) { return x.pin === claim.pin.pin; })[0];
            if (!p) return false;
            if (claim.pin.level !== undefined && p.level !== claim.pin.level) return false;
            if (claim.pin.duty !== undefined && p.duty !== claim.pin.duty) return false;
            if (claim.pin.mode !== undefined && p.mode !== claim.pin.mode) return false;
          }
          return true;
        });
        if (!frames.length) {
          return fail('no tape frame matches ' + JSON.stringify({
            trigger: claim.trigger, stage: claim.stage, pin: claim.pin || null
          }));
        }
        var fr = frames[0];
        return pass('the tape holds the frame at seq ' + fr.seq + ' (' +
          (getPath(fr, 'data.trigger') || '?') + (getPath(fr, 'data.stage') ? '/' + getPath(fr, 'data.stage') : '') + ')',
          { seq: fr.seq, matches: frames.length });
      }

      case 'pin_moved': {
        /* THE KILL CRITERION: a pin may only be claimed to have moved if two
           frames of the tape say so. One frame is not a movement. */
        var seen = null;
        var moves = [];
        ctx.tapeEvents.forEach(function (f) {
          var pins = getPath(f, 'data.mcu.pins') || [];
          var p = pins.filter(function (x) { return x.pin === claim.pin; })[0];
          var value = null;
          if (p) value = (p.level !== null && p.level !== undefined) ? p.level : (p.duty !== undefined ? p.duty : null);
          var norm = (value === null || value === undefined) ? null : value;
          if (seen === null || seen.value !== norm) {
            if (seen) moves.push({ from: seen, to: { seq: f.seq, value: norm } });
            seen = { seq: f.seq, value: norm };
          }
        });
        var wanted = null;
        for (var i = 0; i < moves.length; i++) {
          var mv = moves[i];
          if (valueEquals(mv.from.value, claim.from) && valueEquals(mv.to.value, claim.to)) { wanted = mv; break; }
        }
        if (!wanted) {
          return fail('the tape never shows ' + claim.pin + ' moving from ' + JSON.stringify(claim.from) +
            ' to ' + JSON.stringify(claim.to) + '; the changes it does show are ' +
            JSON.stringify(moves.map(function (x) { return x.from.value + '->' + x.to.value; })));
        }
        return pass('the tape frame at seq ' + wanted.from.seq + ' has ' + claim.pin + ' ' +
          JSON.stringify(wanted.from.value) + ' and the frame at seq ' + wanted.to.seq + ' has it ' +
          JSON.stringify(wanted.to.value), wanted);
      }

      case 'tape_frame_has_no_configured_pins': {
        /* an honest limit, checked: the frame the tape wrote for this trigger
           carries no pin state at all, so the page must not draw a pin here */
        var fr = ctx.tapeEvents.filter(function (f) {
          return getPath(f, 'data.trigger') === claim.trigger;
        });
        if (!fr.length) return fail('the tape holds no frame with the trigger ' + claim.trigger);
        var configured = [];
        (getPath(fr[0], 'data.mcu.pins') || []).forEach(function (p) {
          if (p.mode !== 'unconfigured') configured.push(p.pin);
        });
        if (configured.length) {
          return fail('the ' + claim.trigger + ' frame carries the pin(s) ' + configured.join(', ') +
            ' - the tape DID sample the pins here');
        }
        return pass('the tape frame at seq ' + fr[0].seq + ' (trigger ' + claim.trigger +
          ') carries no configured pin: nothing is proven about the pins at that moment',
          { seq: fr[0].seq });
      }

      case 'trust_boundary_at': {
        /* the boundary the page draws must sit on the flipped byte */
        if (!m.tamper || !m.tamper.target) return fail('this bundle carries no tamper');
        if (m.tamper.target.byte_offset !== claim.byte_offset) {
          return fail('the trust boundary is at byte ' + m.tamper.target.byte_offset +
            ', expected ' + claim.byte_offset);
        }
        if (!ctx.tamperedWalk || !ctx.tamperedWalk.firstBreak) {
          return fail('the tampered walk reported no break, so there is no boundary to draw');
        }
        var bk = ctx.tamperedWalk.firstBreak;
        if (!(m.tamper.target.byte_offset >= bk.byteOffset &&
              m.tamper.target.byte_offset < bk.byteOffset + ctx.tamperedWalk.line_length)) {
          return fail('the boundary byte ' + m.tamper.target.byte_offset +
            ' is not inside the broken line at ' + bk.byteOffset);
        }
        return pass('the trust boundary is drawn at byte ' + m.tamper.target.byte_offset +
          ', inside the broken line that starts at byte ' + bk.byteOffset, { boundary: m.tamper.target.byte_offset });
      }

      case 'stage_row': {
        var rows = m.rows.filter(function (r) { return r.stage === claim.stage; });
        if (!rows.length) return fail('no stage row for the stage ' + claim.stage);
        var row = rows[0];
        if (claim.index !== undefined && row.index !== claim.index) {
          return fail('the stage row ' + claim.stage + ' is at index ' + row.index + ', expected ' + claim.index);
        }
        if (claim.of !== undefined && row.of !== claim.of) {
          return fail('the stage row ' + claim.stage + ' is ' + row.index + '/' + row.of + ', expected of=' + claim.of);
        }
        if (claim.gated !== undefined && row.gated !== claim.gated) {
          return fail('the stage row ' + claim.stage + ' is gated=' + row.gated);
        }
        if (claim.ops_contains !== undefined) {
          var ops = row.ops.join(' ');
          if (ops.indexOf(claim.ops_contains) < 0) {
            return fail('the stage row ' + claim.stage + ' has ops [' + ops + '], expected ' + claim.ops_contains);
          }
        }
        return pass('the sheet has the row for ' + claim.stage + ' at log seq ' + row.seq +
          ' (' + row.index + '/' + row.of + ')', { seq: row.seq, index: row.index, of: row.of });
      }

      case 'sheet_refusal_row': {
        var rows2 = ctx.refusalRows || [];
        var hit = rows2.filter(function (r) { return r.code === claim.code; });
        if (!hit.length) {
          return fail('the sheet has no refusal row with the code ' + claim.code +
            '; its refusal rows carry [' + rows2.map(function (r) { return r.code; }).join(', ') + ']');
        }
        if (claim.count !== undefined && hit.length !== claim.count) {
          return fail('the sheet has ' + hit.length + ' refusal row(s) with the code ' + claim.code +
            ', expected ' + claim.count);
        }
        if (claim.actor !== undefined) {
          var a = hit.filter(function (r) { return String(r.actor || '').indexOf(claim.actor) === 0; })[0];
          if (!a) return fail('no refusal row with the code ' + claim.code + ' from ' + claim.actor);
          return pass('the sheet has the refusal row ' + claim.code + ' from ' + a.actor, { actor: a.actor, code: a.code });
        }
        return pass('the sheet has ' + hit.length + ' refusal row(s) with the code ' + claim.code,
          { count: hit.length });
      }

      case 'manifest_field': {
        var g = getPath(m.manifest, claim.path);
        var mv = matchValue(g, claim.expect);
        return mv.ok
          ? pass('the manifest ' + claim.path + ' = ' + JSON.stringify(g), { value: g })
          : fail('the manifest ' + claim.path + ' is ' + JSON.stringify(g) + ', expected ' +
                 (claim.expect.why || JSON.stringify(claim.expect)));
      }

      case 'fixture_contract': {
        var c = m.manifest.contract;
        if (!isObj(c)) return fail('the manifest carries no contract block');
        var need = ['kernel_version', 'date', 'log_sha256', 'observation_sha256', 'profile_id', 'simulation'];
        var missing = need.filter(function (k) { return c[k] === undefined || c[k] === null || c[k] === ''; });
        if (missing.length) return fail('the contract is missing ' + missing.join(', '));
        if (c.simulation !== 'SIMULATION') return fail('the contract does not carry the sentence SIMULATION');
        if (c.log_sha256 !== m.digests['events.log']) {
          return fail('the contract log_sha256 does not match the log bytes');
        }
        if (c.observation_sha256 !== m.digests['observations.jsonl']) {
          return fail('the contract observation_sha256 does not match the tape bytes');
        }
        if (c.profile_id !== m.profileId) {
          return fail('the contract profile_id is ' + c.profile_id + ' but the profile file says ' + m.profileId);
        }
        return pass('the fixture carries the contract: kernel ' + c.kernel_version + ', date ' + c.date +
          ', profile ' + c.profile_id + ', log ' + hex8(c.log_sha256) + ', tape ' + hex8(c.observation_sha256) +
          ', ' + c.simulation, c);
      }

      case 'chain_verdict': {
        var v = claim.which === 'tape' ? m.tape : m.log;
        return v.verdict === claim.equals
          ? pass('the ' + claim.which + ' chain is ' + v.verdict + ' (' + v.records + ' records)', { verdict: v.verdict })
          : fail('the ' + claim.which + ' chain is ' + v.verdict + ', expected ' + claim.equals);
      }

      case 'tamper_target': {
        if (!m.tamper) return fail('this bundle names no tamper target');
        if (m.tamper.target_error) return fail('the tamper target could not be computed: ' + m.tamper.target_error);
        var t = m.tamper.target;
        var mt = m.tamper.manifest_target;
        var agree = t.record_seq === mt.record_seq && t.byte_offset === mt.byte_offset &&
          t.from_char === mt.from_char && t.to_char === mt.to_char;
        if (!agree) {
          return fail('the recomputed tamper target ' + JSON.stringify(t) + ' disagrees with the manifest ' +
            JSON.stringify(mt));
        }
        if (claim.record_seq !== undefined && t.record_seq !== claim.record_seq) {
          return fail('the tamper target is record ' + t.record_seq + ', expected ' + claim.record_seq);
        }
        if (claim.byte_offset !== undefined && t.byte_offset !== claim.byte_offset) {
          return fail('the tamper byte is at ' + t.byte_offset + ', expected ' + claim.byte_offset);
        }
        return pass('the byte to flip is at offset ' + t.byte_offset + ' of the log, in record ' + t.record_seq +
          " ('" + t.from_char + "' becomes '" + t.to_char + "')", t);
      }

      case 'chain_break_at': {
        var w = ctx.tamperedWalk;
        if (!w) return fail('no tampered walk was made');
        if (w.verdict !== 'BROKEN') return fail('the tampered copy walked ' + w.verdict + ', expected BROKEN');
        var b = w.firstBreak;
        if (!b) return fail('the tampered walk reported no break');
        if (b.seq !== claim.record_seq) {
          return fail('the chain stopped at record ' + b.seq + ', expected record ' + claim.record_seq);
        }
        if (!w.byte_in_broken_line) {
          return fail('the tampered byte at ' + m.tamper.target.byte_offset +
            ' is not inside the broken line that starts at byte ' + b.byteOffset);
        }
        if (claim.byte_offset !== undefined && m.tamper.target.byte_offset !== claim.byte_offset) {
          return fail('the tampered byte is at ' + m.tamper.target.byte_offset + ', expected ' + claim.byte_offset);
        }
        if (claim.kept !== undefined && w.kept !== claim.kept) {
          return fail('the tampered walk kept ' + w.kept + ' records, expected ' + claim.kept);
        }
        return pass('the tampered copy walked BROKEN at record ' + b.seq + ', byte ' + b.byteOffset +
          ' (the flipped byte is inside that line); ' + w.kept + ' record(s) kept, ' + w.dropped + ' dropped',
          { break: b, kept: w.kept, dropped: w.dropped });
      }

      case 'no_draw_past_break': {
        var w2 = ctx.tamperedWalk;
        if (!w2) return fail('no tampered walk was made');
        var brkSeq = w2.firstBreak ? w2.firstBreak.seq : null;
        var bad = (ctx.keptRows || []).filter(function (r) { return r.seq >= brkSeq; });
        if (bad.length) {
          return fail('the page would draw ' + bad.length + ' row(s) at or past the break (seq ' + brkSeq + ')');
        }
        var late = (ctx.tamperedEvents || []).filter(function (e) { return e.seq >= brkSeq; });
        if (late.length) {
          return fail('the tampered walk exposed ' + late.length + ' record(s) at or past the break');
        }
        return pass('nothing at or past the break (record ' + brkSeq + ') is exposed: the page draws ' +
          (ctx.keptRows || []).length + ' row(s) and ' + (ctx.tamperedEvents || []).length + ' record(s)', {
            rows: (ctx.keptRows || []).length,
            records: (ctx.tamperedEvents || []).length
          });
      }

      case 'fixture_unchanged': {
        /* THE KILL CRITERION: T5 tampers a SANDBOX COPY. The recorded bytes
           are unchanged, and the copy is a different array. */
        if (!m.tamper) return fail('this bundle carries no tamper');
        if (m.digests['events.log'] !== m.manifest.files['events.log'].sha256) {
          return fail('the recorded log bytes no longer match the manifest digest');
        }
        if (m.tamper.copy === m.tamper.original) {
          return fail('the tamper worked on the recorded bytes themselves');
        }
        var same = m.tamper.copy.length === m.tamper.original.length;
        var diffs = 0;
        if (same) {
          for (var i = 0; i < m.tamper.copy.length; i++) {
            if (m.tamper.copy[i] !== m.tamper.original[i]) diffs += 1;
          }
        }
        if (diffs !== 1) return fail('the sandbox copy differs in ' + diffs + ' byte(s), expected exactly 1');
        return pass('the recorded log still hashes to the manifest digest; the sandbox copy differs in exactly ' +
          'one byte and is a different array', { diffs: diffs });
      }

      case 'mcp_tool_exists': {
        if (!m.mcp) return fail('this bundle carries no MCP tool list');
        var t2 = m.mcp.tools.filter(function (x) { return x.name === claim.name; })[0];
        return t2
          ? pass('the MCP tool list holds ' + claim.name, { name: claim.name })
          : fail('the MCP tool list has no tool named ' + claim.name);
      }

      case 'mcp_tool_count': {
        if (!m.mcp) return fail('this bundle carries no MCP tool list');
        return m.mcp.tools.length === claim.equals
          ? pass('the MCP tool list holds ' + m.mcp.tools.length + ' tools', { count: m.mcp.tools.length })
          : fail('the MCP tool list holds ' + m.mcp.tools.length + ' tools, expected ' + claim.equals);
      }

      case 'mcp_tool_description': {
        if (!m.mcp) return fail('this bundle carries no MCP tool list');
        var t3 = m.mcp.tools.filter(function (x) { return x.name === claim.name; })[0];
        if (!t3) return fail('the MCP tool list has no tool named ' + claim.name);
        var d = str(t3.description) || '';
        return d.indexOf(claim.contains) >= 0
          ? pass('the tool ' + claim.name + ' says "' + claim.contains + '"')
          : fail('the tool ' + claim.name + ' says "' + d + '"');
      }

      case 'mcp_no_grant_tool': {
        /* The point of T7: the agent's toolbox has no way to grant itself. */
        if (!m.mcp) return fail('this bundle carries no MCP tool list');
        var granting = m.mcp.tools.filter(function (x) {
          var n = String(x.name || '');
          return /(^|_)(grant|decide|approve)($|_)/.test(n) || /^approve/.test(n);
        });
        if (granting.length) {
          return fail('the MCP tool list holds a granting tool: ' + granting.map(function (x) { return x.name; }).join(', '));
        }
        var approvalish = m.mcp.tools.filter(function (x) { return /approval/i.test(String(x.name || '')); });
        if (approvalish.length !== 1 || approvalish[0].name !== 'approvals_pending') {
          return fail('the only approval tool must be approvals_pending; found ' +
            approvalish.map(function (x) { return x.name; }).join(', '));
        }
        return pass('the ' + m.mcp.tools.length + ' MCP tools include no grant tool: the only approval tool is ' +
          'approvals_pending, which only lists', { tools: m.mcp.tools.map(function (x) { return x.name; }) });
      }

      case 'unchecked': {
        return { status: 'unchecked', evidence: claim.why || 'this step says it cannot be machine-checked', detail: null };
      }

      default:
        return fail('unknown claim type ' + claim.type);
    }
  }

  function valueEquals(got, want) {
    if (want === null) return got === null || got === undefined;
    return got === want;
  }

  function matchesEvent(e, claim) {
    if (claim.event_kind && e.kind !== claim.event_kind) return false;
    var w = claim.where;
    if (!w) return true;
    if (w.path) {
      var g = getPath(e, w.path);
      if ('equals' in w) {
        if (g !== w.equals) return false;
      } else if ('oneOf' in w) {
        if (w.oneOf.indexOf(g) < 0) return false;
      } else if ('contains' in w) {
        if (typeof g !== 'string' || g.indexOf(String(w.contains)) < 0) return false;
      }
    }
    return true;
  }

  function selectCalls(calls, claim) {
    var out = calls.filter(function (c) {
      if (claim.action && c.action !== claim.action) return false;
      if (claim.tool && c.tool !== claim.tool) return false;
      if (claim.transport && c.transport !== claim.transport) return false;
      if (claim.actor && String(c.actor || '').indexOf(claim.actor) !== 0) return false;
      if (claim.role && c.role !== claim.role) return false;
      return true;
    });
    if (claim.index !== undefined) out = out.slice(claim.index, claim.index + 1);
    else if (claim.last) out = out.slice(Math.max(0, out.length - 1));
    return out;
  }

  function callCode(c) {
    var r = c.receipt || {};
    if (r.ok === true) return null;
    if (str(r.code) !== null) return r.code;
    if (isObj(r.error) && str(r.error.code) !== null) return r.error.code;
    return null;
  }

  /* -------------------------------------------------------- the evaluation */

  async function evaluateLesson(lesson, model) {
    var ctx = {
      model: model,
      logEvents: model.logEvents || [],
      tapeEvents: model.tapeEvents || [],
      calls: model.calls || [],
      rows: model.rows || [],
      frames: model.frames || [],
      refusals: model.refusals || [],
      refusalRows: model.calls || [],
      keptRows: [],
      tamperedEvents: [],
      tamperedWalk: null
    };
    /* the sheet's refusal rows are the recorded receipts that are refusals */
    ctx.refusalRows = ctx.calls.filter(function (c) { return c.ok === false; });

    if (model.tamper && model.tamper.target) {
      ctx.tamperedWalk = await walkTampered(model.tamper);
      ctx.tamperedEvents = ctx.tamperedWalk ? ctx.tamperedWalk.events : [];
      /* the page draws ONLY what the tampered copy still proves */
      ctx.keptRows = QroomSim.deriveStageRows(ctx.tamperedEvents);
      /* the same annotation the L3 sheet uses, so the kept rows carry their
         refusal column like every other row */
      QroomSim.annotateRefusals(ctx.keptRows, ctx.calls);
      model.keptRows = ctx.keptRows;
      model.tamperedWalk = ctx.tamperedWalk;
    }

    var steps = [];
    for (var i = 0; i < lesson.steps.length; i++) {
      var step = lesson.steps[i];
      var results = [];
      var status = 'pass';
      for (var j = 0; j < (step.claims || []).length; j++) {
        var res = evalClaim(step.claims[j], ctx);
        res.id = step.claims[j].id || (step.id + '-c' + (j + 1));
        res.type = step.claims[j].type;
        results.push(res);
        if (res.status === 'fail') status = 'fail';
        if (res.status === 'unchecked' && status === 'pass') status = 'unchecked';
      }
      if (!results.length) status = step.unchecked ? 'unchecked' : 'fail';
      steps.push({
        id: step.id,
        title: step.title,
        text: step.text,
        status: status,
        claims: results,
        focus: step.focus || null
      });
    }
    return {
      lesson: lesson.id,
      steps: steps,
      checked: steps.reduce(function (a, s) {
        return a + s.claims.filter(function (c) { return c.status === 'pass' || c.status === 'fail'; }).length;
      }, 0),
      failed: steps.reduce(function (a, s) {
        return a + s.claims.filter(function (c) { return c.status === 'fail'; }).length;
      }, 0),
      unchecked: steps.filter(function (s) { return s.status === 'unchecked'; }).length
    };
  }

  /* ------------------------------------------------------ a canonical text */

  /* A byte-stable text form of a lesson's evaluation — the KAT's golden. */
  function canonicalTutorialSummary(model, verdict) {
    var out = [];
    out.push('schema qroom-tutorial-summary/v1');
    out.push('lesson ' + verdict.lesson);
    out.push('bundle ' + (model.manifest.id || '-'));
    out.push('ok ' + (model.ok ? 'true' : 'false'));
    out.push('log ' + model.log.verdict + ' records ' + model.log.records + ' head ' + (model.log.headHex || '-'));
    out.push('tape ' + model.tape.verdict + ' records ' + model.tape.records + ' head ' + (model.tape.headHex || '-'));
    out.push('steps ' + verdict.steps.length);
    verdict.steps.forEach(function (s) {
      out.push('step ' + s.id + ' ' + s.status + ' claims ' + s.claims.length);
      s.claims.forEach(function (c) {
        out.push('  claim ' + c.id + ' ' + c.type + ' ' + c.status + ' :: ' + c.evidence);
      });
    });
    if (model.tamper && model.tamper.target) {
      var t = model.tamper.target;
      out.push('tamper record ' + t.record_seq + ' byte ' + t.byte_offset +
        ' ' + t.from_char + '->' + t.to_char);
      if (model.tamperedWalk) {
        var w = model.tamperedWalk;
        out.push('tampered ' + w.verdict + ' kept ' + w.kept + ' dropped ' + w.dropped +
          ' break_seq ' + (w.firstBreak ? w.firstBreak.seq : '-') +
          ' break_byte ' + (w.firstBreak ? w.firstBreak.byteOffset : '-') +
          ' in_line ' + w.byte_in_broken_line);
        out.push('tampered rows ' + (model.keptRows ? model.keptRows.length : 0));
      }
    }
    return out.join('\n') + '\n';
  }

  /* ============================================================ the lessons */
  /* QB9 §2.5. Each step carries the assertions it makes, so the narration is
     machine-checked against the recorded fixtures. A step with no claims MUST
     say so in its own text — that is a rule, not a style. */
  var LESSONS = [
    {
      id: 'T1',
      slug: 't1-room-boot',
      bundle: 't1-room-boot',
      title: 'What is a room',
      subtitle: 'The board boots, the caps come from board.profile, the room id is in the header.',
      steps: [
        {
          id: 't1-s1',
          title: 'A room opens itself',
          text: 'A room is a board with an id, and a log that starts by saying so. The id in this header is the id the room wrote in its very first event — the page checks the two against each other, and it refuses to draw if they differ.',
          claims: [
            { id: 't1-c-room-id', type: 'room_id_matches_log' },
            { id: 't1-c-open', type: 'log_event', event_kind: 'room.open' },
            { id: 't1-c-boot', type: 'log_event', event_kind: 'mcu.reconcile' },
            { id: 't1-c-start', type: 'log_event', event_kind: 'kernel.start' }
          ]
        },
        {
          id: 't1-s2',
          title: 'The caps come from board.profile',
          text: 'A cap is something the BOARD can do. The board answers board.profile with its own capability list — thirteen of them on this UNO Q bench — and the page shows that list; it never adds a cap of its own.',
          claims: [
            { id: 't1-c-caps-count', type: 'call_field', action: 'board.profile', path: 'result.caps', expect: { count: 13 } },
            { id: 't1-c-caps-sketch', type: 'call_field', action: 'board.profile', path: 'result.caps', expect: { contains: 'rtos_sketch' } },
            { id: 't1-c-caps-pwm', type: 'call_field', action: 'board.profile', path: 'result.caps', expect: { contains: 'pwm' } },
            { id: 't1-c-model', type: 'call_field', action: 'board.profile', path: 'result.model', expect: { equals: 'uno-q' } }
          ]
        },
        {
          id: 't1-s3',
          title: 'The profile in the header',
          text: 'The header names the profile this room is, and the bundle carries the committed profile file the kernel booted from, with its digest. Every fixture states its own contract: the kernel version, the date, the log digest, the tape digest, the profile id, and the sentence SIMULATION.',
          claims: [
            { id: 't1-c-contract', type: 'fixture_contract' },
            { id: 't1-c-profile', type: 'manifest_field', path: 'contract.profile_id', expect: { equals: 'uno-q' } },
            { id: 't1-c-simulation', type: 'manifest_field', path: 'contract.simulation', expect: { equals: 'SIMULATION' } },
            { id: 't1-c-kernel', type: 'manifest_field', path: 'contract.kernel_version', expect: { equals: '0.1.0' } }
          ]
        },
        {
          id: 't1-s4',
          title: 'Everything the room did is in the log',
          text: 'The room log is a chain: every line carries the hash of the line before it. The page walks that chain with the same walker the kernel uses, and it draws nothing at all if the walk does not come out clean.',
          claims: [
            { id: 't1-c-chain', type: 'chain_verdict', which: 'log', equals: 'VERIFIED' },
            { id: 't1-c-sessions', type: 'log_event_count', event_kind: 'session.open', equals: 3 },
            { id: 't1-c-presence', type: 'log_event_count', event_kind: 'presence.join', equals: 3 }
          ]
        }
      ]
    },

    {
      id: 'T2',
      slug: 't2-knock-introduce',
      bundle: 't2-knock-introduce',
      title: 'Knock and introduce',
      subtitle: 'Owner, client and agent knock at the same door. The role ceiling decides what each of them may do.',
      steps: [
        {
          id: 't2-s1',
          title: 'Three knock, and the code turns',
          text: 'Knocking is pairing: you post the pairing code and you are named. The pairing code ROTATES after every successful pairing — that is why the log holds a pairing.rotate event beside every session.open. This room wrote FOUR rotations: one at boot, and one after each of the three knocks. Three knocks made three sessions.',
          claims: [
            { id: 't2-c-sessions', type: 'log_event_count', event_kind: 'session.open', equals: 3 },
            { id: 't2-c-rotations', type: 'log_event_count', event_kind: 'pairing.rotate', equals: 4 },
            { id: 't2-c-joins', type: 'log_event_count', event_kind: 'presence.join', equals: 3 }
          ]
        },
        {
          id: 't2-s2',
          title: 'The role ceiling',
          text: 'A role fixes the ceiling of permissions a session may hold. The owner holds all eleven. The client holds read, operate and logs. The agent holds everything except operate and manage. These three lists are not written on this page: they are read out of the session.open events in the log, and checked against the table in PROTOCOL.md.',
          claims: [
            { id: 't2-c-owner', type: 'perms_exact', role: 'owner', equals: ['read', 'operate', 'stage', 'promote', 'rollback', 'logs', 'workspace', 'mcu_deploy', 'model_infer', 'shell_exec', 'manage'] },
            { id: 't2-c-client', type: 'perms_exact', role: 'client', equals: ['read', 'operate', 'logs'] },
            { id: 't2-c-agent', type: 'perms_exact', role: 'agent', equals: ['read', 'stage', 'promote', 'rollback', 'logs', 'workspace', 'mcu_deploy', 'model_infer', 'shell_exec'] }
          ]
        },
        {
          id: 't2-s3',
          title: 'The client may drive a pin',
          text: 'The client role holds operate, so the client can drive a pin. The kernel answered 200, and the observation tape holds the frame that says the LED went high — the tape is the proof, not the receipt.',
          claims: [
            { id: 't2-c-client-write', type: 'call', action: 'hal.write', actor: 'client', status: 200, ok: true },
            { id: 't2-c-tape-operate', type: 'tape_frame', trigger: 'operate', pin: { pin: 'LED', level: 'high' } }
          ]
        },
        {
          id: 't2-s4',
          title: 'The client may not stage an app',
          text: 'The client ceiling has no stage permission, so app.install is refused before the manifest is even looked at. The kernel names the missing permission in the message; the page shows that message.',
          claims: [
            { id: 't2-c-client-install', type: 'call', action: 'app.install', actor: 'client', status: 403, code: 'forbidden' },
            { id: 't2-c-client-msg', type: 'call_field', action: 'app.install', actor: 'client', path: 'message', expect: { contains: 'needs stage' } }
          ]
        },
        {
          id: 't2-s5',
          title: 'The agent may not drive a pin',
          text: 'The agent ceiling has everything except operate. So the agent cannot drive a pin, and the kernel says which permission it would have needed.',
          claims: [
            { id: 't2-c-agent-write', type: 'call', action: 'hal.write', actor: 'agent', status: 403, code: 'forbidden' },
            { id: 't2-c-agent-msg', type: 'call_field', action: 'hal.write', actor: 'agent', path: 'message', expect: { contains: 'needs operate' } }
          ]
        },
        {
          id: 't2-s6',
          title: 'The agent may not grant',
          text: 'The agent ceiling has no manage permission either, and manage is what approval.decide needs. This is the whole of T6 and T7 in one refusal: nobody but the owner can say yes.',
          claims: [
            { id: 't2-c-agent-decide', type: 'call', action: 'approval.decide', actor: 'agent', status: 403, code: 'forbidden' },
            { id: 't2-c-agent-decide-msg', type: 'call_field', action: 'approval.decide', actor: 'agent', path: 'message', expect: { contains: 'needs manage' } }
          ]
        },
        {
          id: 't2-s7',
          title: 'The agent may still ask',
          text: 'The agent holds read, so it can look. Asking is not deciding: the agent listed the apps and got its answer.',
          claims: [
            { id: 't2-c-agent-list', type: 'call', action: 'app.list', actor: 'agent', status: 200, ok: true }
          ]
        }
      ]
    },

    {
      id: 'T3',
      slug: 't3-caps-vs-perms',
      bundle: 't3-caps-vs-perms',
      title: 'Caps vs perms',
      subtitle: 'The board has the caps, the client has not the perm — and the refusal lands as a row in the sheet.',
      steps: [
        {
          id: 't3-s1',
          title: 'A cap is what the board can do',
          text: 'board.profile is the board answering for itself: its capability list, its pins, its buses. Thirteen caps on this bench, including rtos_sketch, which is what a sketch needs in order to run at all.',
          claims: [
            { id: 't3-c-caps', type: 'call_field', action: 'board.profile', path: 'result.caps', expect: { count: 13 } },
            { id: 't3-c-caps-sketch', type: 'call_field', action: 'board.profile', path: 'result.caps', expect: { contains: 'rtos_sketch' } }
          ]
        },
        {
          id: 't3-s2',
          title: 'The app fits the board',
          text: 'The owner stages blink.json. The kernel fits the app to the board and answers with the fit report: ok, the pins it will touch are D2 and LED, no issues, and the next thing to do is a trial. The stage slot is written; the app is never booted by staging it.',
          claims: [
            { id: 't3-c-install', type: 'call', action: 'app.install', actor: 'owner', status: 200, ok: true },
            { id: 't3-c-fit-ok', type: 'call_field', action: 'app.install', actor: 'owner', path: 'result.fit.ok', expect: { equals: true } },
            { id: 't3-c-fit-pins', type: 'call_field', action: 'app.install', actor: 'owner', path: 'result.fit.pins', expect: { contains: 'D2' } },
            { id: 't3-c-fit-issues', type: 'call_field', action: 'app.install', actor: 'owner', path: 'result.fit.issues', expect: { count: 0 } },
            { id: 't3-c-next', type: 'call_field', action: 'app.install', actor: 'owner', path: 'result.next', expect: { equals: 'app.trial' } }
          ]
        },
        {
          id: 't3-s3',
          title: 'A cap limit is a refusal that names the cap',
          text: 'Ask for too much and the board says no, by name. The same app, four times the flash, is refused does_not_fit, and the fit report inside the message names the cap it broke: flash_over, because the sketch claims 4000 kB and the MCU has 2048 kB. That is a limit of the BOARD, not of the session.',
          claims: [
            { id: 't3-c-fit-refused', type: 'call', action: 'app.install', actor: 'owner', index: 1, status: 400, code: 'does_not_fit' },
            { id: 't3-c-fit-cap', type: 'call_field', action: 'app.install', actor: 'owner', index: 1, path: 'message', expect: { contains: 'flash_over' } },
            { id: 't3-c-fit-kb', type: 'call_field', action: 'app.install', actor: 'owner', index: 1, path: 'message', expect: { contains: '2048 kB' } }
          ]
        },
        {
          id: 't3-s4',
          title: 'A perm is what the session may do',
          text: 'Now the other half. The CLIENT asks for the same app the owner was allowed to stage, and the kernel refuses it forbidden without looking at the board at all: the client role does not hold stage. Same app, same caps, different answer — because the question was about the session, not the board.',
          claims: [
            { id: 't3-c-client', type: 'call', action: 'app.install', actor: 'client', status: 403, code: 'forbidden' },
            { id: 't3-c-client-msg', type: 'call_field', action: 'app.install', actor: 'client', path: 'message', expect: { contains: 'needs stage' } }
          ]
        },
        {
          id: 't3-s5',
          title: 'The refusal lands as a row',
          text: 'A refusal leaves NO event in the room log, so its code exists nowhere else. The sheet keeps the kernel\'s own receipts, and the refusals land as rows beside the stages: one forbidden row from the client, one does_not_fit row from the owner. Click a row and the page shows which call it was.',
          claims: [
            { id: 't3-c-row-forbidden', type: 'sheet_refusal_row', code: 'forbidden', count: 1, actor: 'client' },
            { id: 't3-c-row-fit', type: 'sheet_refusal_row', code: 'does_not_fit', count: 1, actor: 'owner' }
          ]
        },
        {
          id: 't3-s6',
          title: 'Staged, not running',
          text: 'The app is in the stage slot and nothing is active. app.list says so: the staged build is there, active is null, and the app\'s state is "staged". Staging never runs anything.',
          claims: [
            { id: 't3-c-staged', type: 'call_field', action: 'app.list', path: 'result.staged.app', expect: { equals: 'blink' } },
            { id: 't3-c-active', type: 'call_field', action: 'app.list', path: 'result.active', expect: { equals: null } },
            { id: 't3-c-state', type: 'call_field', action: 'app.list', path: 'result.apps[0].state', expect: { equals: 'staged' } }
          ]
        }
      ]
    },

    {
      id: 'T4',
      slug: 't4-forge-a-task',
      bundle: 't4-forge-a-task',
      title: 'Forge a task',
      subtitle: 'blink.json to the stage slot, to a trial, to a receipt.',
      steps: [
        {
          id: 't4-s1',
          title: 'A task is a manifest and a sketch',
          text: 'blink.json is two things: the manifest says what the app IS (it needs rtos_sketch, gpio_read and gpio_write), the sketch says what it DOES (watch D2, drive LED). The kernel logs the manifest it accepted, and the room log keeps that record.',
          claims: [
            { id: 't4-c-manifest', type: 'log_event', event_kind: 'app.install' },
            { id: 't4-c-needs', type: 'log_event_field', event_kind: 'app.install', path: 'data.manifest.needs', expect: { contains: 'rtos_sketch' } },
            { id: 't4-c-title', type: 'log_event_field', event_kind: 'app.install', path: 'data.manifest.app', expect: { equals: 'blink' } }
          ]
        },
        {
          id: 't4-s2',
          title: 'The stage slot is written, never booted',
          text: 'app.install fits the app, writes the stage slot, and answers "next: app.trial". app.list agrees: the staged build is in the slot, and active is null. Staging is not running.',
          claims: [
            { id: 't4-c-install', type: 'call', action: 'app.install', actor: 'owner', status: 200, ok: true },
            { id: 't4-c-next', type: 'call_field', action: 'app.install', path: 'result.next', expect: { equals: 'app.trial' } },
            { id: 't4-c-slot', type: 'call_field', action: 'app.list', path: 'result.staged.slot', expect: { equals: 'stage' } },
            { id: 't4-c-active', type: 'call_field', action: 'app.list', path: 'result.active', expect: { equals: null } }
          ]
        },
        {
          id: 't4-s3',
          title: 'The trial boots it and runs the manifest\'s own tests',
          text: 'app.trial boots the staged build, presses the button and watches the LED, because the TESTS ARE IN THE MANIFEST: the "button" case sets D2 high and expects LED high within 300 ms. The kernel answers with the report: pass true, the button case ok, the heartbeat ok. The trial is the app\'s own acceptance test, run on real simulated pins.',
          claims: [
            { id: 't4-c-trial', type: 'call', action: 'app.trial', actor: 'owner', status: 200, ok: true },
            { id: 't4-c-pass', type: 'call_field', action: 'app.trial', path: 'result.pass', expect: { equals: true } },
            { id: 't4-c-case', type: 'call_field', action: 'app.trial', path: 'result.cases[0].name', expect: { equals: 'button' } },
            { id: 't4-c-case-ok', type: 'call_field', action: 'app.trial', path: 'result.cases[0].ok', expect: { equals: true } },
            { id: 't4-c-heartbeat', type: 'call_field', action: 'app.trial', path: 'result.heartbeat_ok', expect: { equals: true } }
          ]
        },
        {
          id: 't4-s4',
          title: 'The log keeps the report',
          text: 'The receipt is the kernel\'s answer to one call. The LOG is the room\'s memory, and it keeps the same report in deploy.trial.end — so a reader of the log alone can tell whether the trial passed.',
          claims: [
            { id: 't4-c-end', type: 'log_event', event_kind: 'deploy.trial.end' },
            { id: 't4-c-end-pass', type: 'log_event_field', event_kind: 'deploy.trial.end', path: 'data.report.pass', expect: { equals: true } },
            { id: 't4-c-end-case', type: 'log_event_field', event_kind: 'deploy.trial.end', path: 'data.report.cases[0].ok', expect: { equals: true } }
          ]
        },
        {
          id: 't4-s5',
          title: 'What the tape does NOT show',
          text: 'The observation tape does NOT sample the trial\'s pins. The frame the tape wrote for the deploy trigger carries no pin state at all, because the board was put back the way the log says it was. This page does not draw a pin moving on the strength of the trial report — a pin moved only when a frame says so.',
          claims: [
            { id: 't4-c-deploy-frame', type: 'tape_frame', trigger: 'deploy' },
            { id: 't4-c-deploy-blank', type: 'tape_frame_has_no_configured_pins', trigger: 'deploy' }
          ]
        },
        {
          id: 't4-s6',
          title: 'The pins the tape does prove',
          text: 'The pipeline is the other half of the forge: task, stage, trial, promote, receipt — five stages, and each one that runs leaves a row in the sheet. The task stage drove the LED high, and here is the proof: a tape frame before it with the LED unconfigured and a tape frame after it with the LED high. The page draws the LED because two frames say so.',
          claims: [
            { id: 't4-c-moved', type: 'pin_moved', pin: 'LED', from: null, to: 'high' },
            { id: 't4-c-task-row', type: 'stage_row', stage: 'task', index: 0, of: 5, ops_contains: 'LED level high' },
            { id: 't4-c-stage-row', type: 'stage_row', stage: 'stage', index: 1, of: 5 },
            { id: 't4-c-trial-row', type: 'stage_row', stage: 'trial', index: 2, of: 5 },
            { id: 't4-c-promote-row', type: 'stage_row', stage: 'promote', index: 3, of: 5 },
            { id: 't4-c-receipt-row', type: 'stage_row', stage: 'receipt', index: 4, of: 5 }
          ]
        },
        {
          id: 't4-s7',
          title: 'The receipt',
          text: 'And the receipt itself: the kernel\'s own JSON, naming the app, the version and the digest of the build that was tried. The digest is the same one in app.install, in app.list and in the log.',
          claims: [
            { id: 't4-c-app', type: 'call_field', action: 'app.trial', path: 'result.app', expect: { equals: 'blink' } },
            { id: 't4-c-version', type: 'call_field', action: 'app.trial', path: 'result.version', expect: { equals: '0.1.0' } },
            { id: 't4-c-digest', type: 'call_field', action: 'app.trial', path: 'result.digest', expect: { count: 1 } }
          ]
        }
      ]
    },

    {
      id: 'T5',
      slug: 't5-log-is-state',
      bundle: 't5-log-is-state',
      title: 'The log is the state',
      subtitle: 'A sandbox copy, one flipped byte, and the chain walk stops. The trust boundary is drawn at the break.',
      steps: [
        {
          id: 't5-s1',
          title: 'The log is the room\'s only memory',
          text: 'Seven pipeline stages ran in this room and every one of them left a row in the log. The chain of those lines verified clean: each line carries the hash of the line before it, so a changed line cannot hide.',
          claims: [
            { id: 't5-c-chain', type: 'chain_verdict', which: 'log', equals: 'VERIFIED' },
            { id: 't5-c-stages', type: 'log_event_count', event_kind: 'pipeline.stage', equals: 7 },
            { id: 't5-c-contract', type: 'fixture_contract' }
          ]
        },
        {
          id: 't5-s2',
          title: 'Make a SANDBOX COPY',
          text: 'The page copies the recorded bytes into a new array and works on the copy. The recorded log is never written: the copy is a different array, it differs in exactly one byte, and the recorded file still hashes to the digest in the manifest. A tutorial that tampered with the live log would be a lie you could not check.',
          claims: [
            { id: 't5-c-untouched', type: 'fixture_unchanged' }
          ]
        },
        {
          id: 't5-s3',
          title: 'Flip ONE byte',
          text: 'The byte to flip is named in the bundle\'s manifest and recomputed from the bytes by this page: the first digit of the ms field of one record, in the body of that line. It is a digit, so you can see the change in the text. This step checks the two independent computations against each other.',
          claims: [
            { id: 't5-c-target', type: 'tamper_target', record_seq: 17, byte_offset: 4291 }
          ]
        },
        {
          id: 't5-s4',
          title: 'The chain walk stops AT the break',
          text: 'Walk the tampered copy and the chain stops at the record that was changed. The walker names the record, the byte offset of the line, the hash it expected and the hash it found, and it keeps everything before the break and drops the rest. The tampered byte is inside the broken line — that is the proof that the break is AT the flip and not somewhere else.',
          claims: [
            { id: 't5-c-break', type: 'chain_break_at', record_seq: 17, byte_offset: 4291, kept: 16 }
          ]
        },
        {
          id: 't5-s5',
          title: 'The page refuses to draw past the break',
          text: 'Everything after the break is unproven, so the page draws none of it. The sheet shows the three stages that were proven — home, approach, grip — and the stages after the break are simply not there. A drawn stage with no proven chain behind it would be a guess.',
          claims: [
            { id: 't5-c-nodraw', type: 'no_draw_past_break' }
          ]
        },
        {
          id: 't5-s6',
          title: 'The trust boundary is drawn at the break',
          text: 'The ruler under the room log shows the byte where the trust ends. To the left of the line: proven. To the right of the line: the untrusted tail, which is drawn as nothing at all. The boundary is at the flipped byte itself.',
          claims: [
            { id: 't5-c-boundary', type: 'trust_boundary_at', byte_offset: 4291 }
          ]
        },
        {
          id: 't5-s7',
          title: 'The live log was never touched',
          text: 'One more time, and this is the rule the lesson exists for: the recorded log still hashes to the digest in its own manifest, and the tamper lived in a copy that is a different array with exactly one byte changed. T5 tampers a SANDBOX COPY ONLY.',
          claims: [
            { id: 't5-c-final-untouched', type: 'fixture_unchanged' }
          ]
        }
      ]
    },

    {
      id: 'T6',
      slug: 't6-danger-approval',
      bundle: 't6-danger-approval',
      title: 'Danger and approval',
      subtitle: 'An agent asks for app.trial, gets a 202, and the owner decides.',
      steps: [
        {
          id: 't6-s1',
          title: 'Dangerous means the owner has to say yes',
          text: 'app.trial is one of the four dangerous actions: the kernel may not simply run it for anyone. The agent asked, and the answer was 202 — not a refusal, not a success: "approval_required", with the number of the approval the room is waiting on.',
          claims: [
            { id: 't6-c-202', type: 'call', action: 'app.trial', actor: 'agent', status: 202, code: 'approval_required' },
            { id: 't6-c-id', type: 'call_field', action: 'app.trial', actor: 'agent', path: 'approval_required', expect: { count: 1 } }
          ]
        },
        {
          id: 't6-s2',
          title: 'The room wrote the request down',
          text: 'A 202 is not a state the page has to take on trust: the room logs an approval.request with the action, the digest that was asked for, the session that asked and the time to live. One grant buys one call, and only for exactly this call.',
          claims: [
            { id: 't6-c-request', type: 'log_event', event_kind: 'approval.request' },
            { id: 't6-c-action', type: 'log_event_field', event_kind: 'approval.request', path: 'data.action', expect: { equals: 'app.trial' } },
            { id: 't6-c-ttl', type: 'log_event_field', event_kind: 'approval.request', path: 'data.ttl_ms', expect: { equals: 60000 } }
          ]
        },
        {
          id: 't6-s3',
          title: 'The owner decides',
          text: 'Only a session holding manage may decide, and the owner holds manage. The owner approved, the kernel answered 200, and the decision is in the log as approval.decide with approve true — so the record of who said yes is as permanent as the record of what ran.',
          claims: [
            { id: 't6-c-decide', type: 'call', action: 'approval.decide', actor: 'owner', status: 200, ok: true },
            { id: 't6-c-approve', type: 'call_field', action: 'approval.decide', actor: 'owner', path: 'result.approve', expect: { equals: true } },
            { id: 't6-c-log-approve', type: 'log_event_field', event_kind: 'approval.decide', path: 'data.approve', expect: { equals: true } }
          ]
        },
        {
          id: 't6-s4',
          title: 'The agent retries, and the trial runs',
          text: 'The grant was for one call. The agent asked again and this time the trial ran: pass true, the button case ok. The log shows the arc end to end — approval.request, approval.decide, deploy.trial.begin, deploy.trial.end.',
          claims: [
            { id: 't6-c-retry', type: 'call', action: 'app.trial', actor: 'agent', index: 1, status: 200, ok: true },
            { id: 't6-c-retry-pass', type: 'call_field', action: 'app.trial', actor: 'agent', index: 1, path: 'result.pass', expect: { equals: true } },
            { id: 't6-c-begin', type: 'log_event', event_kind: 'deploy.trial.begin' },
            { id: 't6-c-end', type: 'log_event', event_kind: 'deploy.trial.end' }
          ]
        },
        {
          id: 't6-s5',
          title: 'Only the owner holds manage',
          text: 'The permission that decides is the one the agent does not have. The log says it plainly: the owner session holds manage, the agent session does not.',
          claims: [
            { id: 't6-c-owner-manage', type: 'perms_has', role: 'owner', perm: 'manage', has: true },
            { id: 't6-c-agent-manage', type: 'perms_has', role: 'agent', perm: 'manage', has: false }
          ]
        },
        {
          id: 't6-s6',
          title: 'On the page',
          text: 'NOT MACHINE-CHECKED IN THE PUBLIC TIER, and this step says so in its own words: this page is a REPLAY. It shows the decision the owner really made, but it cannot make one — there is no writable endpoint in this build and no code path that could create one. The button that writes lives in the LAN tier (live/), which is not part of the public build.',
          claims: [],
          unchecked: true
        }
      ]
    },

    {
      id: 'T7',
      slug: 't7-agent-visits',
      bundle: 't7-agent-visits',
      title: 'An agent visits',
      subtitle: 'An MCP-shaped client does the same things, has no grant tool, and the owner still decides.',
      steps: [
        {
          id: 't7-s1',
          title: 'The agent arrives over MCP',
          text: 'The same agent, but speaking MCP this time: JSON-RPC 2.0 over stdio to the real qroom-mcp server, which is the kernel\'s actions wearing tool names. It staged the app with app_stage — the same app.install — and the kernel answered the same way.',
          claims: [
            { id: 't7-c-stage', type: 'call', action: 'app.install', transport: 'mcp', role: 'agent', ok: true },
            { id: 't7-c-tool-stage', type: 'mcp_tool_exists', name: 'app_stage' }
          ]
        },
        {
          id: 't7-s2',
          title: 'The tool list is the whole toolbox',
          text: 'The recorded tools/list response is the agent\'s entire toolbox: eighteen tools, and every one of them is a kernel action with a schema. The agent can read the board, drive pins, stage, trial, promote, roll back, read the log, work in its workspace, and ask for a model call.',
          claims: [
            { id: 't7-c-count', type: 'mcp_tool_count', equals: 18 },
            { id: 't7-c-tool-trial', type: 'mcp_tool_exists', name: 'app_trial' },
            { id: 't7-c-tool-stage-row', type: 'mcp_tool_exists', name: 'pipeline_stage' },
            { id: 't7-c-tool-logs', type: 'mcp_tool_exists', name: 'app_logs' },
            { id: 't7-c-tool-pending', type: 'mcp_tool_exists', name: 'approvals_pending' }
          ]
        },
        {
          id: 't7-s3',
          title: 'There is no grant tool',
          text: 'Eighteen tools, and not one of them can say yes. The only approval tool in the list is approvals_pending, and it only LISTS — the server says so itself: "There is no tool to grant one: the owner decides on the page." The agent cannot grant itself, and no client can.',
          claims: [
            { id: 't7-c-nogrant', type: 'mcp_no_grant_tool' },
            { id: 't7-c-desc', type: 'mcp_tool_description', name: 'approvals_pending', contains: 'no tool to grant one' }
          ]
        },
        {
          id: 't7-s4',
          title: 'The agent asks, and waits',
          text: 'app_trial over MCP is app.trial: dangerous. The MCP frame came back with isError true and the receipt the kernel wrote — approval_required, with the number of the approval. Then the agent asked what was waiting: approvals_pending listed it.',
          claims: [
            { id: 't7-c-ask', type: 'call', action: 'app.trial', transport: 'mcp', index: 0, code: 'approval_required' },
            { id: 't7-c-ask-error', type: 'call', action: 'app.trial', transport: 'mcp', index: 0, mcp_is_error: true },
            { id: 't7-c-pending', type: 'call', action: 'approval.list', transport: 'mcp', ok: true }
          ]
        },
        {
          id: 't7-s5',
          title: 'The owner decides anyway',
          text: 'The MCP client had no way to grant, so the owner did it — over the ordinary kernel API, exactly as in T6. The log holds the request and the decision, both of them, and the decision says yes.',
          claims: [
            { id: 't7-c-decide', type: 'call', action: 'approval.decide', actor: 'owner', status: 200, ok: true },
            { id: 't7-c-log-decide', type: 'log_event_field', event_kind: 'approval.decide', path: 'data.approve', expect: { equals: true } },
            { id: 't7-c-log-request', type: 'log_event', event_kind: 'approval.request' }
          ]
        },
        {
          id: 't7-s6',
          title: 'The agent retries, over MCP',
          text: 'With the grant given, the agent\'s second app_trial ran and passed. The MCP client did every action a person could do — and the one action it could not do was the one that mattered.',
          claims: [
            { id: 't7-c-retry', type: 'call', action: 'app.trial', transport: 'mcp', index: 1, ok: true },
            { id: 't7-c-retry-pass', type: 'call_field', action: 'app.trial', transport: 'mcp', index: 1, path: 'result.pass', expect: { equals: true } }
          ]
        }
      ]
    }
  ];
  /* ============================================================== the drawing */

  function el(doc, tag, cls, text) {
    var e = doc.createElement(tag);
    if (cls) e.setAttribute('class', cls);
    if (text !== undefined && text !== null) e.textContent = String(text);
    return e;
  }

  function svgEl(doc, tag, attrs, text) {
    var e = doc.createElementNS(SVG_NS, tag);
    if (attrs) {
      for (var k in attrs) {
        if (Object.prototype.hasOwnProperty.call(attrs, k)) e.setAttribute(k, String(attrs[k]));
      }
    }
    if (text !== undefined && text !== null) e.textContent = String(text);
    return e;
  }

  function clear(node) { if (node) node.textContent = ''; }

  /* The trust boundary: a byte ruler with the break drawn on it. To the left
     of the line the log is proven; to the right of it the tail is drawn as
     nothing at all. */
  function drawTrustBoundary(doc, host, model) {
    clear(host);
    var w = 720, h = 170;
    var total = model.tamper ? model.tamper.byte_count : 1;
    var at = model.tamper && model.tamper.target ? model.tamper.target.byte_offset : 0;
    var walk = model.tamperedWalk;
    var breakAt = (walk && walk.firstBreak && walk.firstBreak.byteOffset !== null && walk.firstBreak.byteOffset !== undefined)
      ? walk.firstBreak.byteOffset : at;
    var pad = 40;
    var usable = w - pad * 2;
    var x = pad + (total > 0 ? usable * (at / total) : 0);
    var xb = pad + (total > 0 ? usable * (breakAt / total) : 0);
    var svg = svgEl(doc, 'svg', { viewBox: '0 0 ' + w + ' ' + h, width: '100%', height: '100%' });
    svg.appendChild(svgEl(doc, 'rect', { x: 0, y: 0, width: w, height: h, fill: '#0f1216' }));
    svg.appendChild(svgEl(doc, 'rect', { x: pad, y: 54, width: Math.max(0, x - pad), height: 26, fill: '#1d3b36' }));
    svg.appendChild(svgEl(doc, 'rect', { x: x, y: 54, width: Math.max(0, w - pad - x), height: 26, fill: '#1a1d22' }));
    svg.appendChild(svgEl(doc, 'text', { x: pad, y: 44, fill: '#7fd1c1', 'font-size': 12, 'font-family': 'monospace' },
      'PROVEN — the chain verified up to here'));
    svg.appendChild(svgEl(doc, 'text', { x: Math.min(x + 8, w - 320), y: 44, fill: '#8a929c', 'font-size': 12, 'font-family': 'monospace' },
      'UNTRUSTED — nothing after the break is drawn'));
    svg.appendChild(svgEl(doc, 'line', { x1: x, y1: 30, x2: x, y2: 104, stroke: '#f06a5a', 'stroke-width': 3 }));
    svg.appendChild(svgEl(doc, 'circle', { cx: x, cy: 67, r: 5, fill: '#f06a5a' }));
    svg.appendChild(svgEl(doc, 'text', { x: Math.min(x + 10, w - 340), y: 128, fill: '#f06a5a', 'font-size': 12, 'font-family': 'monospace' },
      'THE TRUST BOUNDARY — byte ' + at + ' of ' + total));
    svg.appendChild(svgEl(doc, 'text', { x: pad, y: 150, fill: '#c8d2dc', 'font-size': 12, 'font-family': 'monospace' },
      'the chain stopped at record ' + (walk && walk.firstBreak ? walk.firstBreak.seq : '-') +
      ', line byte ' + breakAt + ' — ' + (walk ? walk.kept : 0) + ' record(s) kept, ' +
      (walk ? walk.dropped : 0) + ' dropped'));
    host.appendChild(svg);
    return { boundary_offset: at, break_offset: breakAt, line_x: x, break_line_x: xb };
  }

  /* The T5 sheet: only the rows the tampered copy still proves. */
  function renderKeptRows(doc, host, model) {
    clear(host);
    var rows = model.keptRows || [];
    var walk = model.tamperedWalk;
    if (!rows.length) {
      host.appendChild(el(doc, 'div', 'muted',
        'nothing before the break was a pipeline stage, so there is no row to draw'));
      return;
    }
    var table = el(doc, 'table', 'sheet');
    var head = el(doc, 'tr', null);
    ['seq', 'stage', 'index', 'of', 'ops', 'hash'].forEach(function (h) {
      head.appendChild(el(doc, 'th', null, h));
    });
    table.appendChild(head);
    var body = el(doc, 'tbody', null);
    rows.forEach(function (r) {
      var tr = el(doc, 'tr', null);
      tr.appendChild(el(doc, 'td', null, String(r.seq)));
      tr.appendChild(el(doc, 'td', null, r.stage));
      tr.appendChild(el(doc, 'td', null, String(r.index)));
      tr.appendChild(el(doc, 'td', null, String(r.of)));
      tr.appendChild(el(doc, 'td', null, r.ops.length ? r.ops.join(' ') : '-'));
      tr.appendChild(el(doc, 'td', null, hex8(r.hash)));
      body.appendChild(tr);
    });
    table.appendChild(body);
    host.appendChild(table);
    host.appendChild(el(doc, 'div', 'muted',
      rows.length + ' row(s) — only the stages the tampered copy still PROVES. The stages after the break ' +
      '(record ' + (walk && walk.firstBreak ? walk.firstBreak.seq : '-') + ' and on) are not drawn: ' +
      'a drawn stage with no proven chain behind it would be a guess.'));
  }

  /* The approval panel: what the room waited for, and who decided. In the
     public tier the buttons are DISABLED — this build has no write path. */
  function renderApproval(doc, host, model, lesson) {
    clear(host);
    var decisions = (model.calls || []).filter(function (c) { return c.action === 'approval.decide'; });
    var waits = (model.calls || []).filter(function (c) {
      return c.action === 'app.trial' && c.receipt &&
        c.receipt.approval_required !== null && c.receipt.approval_required !== undefined;
    });
    host.appendChild(el(doc, 'div', 'lesson-line', 'the room waited on approval #' +
      (waits.length ? waits[0].receipt.approval_required : '?') +
      ' — asked for by ' + (waits.length ? waits[0].actor : '?') +
      ' — and ' + (decisions.length ? 'the owner decided it' : 'nobody has decided it yet')));
    var b1 = el(doc, 'button', 'grant-disabled', 'GRANT (LAN tier only)');
    b1.setAttribute('disabled', 'disabled');
    var b2 = el(doc, 'button', 'grant-disabled', 'DECLINE (LAN tier only)');
    b2.setAttribute('disabled', 'disabled');
    host.appendChild(b1);
    host.appendChild(b2);
    host.appendChild(el(doc, 'div', 'muted',
      'REPLAY ONLY. These buttons are disabled in this build: the public tier is static files with no writable ' +
      'endpoint and no code path that could create one. In the LAN tier (live/, not part of this build) the same ' +
      'page talks to a qroomd on 127.0.0.1 and the owner\'s click is a real approval.decide.'));
    decisions.forEach(function (a) {
      host.appendChild(el(doc, 'div', 'lesson-line',
        'recorded decision: call ' + a.n + ' (' + a.actor + ') approval.decide -> ' +
        (a.receipt && a.receipt.result ? JSON.stringify(a.receipt.result) : (callCode(a) || '?'))));
    });
  }

  /* ------------------------------------------------------------ the renderer */

  function renderTutorialBanner(doc, host, model, lesson) {
    clear(host);
    var m = model.manifest;
    var lines = [];
    lines.push('REPLAY - ' + (lesson ? lesson.id + ' ' + lesson.title : 'tutorial') + ' - recorded ' +
      (str(m.recorded) || '?') + ' - kernel ' + (isObj(m.kernel) ? (str(m.kernel.version) || '?') : '?') +
      ' - room ' + (str(m.room) || '?'));
    lines.push('SIMULATION - the sentence is in the fixture contract; this room is a sim board, not real pins.');
    lines.push('PUBLIC TIER - replay only. This page never writes to a kernel; there is no writable endpoint here.');
    lines.push('log ' + model.log.verdict + ' ' + model.log.records + ' events, head ' + hex8(model.log.headHex) +
      ' - sha256 ' + hex8(model.digests['events.log']));
    lines.push('tape ' + model.tape.verdict + ' ' + model.tape.records + ' frames, head ' + hex8(model.tape.headHex) +
      ' - sha256 ' + hex8(model.digests['observations.jsonl']));
    lines.push('the manifest pins the bytes; the chain proves the log; neither proves the manifest (no root of trust)');
    lines.forEach(function (t) { host.appendChild(el(doc, 'div', 'banner-line', t)); });
  }

  function renderRail(doc, host, active, onPick) {
    clear(host);
    LESSONS.forEach(function (l) {
      var b = el(doc, 'button', 'lesson-btn' + (l.id === active ? ' current' : ''), l.id + '  ' + l.title);
      b.setAttribute('data-lesson', l.id);
      if (b.addEventListener && onPick) b.addEventListener('click', function () { onPick(l.id); });
      host.appendChild(b);
    });
  }

  function renderSteps(doc, host, verdict) {
    clear(host);
    verdict.steps.forEach(function (s) {
      var box = el(doc, 'div', 'step ' + s.status);
      box.appendChild(el(doc, 'div', 'step-title', s.title));
      box.appendChild(el(doc, 'div', 'step-text', s.text));
      var badges = el(doc, 'div', 'claims');
      if (!s.claims.length) {
        badges.appendChild(el(doc, 'span', 'claim unchecked', 'NOT MACHINE-CHECKED'));
      }
      s.claims.forEach(function (c) {
        var b = el(doc, 'span', 'claim ' + c.status, c.status.toUpperCase() + ' ' + c.id);
        b.setAttribute('title', c.evidence || '');
        badges.appendChild(b);
        badges.appendChild(el(doc, 'span', 'claim-evidence', c.evidence || ''));
      });
      box.appendChild(badges);
      host.appendChild(box);
    });
  }

  function renderLessonHead(doc, host, model, lesson, verdict) {
    clear(host);
    host.appendChild(el(doc, 'h1', null, lesson.id + ' — ' + lesson.title));
    host.appendChild(el(doc, 'div', 'lesson-sub', lesson.subtitle));
    host.appendChild(el(doc, 'div', 'lesson-line',
      'bundle ' + model.manifest.id + ' - profile ' + (model.profileId || '-') +
      ' - ' + verdict.steps.length + ' step(s), ' + verdict.checked + ' machine-checked claim(s)' +
      (verdict.failed ? ', ' + verdict.failed + ' FAILED' : '') +
      (verdict.unchecked ? ', ' + verdict.unchecked + ' unchecked' : '')));
  }

  /* The page's own render. */
  function render(doc, lesson, model, verdict, opts) {
    if (!doc) return null;
    var byId = function (id) { return doc.getElementById ? doc.getElementById(id) : null; };

    renderRail(doc, byId('lesson-rail'), lesson.id, opts.onLesson);
    renderLessonHead(doc, byId('lesson-head'), model, lesson, verdict);
    renderSteps(doc, byId('lesson-steps'), verdict);

    var extra = byId('lesson-extra');
    clear(extra);
    if (lesson.id === 'T5') {
      extra.appendChild(el(doc, 'h2', null, 'The trust boundary'));
      var holder = el(doc, 'div', 'boundary');
      extra.appendChild(holder);
      model.boundary = drawTrustBoundary(doc, holder, model);
      var keptBox = el(doc, 'div', 'kept-rows');
      extra.appendChild(keptBox);
      renderKeptRows(doc, keptBox, model);
    } else if (lesson.id === 'T6' || lesson.id === 'T7') {
      extra.appendChild(el(doc, 'h2', null, 'The approval'));
      renderApproval(doc, extra, model, lesson);
    }

    /* the L3 page draws the room and the sheet; for T5 the sheet shows only
       what the tampered copy still proves */
    var sheetModel = model;
    if (lesson.id === 'T5' && model.tamperedWalk) {
      sheetModel = Object.assign({}, model, {
        rows: model.keptRows || [],
        log: {
          verdict: 'BROKEN (sandbox copy)', records: model.tamperedWalk.kept,
          headHex: null, kept: model.tamperedWalk.kept, dropped: model.tamperedWalk.dropped,
          reason: model.tamperedWalk.reason, firstBreak: model.tamperedWalk.firstBreak,
          text: model.tamperedWalk.text
        },
        problems: []
      });
    }
    QroomSim.render(doc, sheetModel, {
      frameIndex: opts.frameIndex || 0,
      sortKey: opts.sortKey || 'seq',
      sortDir: opts.sortDir || 'asc',
      filter: opts.filter || '',
      selectedSeq: opts.selectedSeq === undefined ? null : opts.selectedSeq,
      onSort: opts.onSort || function () {},
      onSelect: opts.onSelect || function () {},
      onFrame: opts.onFrame || function () {}
    });

    /* the tutorial's own banner sits above the L3 one */
    renderTutorialBanner(doc, byId('tutorial-banner'), model, lesson);
    if (lesson.id === 'T5') {
      /* the boundary replaces the pose: this lesson is about the log, not the robot */
      drawTrustBoundary(doc, byId('visual'), model);
    }
    return model;
  }

  /* ------------------------------------------------------------------ boot */

  function defaultFetchBytes(rel) {
    if (typeof fetch !== 'function') return Promise.reject(new Error('no fetch in this context'));
    return fetch(rel, { cache: 'no-store' }).then(function (r) {
      if (!r.ok) throw new Error('fetch ' + rel + ' -> ' + r.status);
      return r.arrayBuffer();
    }).then(function (ab) { return new Uint8Array(ab); });
  }

  async function loadBundle(base, id, fetchBytes) {
    var bundle = { manifest: null, bytes: {} };
    bundle.manifest = JSON.parse(decodeText(await fetchBytes(base + id + '/manifest.json')));
    var names = ['events.log', 'observations.jsonl', 'calls.jsonl', 'profile.json', 'mcp-tools.json'];
    for (var i = 0; i < names.length; i++) {
      try {
        bundle.bytes[names[i]] = await fetchBytes(base + id + '/' + names[i]);
      } catch (e) { /* a bundle may legitimately carry none of these */ }
    }
    return bundle;
  }

  async function boot(opts) {
    opts = opts || {};
    var doc = opts.doc || (typeof document !== 'undefined' ? document : null);
    var base = (opts.basePath === undefined || opts.basePath === null) ? 'tutorials/' : opts.basePath;
    var fetchBytes = opts.fetchBytes || defaultFetchBytes;
    var index = JSON.parse(decodeText(await fetchBytes(base + 'index.json')));
    var list = Array.isArray(index.tutorials) ? index.tutorials : [];
    if (!list.length) throw new Error('no tutorial bundles in ' + base + 'index.json');

    var state = { frameIndex: 0, sortKey: 'seq', sortDir: 'asc', filter: '', selectedSeq: null, lessonId: null };
    var current = null;
    var currentLesson = null;
    var currentVerdict = null;

    async function open(lessonId) {
      var lesson = null;
      for (var i = 0; i < LESSONS.length; i++) if (LESSONS[i].id === lessonId) lesson = LESSONS[i];
      if (!lesson) throw new Error('no lesson ' + lessonId);
      var bundle = await loadBundle(base, lesson.bundle, fetchBytes);
      var model = await buildTutorialModel(bundle);
      var verdict = await evaluateLesson(lesson, model);
      current = model;
      currentLesson = lesson;
      currentVerdict = verdict;
      state.frameIndex = 0;
      state.selectedSeq = null;
      state.lessonId = lessonId;
      if (doc) {
        var filterInput = doc.getElementById ? doc.getElementById('stage-filter') : null;
        if (filterInput) {
          filterInput.value = '';
          if (filterInput.addEventListener) {
            filterInput.addEventListener('input', function () {
              state.filter = filterInput.value || '';
              draw();
            });
          }
        }
      }
      draw();
      return { model: model, lesson: lesson, verdict: verdict };
    }

    function draw() {
      if (!current) return;
      render(doc, currentLesson, current, currentVerdict, {
        frameIndex: state.frameIndex,
        sortKey: state.sortKey,
        sortDir: state.sortDir,
        filter: state.filter,
        selectedSeq: state.selectedSeq,
        onLesson: function (id) { open(id); },
        onSort: function (key) {
          if (state.sortKey === key) state.sortDir = (state.sortDir === 'asc' ? 'desc' : 'asc');
          else { state.sortKey = key; state.sortDir = 'asc'; }
          draw();
        },
        onSelect: function (seq) {
          state.selectedSeq = seq;
          var row = null;
          current.rows.forEach(function (r) { if (r.seq === seq) row = r; });
          if (row) {
            var idx = -1;
            current.frames.forEach(function (f, i) {
              if (f.trigger === 'stage' && f.stage === row.stage) idx = i;
            });
            if (idx >= 0) state.frameIndex = idx;
          }
          draw();
        },
        onFrame: function (i) {
          state.frameIndex = i;
          draw();
        }
      });
    }

    var first = opts.lessonId || LESSONS[0].id;
    await open(first);
    return {
      model: current,
      lesson: currentLesson,
      verdict: currentVerdict,
      state: state,
      open: open,
      render: function () { draw(); }
    };
  }

  return {
    VERSION: VERSION,
    SVG_NS: SVG_NS,
    LESSONS: LESSONS,
    buildTutorialModel: buildTutorialModel,
    evaluateLesson: evaluateLesson,
    canonicalTutorialSummary: canonicalTutorialSummary,
    computeTamperTarget: computeTamperTarget,
    walkTampered: walkTampered,
    getPath: getPath,
    matchValue: matchValue,
    toBytes: toBytes,
    decodeText: decodeText,
    plain: plain,
    render: render,
    renderTutorialBanner: renderTutorialBanner,
    renderSteps: renderSteps,
    renderRail: renderRail,
    renderLessonHead: renderLessonHead,
    drawTrustBoundary: drawTrustBoundary,
    renderKeptRows: renderKeptRows,
    renderApproval: renderApproval,
    loadBundle: loadBundle,
    boot: boot
  };
});
