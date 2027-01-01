/* qroom-sim.js — the qroom L3 simulation page: the model layer.
 *
 * Zero dependency. One code path for the browser (global QroomSim) and for
 * node (module.exports), like web/qroom-chain.js. The chain walker is the
 * only thing this page trusts: before a single pin is drawn the room log and
 * the observation tape are walked, and a broken chain refuses the drawing.
 *
 * Where every number comes from:
 *   - a stage row      : a `pipeline.stage` event of the room log
 *   - a frame          : an `obs.frame` record of the observation tape
 *   - an angle         : duty / 255 * the profile's declared span_deg
 *                        (a DRAWING of duty, never an encoder reading)
 *   - a refusal code   : a recorded receipt (a refusal leaves no event)
 *   - a chain hash     : the log line's own hash
 * Nothing is smoothed, interpolated or invented. Between two frames the page
 * says that nothing is known, and says it in those words.
 */
(function (root, factory) {
  var mod = factory(
    (typeof module !== 'undefined' && module.exports)
      ? require('../qroom-chain.js')
      : root.QroomChain
  );
  if (typeof module !== 'undefined' && module.exports) { module.exports = mod; }
  else { root.QroomSim = mod; }
})(typeof globalThis !== 'undefined' ? globalThis : this, function (QroomChain) {
  'use strict';

  var VERSION = 'qroom-sim.js/v1';
  var SVG_NS = 'http://www.w3.org/2000/svg';
  var DUTY_MAX = 255;
  var VIEW_W = 720;
  var VIEW_H = 380;

  if (!QroomChain || typeof QroomChain.walkFile !== 'function') {
    throw new Error('qroom-sim.js needs qroom-chain.js (load ../qroom-chain.js first)');
  }

  /* ------------------------------------------------------------- helpers */

  function isObj(v) { return v !== null && typeof v === 'object' && !Array.isArray(v); }

  /* Cross-realm safe: the bytes may come from another realm (a vm page
     context, an iframe), so a typed array is copied into THIS realm's
     Uint8Array rather than trusted to be an instance of it. */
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
      var src = new Uint8Array(x.slice(0));
      return src;
    }
    return null;
  }

  function decodeText(bytes) {
    return new TextDecoder('utf-8').decode(toBytes(bytes) || new Uint8Array(0));
  }

  function parseJsonBytes(bytes) {
    var text = decodeText(bytes).trim();
    if (!text) return null;
    return JSON.parse(text);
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

  /* The walker keeps a body in its own value tree (so it can re-render the
     canonical bytes); the page reads the same body as plain values. */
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

  function str(v) { return typeof v === 'string' ? v : null; }
  function num(v) { return typeof v === 'number' && isFinite(v) ? v : null; }
  function bool(v) { return v === true; }
  function hex8(h) { return (typeof h === 'string' && h.length >= 8) ? h.slice(0, 8) : '-'; }

  /* ------------------------------------------------------------- profile */

  /* The profile is DECLARED data (profiles/*.json, digest-pinned by the
     kernel's own test). The page reads it; it never edits it. */
  function readProfile(raw) {
    if (!isObj(raw)) return null;
    var acts = Array.isArray(raw.actuators) ? raw.actuators : [];
    var boardPins = [];
    if (isObj(raw.board) && isObj(raw.board.mcu) && Array.isArray(raw.board.mcu.pins)) {
      boardPins = raw.board.mcu.pins.map(function (p) {
        return {
          id: str(p.id),
          funcs: Array.isArray(p.funcs) ? p.funcs.slice() : [],
          note: str(p.note)
        };
      });
    }
    return {
      id: str(raw.id),
      label: str(raw.label),
      sim: str(raw.sim),
      pipeline: Array.isArray(raw.pipeline) ? raw.pipeline.map(str).filter(function (x) { return x !== null; }) : [],
      danger: isObj(raw.danger) ? raw.danger : null,
      unverified: Array.isArray(raw.unverified) ? raw.unverified.map(str).filter(function (x) { return x !== null; }) : [],
      actuators: acts.map(function (a) {
        return {
          pin: str(a.pin),
          kind: str(a.kind),
          label: str(a.label),
          min: num(a.min),
          max: num(a.max),
          span_deg: num(a.span_deg)
        };
      }),
      board_pins: boardPins,
      has_span: acts.some(function (a) { return num(a.span_deg) !== null; })
    };
  }

  /* --------------------------------------------------- the spreadsheet view */

  function opText(op) {
    if (!isObj(op)) return '-';
    var pin = str(op.pin) || '?';
    if (num(op.duty) !== null) return pin + ' duty ' + op.duty;
    if (str(op.level) !== null) return pin + ' level ' + op.level;
    return pin + ' (no op field)';
  }

  /* One row per `pipeline.stage` event — one per stage that ACTUALLY RAN.
     A refusal leaves no event, so a refused stage is not here; it is in the
     refusals panel, with the code the kernel answered. */
  function deriveStageRows(events) {
    var rows = [];
    (events || []).forEach(function (e) {
      if (!isObj(e) || e.kind !== 'pipeline.stage') return;
      var d = plain(e.data) || {};
      var ops = Array.isArray(d.ops) ? d.ops : [];
      rows.push({
        seq: num(e.seq),
        ms: num(e.ms),
        t: str(e.t),
        actor: str(e.actor),
        stage: str(d.stage),
        index: num(d.index),
        of: num(d.of),
        note: str(d.note),
        ops: ops.map(opText),
        gated: bool(d.gated),
        latched: bool(d.latched),
        latched_after: bool(d.latched_after),
        hash: str(e.hash)
      });
    });
    return rows;
  }

  /* ----------------------------------------------------------- the frames */

  /* The pose drawer reads frame.data.mcu.pins and maps actuator duty to the
     profile's declared span_deg. Nothing else is a source of an angle. */
  function deriveFrames(frames, profile) {
    var byPin = {};
    if (profile && Array.isArray(profile.actuators)) {
      profile.actuators.forEach(function (a) { if (a.pin) byPin[a.pin] = a; });
    }
    return (frames || []).map(function (f) {
      var d = plain(f.data) || {};
      var mcu = isObj(d.mcu) ? d.mcu : {};
      var pins = Array.isArray(mcu.pins) ? mcu.pins : [];
      var view = pins.map(function (p) {
        var a = byPin[str(p.pin)] || null;
        var duty = num(p.duty);
        var level = str(p.level);
        var angle = null;
        var angleText = null;
        if (a && a.span_deg !== null && duty !== null) {
          angle = duty / DUTY_MAX * a.span_deg;
          angleText = angle.toFixed(3);
        }
        return {
          pin: str(p.pin),
          mode: str(p.mode),
          level: level,
          duty: duty,
          actuator: a !== null,
          label: a ? a.label : null,
          kind: a ? a.kind : null,
          span_deg: a ? a.span_deg : null,
          declared_min: a ? a.min : null,
          declared_max: a ? a.max : null,
          in_range: (a && duty !== null && a.min !== null && a.max !== null)
            ? (duty >= a.min && duty <= a.max) : null,
          angle_deg: angle,
          angle_text: angleText,
          angle_claimed: angle !== null
        };
      });
      return {
        seq: num(f.seq),
        ms: num(f.ms),
        t: str(f.t),
        trigger: str(d.trigger),
        stage: str(d.stage),
        pin: str(d.pin),
        tick: num(mcu.tick),
        state: str(mcu.state),
        pins: view
      };
    });
  }

  /* Between two frames nothing is proven. The gaps say so, in numbers. */
  function deriveGaps(frames) {
    var gaps = [];
    for (var i = 1; i < (frames || []).length; i++) {
      var a = frames[i - 1];
      var b = frames[i];
      gaps.push({
        from_seq: num(a.seq),
        to_seq: num(b.seq),
        seq_gap: (num(a.seq) !== null && num(b.seq) !== null) ? (b.seq - a.seq - 1) : null,
        ms_delta: (num(a.ms) !== null && num(b.ms) !== null) ? (b.ms - a.ms) : null,
        tick_delta: (num(a.tick) !== null && num(b.tick) !== null) ? (b.tick - a.tick) : null
      });
    }
    return gaps;
  }

  /* ------------------------------------------------ the recorded receipts */

  /* A refusal leaves NO event in the log, so its code exists only in the
     kernel's own answer. The bundle keeps those answers verbatim. */
  function deriveCalls(calls) {
    return (calls || []).map(function (c) {
      var r = isObj(c.receipt) ? c.receipt : {};
      var err = isObj(r.error) ? r.error : null;
      var code = null;
      if (r.ok !== true) {
        if (str(r.code) !== null) code = r.code;
        else if (err && str(err.code) !== null) code = err.code;
      }
      var msg = str(r.message);
      if (msg === null && err) msg = str(err.message);
      return {
        n: num(c.n),
        actor: str(c.actor),
        action: str(c.action),
        args: isObj(c.args) ? c.args : null,
        stage: (isObj(c.args) ? str(c.args.stage) : null),
        ok: r.ok === true,
        code: code,
        message: msg,
        approval_required: num(r.approval_required),
        http_status: num(c.http_status),
        seq: num(r.seq)
      };
    });
  }

  /* Which refusals belong to which stage row. The order claim is sound: a
     refusal's receipt carries the log length at the time of the call, and the
     row's event has its own seq — a refusal at or before the row happened at
     or before that stage ran. */
  function annotateRefusals(rows, calls) {
    var refusals = calls.filter(function (c) { return !c.ok && c.code !== null; });
    refusals.forEach(function (c) {
      c.before_rows = rows.filter(function (r) {
        return c.stage !== null && r.stage === c.stage &&
               num(c.seq) !== null && num(r.seq) !== null && c.seq <= r.seq;
      }).map(function (r) { return r.seq; });
    });
    rows.forEach(function (r) {
      r.refused_codes = refusals.filter(function (c) {
        return c.before_rows.indexOf(r.seq) >= 0;
      }).map(function (c) { return c.code; });
    });
    return refusals;
  }

  /* ------------------------------------------------------- the bundle walk */

  function verdictView(res) {
    return {
      verdict: str(res.verdict) || 'REJECT',
      records: num(res.records) || 0,
      headHex: str(res.headHex) || null,
      kept: num(res.kept),
      dropped: num(res.dropped),
      reason: str(res.reason) || str(res.repairReason) || null,
      firstBreak: isObj(res.firstBreak) ? res.firstBreak : null,
      text: QroomChain.formatVerdict(res)
    };
  }

  /* bundle = { manifest: <object>, bytes: { "events.log": bytes, ... } } */
  async function buildModel(bundle) {
    bundle = bundle || {};
    var manifest = isObj(bundle.manifest) ? bundle.manifest : {};
    var files = isObj(manifest.files) ? manifest.files : {};
    var bytes = isObj(bundle.bytes) ? bundle.bytes : {};
    var problems = [];
    var digests = {};

    var names = ['events.log', 'observations.jsonl', 'calls.jsonl', 'profile.json'];
    for (var i = 0; i < names.length; i++) {
      var n = names[i];
      if (!bytes[n]) continue;
      var b = toBytes(bytes[n]);
      var h = QroomChain.hexBytes(await QroomChain.sha256(b));
      digests[n] = h;
      if (isObj(files[n]) && str(files[n].sha256) !== null && files[n].sha256 !== h) {
        problems.push({
          code: 'digest_mismatch',
          file: n,
          detail: 'the manifest says ' + files[n].sha256 + '; these bytes hash to ' + h
        });
      }
    }

    var logRes = await QroomChain.walkFile(toBytes(bytes['events.log']) || new Uint8Array(0));
    var tapeRes = await QroomChain.walkFile(toBytes(bytes['observations.jsonl']) || new Uint8Array(0));
    var log = verdictView(logRes);
    var tape = verdictView(tapeRes);

    if (log.verdict !== 'VERIFIED') {
      problems.push({
        code: 'log_chain_broken',
        file: 'events.log',
        detail: log.text
      });
    }
    if (tape.verdict !== 'VERIFIED') {
      problems.push({
        code: 'tape_chain_broken',
        file: 'observations.jsonl',
        detail: tape.text
      });
    }

    var profile = null;
    if (bytes['profile.json']) {
      try { profile = readProfile(parseJsonBytes(bytes['profile.json'])); }
      catch (e) { problems.push({ code: 'profile_unreadable', file: 'profile.json', detail: String(e && e.message ? e.message : e) }); }
    } else if (str(manifest.profile) !== null) {
      problems.push({
        code: 'profile_missing',
        file: 'profile.json',
        detail: 'the manifest names the profile ' + manifest.profile + ' but the bundle carries no profile.json'
      });
    }

    var calls = [];
    if (bytes['calls.jsonl']) {
      try { calls = deriveCalls(parseJsonl(decodeText(bytes['calls.jsonl']))); }
      catch (e) { problems.push({ code: 'calls_unreadable', file: 'calls.jsonl', detail: String(e && e.message ? e.message : e) }); }
    }

    /* A chain that did not verify yields NO derived content at all: the page
       refuses to draw, so it must not even hand out rows or frames that came
       out of an unverified chain. The problems say why. */
    var broken = problems.length > 0;
    var rows = broken ? [] : deriveStageRows(logRes.events || []);
    var frames = broken ? [] : deriveFrames(tapeRes.events || [], profile);
    var gaps = broken ? [] : deriveGaps(frames);
    var refusals = broken ? [] : annotateRefusals(rows, calls);

    return {
      ok: !broken,
      canDraw: !broken,
      problems: problems,
      manifest: manifest,
      digests: digests,
      profile: profile,
      log: log,
      tape: tape,
      rows: rows,
      frames: frames,
      gaps: gaps,
      calls: calls,
      refusals: refusals
    };
  }

  /* ---------------------------------------------------- a canonical summary */

  /* A byte-stable text form of the model — the page KAT's golden. */
  function canonicalSummary(model) {
    var out = [];
    out.push('schema qroom-sim-summary/v1');
    out.push('ok ' + (model.ok ? 'true' : 'false'));
    out.push('profile ' + (model.profile && model.profile.id ? model.profile.id : '-'));
    out.push('log ' + model.log.verdict + ' records ' + model.log.records + ' head ' + (model.log.headHex || '-'));
    out.push('tape ' + model.tape.verdict + ' records ' + model.tape.records + ' head ' + (model.tape.headHex || '-'));
    out.push('stage-rows ' + model.rows.length);
    model.rows.forEach(function (r) {
      out.push('row ' + r.seq + ' ' + r.stage + ' ' + r.index + '/' + r.of +
        ' gated=' + r.gated + ' latched=' + r.latched + ' latched_after=' + r.latched_after +
        ' ops=' + (r.ops.length ? r.ops.join(' ') : '-') +
        ' note=' + (r.note === null ? '-' : r.note) +
        ' hash=' + hex8(r.hash));
    });
    out.push('frames ' + model.frames.length);
    model.frames.forEach(function (f) {
      var parts = [];
      f.pins.forEach(function (p) {
        var s = p.pin + ':' + (p.mode || '?');
        if (p.duty !== null) s += ':duty=' + p.duty;
        if (p.level !== null) s += ':level=' + p.level;
        if (p.angle_text !== null) s += ':angle=' + p.angle_text;
        parts.push(s);
      });
      out.push('frame ' + f.seq + ' ' + (f.trigger || '-') + ' ' + (f.stage || '-') +
        ' tick=' + (f.tick === null ? '-' : f.tick) + ' ' + parts.join(' '));
    });
    out.push('refusals ' + model.refusals.length);
    model.refusals.forEach(function (c) {
      out.push('refusal ' + c.n + ' ' + c.actor + ' ' + c.action + ' ' + c.code +
        ' stage=' + (c.stage || '-') + ' before_rows=' + (c.before_rows.length ? c.before_rows.join(' ') : '-'));
    });
    out.push('problems ' + model.problems.length);
    model.problems.forEach(function (p) {
      out.push('problem ' + p.code + ' ' + (p.file || '-') + ' ' + (p.detail || ''));
    });
    return out.join('\n') + '\n';
  }

  /* ------------------------------------------------------------- the drawing */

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

  /* The pose: a serial chain of the profile's joints, each spoke an angle
     the page DREW from duty. The link lengths are a page constant for
     legibility; the profile declares no kinematics, so nothing about a
     position, a reach or a trajectory is claimed. */
  function drawChain(doc, root, profile, frame) {
    var joints = (profile && profile.actuators ? profile.actuators : [])
      .filter(function (a) { return a.span_deg !== null; });
    if (!joints.length) return false;
    var x = 120;
    var y = 300;
    var theta = 0;
    var lengths = [78, 66, 56, 46, 38, 32];
    root.appendChild(svgEl(doc, 'line', { x1: 40, y1: y, x2: VIEW_W - 40, y2: y, stroke: '#2c3038', 'stroke-width': 2 }));
    root.appendChild(svgEl(doc, 'rect', { x: x - 26, y: y - 10, width: 52, height: 10, fill: '#3a4048' }));
    for (var i = 0; i < joints.length; i++) {
      var a = joints[i];
      var pin = null;
      for (var p = 0; p < frame.pins.length; p++) {
        if (frame.pins[p].pin === a.pin) { pin = frame.pins[p]; break; }
      }
      var angle = (pin && pin.angle_deg !== null) ? pin.angle_deg : null;
      var rad = theta * Math.PI / 180;
      var len = lengths[i % lengths.length];
      var nx = x + Math.cos(rad) * len;
      var ny = y - Math.sin(rad) * len;
      root.appendChild(svgEl(doc, 'line', {
        x1: x, y1: y, x2: nx, y2: ny,
        stroke: angle === null ? '#4a5058' : '#7fd1c1',
        'stroke-width': 7, 'stroke-linecap': 'round'
      }));
      root.appendChild(svgEl(doc, 'circle', { cx: x, cy: y, r: 7, fill: '#0f1216', stroke: '#7fd1c1', 'stroke-width': 2 }));
      var label = svgEl(doc, 'text', {
        x: x + 10, y: y - 12, fill: '#c8d2dc', 'font-size': 12, 'font-family': 'monospace'
      }, a.pin + ' ' + (a.label || ''));
      root.appendChild(label);
      var value = svgEl(doc, 'text', {
        x: x + 10, y: y + 2, fill: angle === null ? '#8a929c' : '#f0c674', 'font-size': 12, 'font-family': 'monospace'
      }, angle === null
        ? (pin && pin.duty !== null ? 'duty ' + pin.duty + ' (no declared span)' : 'not driven')
        : angle.toFixed(3) + ' deg of ' + a.span_deg + ' (duty ' + pin.duty + ')');
      root.appendChild(value);
      x = nx; y = ny;
      if (angle !== null) theta = (theta + angle) % 360;
    }
    return true;
  }

  /* A duty gauge: the only thing a profile without a declared span can show. */
  function drawGauge(doc, root, profile, frame, act) {
    var gx = 40;
    var gy = 30 + profile.actuators.filter(function (a) { return a.span_deg === null; }).indexOf(act) * 26;
    var w = 260;
    var pin = null;
    for (var p = 0; p < frame.pins.length; p++) {
      if (frame.pins[p].pin === act.pin) { pin = frame.pins[p]; break; }
    }
    root.appendChild(svgEl(doc, 'text', { x: gx, y: gy, fill: '#c8d2dc', 'font-size': 12, 'font-family': 'monospace' },
      act.pin + ' ' + (act.label || '')));
    root.appendChild(svgEl(doc, 'rect', { x: gx + 150, y: gy - 9, width: w, height: 12, fill: '#22262c', stroke: '#3a4048' }));
    if (act.min !== null && act.max !== null && act.max > act.min) {
      var lo = 150 + w * (act.min / DUTY_MAX);
      var hi = 150 + w * (act.max / DUTY_MAX);
      root.appendChild(svgEl(doc, 'rect', { x: lo, y: gy - 9, width: hi - lo, height: 12, fill: '#2b3a44' }));
    }
    var duty = (pin && pin.duty !== null) ? pin.duty : null;
    var level = (pin && pin.level !== null) ? pin.level : null;
    if (duty !== null) {
      root.appendChild(svgEl(doc, 'rect', { x: gx + 150, y: gy - 9, width: w * (duty / DUTY_MAX), height: 12, fill: '#7fd1c1' }));
    }
    root.appendChild(svgEl(doc, 'text', { x: gx + 150 + w + 12, y: gy, fill: '#f0c674', 'font-size': 12, 'font-family': 'monospace' },
      duty !== null ? 'duty ' + duty : ('level ' + (level || '-'))));
  }

  function drawLamps(doc, root, profile, frame) {
    var lamps = frame.pins.filter(function (p) {
      return !p.actuator && p.level !== null;
    });
    if (!lamps.length) return;
    var y = VIEW_H - 40;
    var x = 40;
    root.appendChild(svgEl(doc, 'text', { x: x, y: y - 18, fill: '#8a929c', 'font-size': 12, 'font-family': 'monospace' },
      'inputs (level only — no angle is claimed for an input)'));
    lamps.forEach(function (p) {
      var on = p.level === 'high';
      root.appendChild(svgEl(doc, 'circle', { cx: x + 6, cy: y - 4, r: 7, fill: on ? '#f0c674' : '#2b3038', stroke: '#3a4048' }));
      root.appendChild(svgEl(doc, 'text', { x: x + 18, y: y, fill: '#c8d2dc', 'font-size': 11, 'font-family': 'monospace' },
        p.pin + '=' + p.level));
      x += 92;
    });
  }

  /* ------------------------------------------------------------ the renderer */

  function renderVisual(doc, host, model, frameIndex) {
    clear(host);
    var frame = model.frames[frameIndex] || null;
    var svg = svgEl(doc, 'svg', {
      viewBox: '0 0 ' + VIEW_W + ' ' + VIEW_H,
      width: '100%', height: '100%',
      preserveAspectRatio: 'xMidYMid meet'
    });
    svg.appendChild(svgEl(doc, 'rect', { x: 0, y: 0, width: VIEW_W, height: VIEW_H, fill: '#0f1216' }));
    if (!frame) {
      svg.appendChild(svgEl(doc, 'text', { x: 24, y: 40, fill: '#8a929c', 'font-size': 14, 'font-family': 'monospace' },
        'no observation frame to draw'));
      host.appendChild(svg);
      return;
    }
    var drew = false;
    if (model.profile) drew = drawChain(doc, svg, model.profile, frame);
    if (model.profile) {
      model.profile.actuators.filter(function (a) { return a.span_deg === null; })
        .forEach(function (a) { drawGauge(doc, svg, model.profile, frame, a); });
      drawLamps(doc, svg, model.profile, frame);
    }
    if (!drew && (!model.profile || !model.profile.actuators.length)) {
      svg.appendChild(svgEl(doc, 'text', { x: 24, y: 60, fill: '#c8d2dc', 'font-size': 14, 'font-family': 'monospace' },
        model.profile ? 'this profile declares no actuators — nothing to draw' : 'this room has no zoo profile — nothing to draw'));
      svg.appendChild(svgEl(doc, 'text', { x: 24, y: 86, fill: '#8a929c', 'font-size': 13, 'font-family': 'monospace' },
        'the refusal code for this room is no_profile — the page will not invent a robot for it'));
    }
    host.appendChild(svg);
  }

  function renderBanner(doc, host, model) {
    clear(host);
    var m = model.manifest;
    var lines = [];
    lines.push('REPLAY - recorded ' + (str(m.recorded) || '?') + ' - kernel ' +
      (isObj(m.kernel) ? (str(m.kernel.version) || '?') + ' (' + hex8(str(m.kernel.sha)) + ')' : '?') +
      ' - room ' + (str(m.room) || '?'));
    lines.push('SIMULATION - sim board, not real pins; the angle on the page is a DRAWING of duty, never an encoder reading');
    lines.push('PUBLIC TIER - replay only. This page never writes to a kernel; there is no writable endpoint here.');
    lines.push('log ' + model.log.verdict + ' ' + model.log.records + ' events, head ' + hex8(model.log.headHex) +
      ' - sha256 ' + hex8(model.digests['events.log']));
    lines.push('tape ' + model.tape.verdict + ' ' + model.tape.records + ' frames, head ' + hex8(model.tape.headHex) +
      ' - sha256 ' + hex8(model.digests['observations.jsonl']));
    lines.push('the manifest pins the bytes; the chain proves the log; neither proves the manifest (no root of trust)');
    lines.forEach(function (t) { host.appendChild(el(doc, 'div', 'banner-line', t)); });
    if (!model.ok) {
      host.appendChild(el(doc, 'div', 'banner-refuse', 'THE PAGE REFUSES TO DRAW: the chain did not verify.'));
      model.problems.forEach(function (p) {
        host.appendChild(el(doc, 'div', 'banner-refuse', p.code + ' (' + (p.file || '-') + '): ' + (p.detail || '')));
      });
    }
  }

  function renderFrameReadout(doc, host, model, frameIndex) {
    clear(host);
    var frame = model.frames[frameIndex] || null;
    if (!frame) { host.appendChild(el(doc, 'div', 'muted', 'no frame')); return; }
    host.appendChild(el(doc, 'div', 'muted',
      'tape seq ' + frame.seq + ' - ' + (frame.t || '-') + ' - trigger ' + (frame.trigger || '-') +
      (frame.stage ? ' - stage ' + frame.stage : '') + (frame.pin ? ' - pin ' + frame.pin : '') +
      ' - mcu.tick ' + (frame.tick === null ? '-' : frame.tick)));
    var table = el(doc, 'table', 'pins');
    var head = el(doc, 'tr', null);
    ['pin', 'mode', 'level', 'duty', 'declared range', 'drawn angle'].forEach(function (h) {
      head.appendChild(el(doc, 'th', null, h));
    });
    table.appendChild(head);
    frame.pins.forEach(function (p) {
      var tr = el(doc, 'tr', null);
      tr.appendChild(el(doc, 'td', null, p.pin || '-'));
      tr.appendChild(el(doc, 'td', null, p.mode || '-'));
      tr.appendChild(el(doc, 'td', null, p.level === null ? '-' : p.level));
      tr.appendChild(el(doc, 'td', null, p.duty === null ? '-' : String(p.duty)));
      tr.appendChild(el(doc, 'td', null, p.declared_min === null ? '-' : (p.declared_min + '..' + p.declared_max)));
      tr.appendChild(el(doc, 'td', null,
        p.angle_text === null
          ? (p.actuator ? 'no declared span_deg - no angle claimed' : 'not an actuator')
          : p.angle_text + ' deg of ' + p.span_deg));
      table.appendChild(tr);
    });
    host.appendChild(table);
  }

  function renderGapNote(doc, host, model, frameIndex) {
    clear(host);
    var frame = model.frames[frameIndex] || null;
    if (!frame) { host.appendChild(el(doc, 'div', 'muted', 'no frame')); return; }
    var gap = model.gaps[frameIndex] || null;
    var before = frameIndex > 0 ? model.gaps[frameIndex - 1] : null;
    var lines = [];
    if (before) {
      lines.push('between tape seq ' + before.from_seq + ' and ' + before.to_seq + ': ' +
        (before.ms_delta === null ? 'unknown' : before.ms_delta) + ' ms and ' +
        (before.tick_delta === null ? 'unknown' : before.tick_delta) + ' kernel ticks passed. ' +
        'NOTHING IN THAT INTERVAL IS RECORDED. A pin that moved and moved back left no trace; ' +
        'the page does not draw motion it cannot point at a frame for.');
      if (before.seq_gap !== null && before.seq_gap > 0) {
        lines.push('SAMPLE GAP: tape seq ' + before.from_seq + ' -> ' + before.to_seq + ' skips ' +
          before.seq_gap + ' sample(s). The tape is best-effort: a frame that could not be written is dropped.');
      }
    } else {
      lines.push('this is the FIRST frame on the tape. Nothing before it is known.');
    }
    if (gap) {
      lines.push('next sample: tape seq ' + gap.to_seq + ' (+' + (gap.ms_delta === null ? '?' : gap.ms_delta) + ' ms).');
    } else {
      lines.push('this is the LAST frame on the tape. Nothing after it is known.');
    }
    lines.forEach(function (t) { host.appendChild(el(doc, 'div', 'gap-line', t)); });
  }

  var SORT_KEYS = ['seq', 'stage', 'index', 'of', 'note', 'ops', 'gated', 'latched', 'latched_after', 'hash'];

  function sortRows(rows, key, dir) {
    var out = rows.slice();
    out.sort(function (a, b) {
      var x = a[key];
      var y = b[key];
      if (x === null || x === undefined) x = dir === 'asc' ? -Infinity : Infinity;
      if (y === null || y === undefined) y = dir === 'asc' ? -Infinity : Infinity;
      if (typeof x === 'number' && typeof y === 'number') return dir === 'asc' ? (x - y) : (y - x);
      var sx = String(x);
      var sy = String(y);
      return dir === 'asc' ? (sx < sy ? -1 : (sx > sy ? 1 : 0)) : (sx < sy ? 1 : (sx > sy ? -1 : 0));
    });
    return out;
  }

  function matchesFilter(row, needle) {
    if (!needle) return true;
    var hay = [row.stage, row.note, row.actor, row.ops.join(' '), row.hash,
      row.refused_codes.join(' ')].join(' ').toLowerCase();
    return hay.indexOf(needle.toLowerCase()) >= 0;
  }

  function renderStageTable(doc, host, model, opts) {
    clear(host);
    var rows = model.rows.filter(function (r) { return matchesFilter(r, opts.filter); });
    var table = el(doc, 'table', 'sheet');
    var head = el(doc, 'tr', null);
    SORT_KEYS.forEach(function (k) {
      var th = el(doc, 'th', opts.sortKey === k ? 'sorted' : null, k + (opts.sortKey === k ? (opts.sortDir === 'asc' ? ' ^' : ' v') : ''));
      if (th.addEventListener) {
        th.addEventListener('click', function () { opts.onSort(k); });
      }
      head.appendChild(th);
    });
    head.appendChild(el(doc, 'th', null, 'refused'));
    table.appendChild(head);
    var body = el(doc, 'tbody', null);
    sortRows(rows, opts.sortKey, opts.sortDir).forEach(function (r) {
      var tr = el(doc, 'tr', opts.selectedSeq === r.seq ? 'selected' : null);
      SORT_KEYS.forEach(function (k) {
        var v = r[k];
        var text;
        if (k === 'ops') text = v.length ? v.join(' ') : '-';
        else if (k === 'hash') text = hex8(v);
        else if (v === null || v === undefined) text = '-';
        else if (typeof v === 'boolean') text = v ? 'yes' : 'no';
        else text = String(v);
        var td = el(doc, 'td', null, text);
        if (td.addEventListener) {
          td.addEventListener('click', function () { opts.onSelect(r.seq); });
        }
        tr.appendChild(td);
      });
      tr.appendChild(el(doc, 'td', r.refused_codes.length ? 'refused' : null,
        r.refused_codes.length ? r.refused_codes.join(' ') : '-'));
      body.appendChild(tr);
    });
    table.appendChild(body);
    host.appendChild(table);
    host.appendChild(el(doc, 'div', 'muted',
      model.rows.length + ' stage row(s) - one per pipeline.stage event that actually ran. A refused stage leaves no event; ' +
      'its code is in the refusals panel below.'));
  }

  function renderRefusals(doc, host, model) {
    clear(host);
    if (!model.calls.length) {
      host.appendChild(el(doc, 'div', 'muted',
        'this bundle carries no recorded receipts, so no refusal code is observable. Refusals leave no event in the room log; ' +
        'without the recorded receipts this page cannot name one, and will not guess.'));
      return;
    }
    var table = el(doc, 'table', 'sheet');
    var head = el(doc, 'tr', null);
    ['#', 'actor', 'action', 'stage', 'code', 'kernel message', 'http'].forEach(function (h) {
      head.appendChild(el(doc, 'th', null, h));
    });
    table.appendChild(head);
    var body = el(doc, 'tbody', null);
    model.calls.forEach(function (c) {
      var tr = el(doc, 'tr', c.ok ? null : 'refused');
      tr.appendChild(el(doc, 'td', null, c.n === null ? '-' : String(c.n)));
      tr.appendChild(el(doc, 'td', null, c.actor || '-'));
      tr.appendChild(el(doc, 'td', null, c.action || '-'));
      tr.appendChild(el(doc, 'td', null, c.stage || '-'));
      tr.appendChild(el(doc, 'td', c.ok ? null : 'refused', c.ok ? 'ok' : (c.code || '?')));
      tr.appendChild(el(doc, 'td', null, c.message || '-'));
      tr.appendChild(el(doc, 'td', null, c.http_status === null ? '-' : String(c.http_status)));
      body.appendChild(tr);
    });
    table.appendChild(body);
    host.appendChild(table);
    host.appendChild(el(doc, 'div', 'muted',
      'the recorded receipts of this session - the kernel\'s own answers. They are NOT hash-chained: a refusal leaves no event, ' +
      'so its code exists nowhere else. The bundle manifest pins their sha256.'));
  }

  function renderTimeline(doc, host, model, opts) {
    clear(host);
    var strip = el(doc, 'div', 'strip');
    model.frames.forEach(function (f, i) {
      var cell = el(doc, 'button', 'cell' + (i === opts.frameIndex ? ' current' : '') +
        (opts.selectedStage && f.stage === opts.selectedStage ? ' linked' : ''),
        'seq ' + f.seq + ' ' + (f.trigger || '-'));
      if (cell.addEventListener) {
        cell.addEventListener('click', function () { opts.onFrame(i); });
      }
      strip.appendChild(cell);
    });
    host.appendChild(strip);
  }

  function renderDetail(doc, host, model, opts) {
    clear(host);
    var frame = model.frames[opts.frameIndex] || null;
    var row = null;
    model.rows.forEach(function (r) { if (r.seq === opts.selectedSeq) row = r; });
    if (row) {
      host.appendChild(el(doc, 'div', 'detail-line', 'stage ' + row.stage + ' (' + row.index + '/' + row.of +
        ') at log seq ' + row.seq + ' - hash ' + hex8(row.hash)));
      host.appendChild(el(doc, 'div', 'detail-line', 'ops: ' + (row.ops.length ? row.ops.join(' ') : '-')));
      host.appendChild(el(doc, 'div', 'detail-line', 'gated=' + row.gated + ' latched=' + row.latched +
        ' latched_after=' + row.latched_after + (row.note ? (' - ' + row.note) : '')));
      if (row.refused_codes.length) {
        host.appendChild(el(doc, 'div', 'detail-line refused', 'refused before this stage ran: ' + row.refused_codes.join(' ')));
      }
      var link = frame && frame.stage === row.stage ? frame : null;
      if (link) {
        host.appendChild(el(doc, 'div', 'detail-line', 'the tape frame that follows this stage: seq ' + link.seq +
          ' (trigger ' + link.trigger + ', mcu.tick ' + link.tick + ')'));
      }
    }
    if (frame) {
      host.appendChild(el(doc, 'div', 'detail-line', 'tape frame seq ' + frame.seq + ' - ' + (frame.t || '-') +
        ' - trigger ' + (frame.trigger || '-') + (frame.stage ? (' - stage ' + frame.stage) : '')));
      var st = frame.stage;
      if (st) {
        var match = null;
        model.rows.forEach(function (r) { if (r.stage === st && match === null) match = r; });
        if (match) {
          host.appendChild(el(doc, 'div', 'detail-line', 'the log event for that stage: seq ' + match.seq +
            ' - hash ' + hex8(match.hash)));
        }
      }
    }
  }

  function render(doc, model, opts) {
    if (!doc) return null;
    var byId = function (id) { return doc.getElementById ? doc.getElementById(id) : null; };
    renderBanner(doc, byId('banner'), model);
    if (model.canDraw === false) {
      /* A chain that did not verify: the page draws nothing. */
      var vh = byId('visual');
      clear(vh);
      vh.appendChild(el(doc, 'div', 'banner-refuse',
        'REFUSED — nothing is drawn from a chain that did not verify.'));
      ['frame-readout', 'gap-note', 'stage-table', 'refusal-table', 'timeline', 'detail'].forEach(function (id) {
        var h = byId(id);
        clear(h);
        h.appendChild(el(doc, 'div', 'muted', 'not shown: the chain did not verify'));
      });
      var ph = byId('pose-caption');
      clear(ph);
      ph.appendChild(el(doc, 'div', 'caption',
        'the drawing is withheld: a pose with no verified chain behind it would be a guess.'));
      return model;
    }
    renderVisual(doc, byId('visual'), model, opts.frameIndex);
    renderFrameReadout(doc, byId('frame-readout'), model, opts.frameIndex);
    renderGapNote(doc, byId('gap-note'), model, opts.frameIndex);
    renderStageTable(doc, byId('stage-table'), model, opts);
    renderRefusals(doc, byId('refusal-table'), model);
    renderTimeline(doc, byId('timeline'), model, opts);
    renderDetail(doc, byId('detail'), model, opts);
    var pose = byId('pose-caption');
    if (pose) {
      clear(pose);
      pose.appendChild(el(doc, 'div', 'caption', 'SIM - the angle on each joint is a DRAWING of PWM duty ' +
        '(duty / 255 x the profile\'s declared span_deg), never an encoder reading.'));
      pose.appendChild(el(doc, 'div', 'caption', 'the link lengths are a page constant for legibility; the profile declares no ' +
        'kinematics, so no position, reach or trajectory is claimed. Between frames nothing is proven.'));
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
    var names = ['events.log', 'observations.jsonl', 'calls.jsonl', 'profile.json'];
    for (var i = 0; i < names.length; i++) {
      try {
        bundle.bytes[names[i]] = await fetchBytes(base + id + '/' + names[i]);
      } catch (e) {
        /* a bundle may legitimately carry no profile.json (a room with no zoo profile) */
      }
    }
    return bundle;
  }

  async function boot(opts) {
    opts = opts || {};
    var doc = opts.doc || (typeof document !== 'undefined' ? document : null);
    var base = (opts.basePath === undefined || opts.basePath === null) ? 'fixtures/' : opts.basePath;
    var fetchBytes = opts.fetchBytes || defaultFetchBytes;
    var state = {
      frameIndex: 0,
      sortKey: 'seq',
      sortDir: 'asc',
      filter: '',
      selectedSeq: null,
      selectedStage: null,
      timer: null
    };

    var index = JSON.parse(decodeText(await fetchBytes(base + 'index.json')));
    var bundles = Array.isArray(index.bundles) ? index.bundles : [];
    if (!bundles.length) throw new Error('no replay bundles in ' + base + 'index.json');
    var bundleId = opts.bundleId || bundles[0].id;

    var current = null;

    async function open(id) {
      var bundle = await loadBundle(base, id, fetchBytes);
      var model = await buildModel(bundle);
      current = model;
      state.frameIndex = 0;
      state.selectedSeq = null;
      state.selectedStage = null;
      state.filter = '';
      if (doc) {
        var picker = doc.getElementById ? doc.getElementById('bundle-picker') : null;
        if (picker) {
          clear(picker);
          bundles.forEach(function (b) {
            var opt = el(doc, 'option', null, b.label || b.id);
            opt.setAttribute('value', b.id);
            picker.appendChild(opt);
          });
          picker.value = id;
          if (picker.addEventListener) {
            picker.addEventListener('change', function () { open(picker.value); });
          }
        }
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
        var play = doc.getElementById ? doc.getElementById('play') : null;
        if (play && play.addEventListener) {
          play.addEventListener('click', function () { togglePlay(); });
        }
        var step = doc.getElementById ? doc.getElementById('step') : null;
        if (step && step.addEventListener) {
          step.addEventListener('click', function () { stepFrame(1); });
        }
      }
      draw();
      return model;
    }

    function draw() {
      render(doc, current, {
        frameIndex: state.frameIndex,
        sortKey: state.sortKey,
        sortDir: state.sortDir,
        filter: state.filter,
        selectedSeq: state.selectedSeq,
        onSort: function (key) {
          if (state.sortKey === key) state.sortDir = (state.sortDir === 'asc' ? 'desc' : 'asc');
          else { state.sortKey = key; state.sortDir = 'asc'; }
          draw();
        },
        onSelect: function (seq) {
          state.selectedSeq = seq;
          var row = null;
          current.rows.forEach(function (r) { if (r.seq === seq) row = r; });
          state.selectedStage = row ? row.stage : null;
          var idx = -1;
          if (row) {
            current.frames.forEach(function (f, i) {
              if (f.trigger === 'stage' && f.stage === row.stage) idx = i;
            });
            if (idx < 0) {
              current.frames.forEach(function (f, i) {
                if (f.trigger === 'stage' && f.stage === row.stage) idx = i;
              });
            }
          }
          if (idx >= 0) state.frameIndex = idx;
          draw();
        },
        onFrame: function (i) {
          state.frameIndex = i;
          var f = current.frames[i];
          state.selectedStage = f && f.stage ? f.stage : null;
          draw();
        }
      });
    }

    function togglePlay() {
      if (state.timer) {
        clearInterval(state.timer);
        state.timer = null;
        return;
      }
      state.timer = setInterval(function () {
        if (!current || !current.frames.length) return;
        state.frameIndex = (state.frameIndex + 1) % current.frames.length;
        draw();
      }, 900);
    }

    function stepFrame(d) {
      if (!current || !current.frames.length) return;
      state.frameIndex = Math.max(0, Math.min(current.frames.length - 1, state.frameIndex + d));
      draw();
    }

    var current = await open(bundleId);
    return {
      model: current,
      state: state,
      open: open,
      render: function () { draw(); }
    };
  }

  return {
    VERSION: VERSION,
    SVG_NS: SVG_NS,
    DUTY_MAX: DUTY_MAX,
    readProfile: readProfile,
    deriveStageRows: deriveStageRows,
    deriveFrames: deriveFrames,
    deriveGaps: deriveGaps,
    deriveCalls: deriveCalls,
    annotateRefusals: annotateRefusals,
    buildModel: buildModel,
    canonicalSummary: canonicalSummary,
    render: render,
    loadBundle: loadBundle,
    boot: boot,
    toBytes: toBytes,
    decodeText: decodeText,
    parseJsonBytes: parseJsonBytes,
    parseJsonl: parseJsonl
  };
});