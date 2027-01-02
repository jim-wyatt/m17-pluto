'use strict';
// Read only: asks for the status once a second and shows it.
const $ = id => document.getElementById(id);

let timer, busy, data, day;
let since = 0, lastOk = 0, failed = '', advice = '', stalled = false, restarted = 0, boot = 0, seen = 0;
const started = Date.now();
const shown = {};
const DOCS = 'https://github.com/jim-wyatt/m17-pluto/blob/main/';

// What to try first: heading of docs/troubleshooting.md, name of the link, one sentence.
const TRY = {
  radio: ['the-radio', 'Radio help', 'First close other programs that use the radio, then check the Pluto’s cable or the SX1255 board’s 40 pins.'],
  unanswered: ['reflector-no-answer-from--still-trying-', 'Reflector help', 'Check your network and the reflector’s address. If the hotspot runs on a Pluto, first check that m17-tunnel runs on the computer it is plugged into.'],
  lost: ['reflector-link-lost--trying-again', 'Reflector help', 'It tries again by itself; if this stays, first check your network, and m17-tunnel if the hotspot runs on the Pluto.'],
  rejected: ['reflector--refused-the-link-check-the-module-', 'Reflector help', 'Check the module, and whether your callsign is allowed there.'],
  refused: ['tx-transmitting-is-refused-until-the-transmit-watchdog-passes-a-check-', 'Transmitter help', 'Find “transmitting is refused” in the log. That line says why, and whether a new start is needed.'],
  guard: ['guard--or-tx--has-to-wait-', 'Guard help', 'The sentence above says why. The help explains a word in brackets.'],
  resting: ['tx-end--cut-off-after-10-minutes-on-the-air-in-15', 'Resting help', 'Just wait; if this happens often, the reflector module may be too busy.'],
  contact: ['no-contact-with-the-hotspot', 'Help', 'Check that the hotspot still runs, then the cable, network or ssh connection to it.'],
  stalled: ['the-hotspot-is-not-responding', 'Help', 'If this stays, restart the hotspot.'],
  password: ['the-hotspot-wants-the-password-reload-this-page', 'Help', 'The user name is m17, and the password is in hotspot.toml.'],
  answer: ['the-hotspot-sent-an-answer-this-page-does-not-understand', 'Help', 'Reload this page. If this stays, please report it.'],
  tries: ['the-hotspot-wants-the-password-reload-this-page', 'Help', 'Wait a few seconds, then reload this page.'],
};
// Starts of log lines that tell of a fault, and what is none although it starts so.
// What a stranger sends follows "RF:", "NET:" or "TX: CALLSIGN", so it cannot pose as one.
const FAULTS = ['radio: ', 'reflector: no answer', 'reflector: link lost', 'web: ', 'guard: ', 'hotspot: ', 'recording: '];
const NO_FAULTS = ['radio: ready', 'radio: try ', 'radio: the hotspot may not', 'web: page on', 'guard: all is well',
  'recording: playing', 'TX: end, ', 'TX: rested', 'TX: on the air for', 'TX: the radio transmits', 'TX: writing to',
  'TX: the transmit watchdog works', 'TX: the packet from'];
// After "TX: " a fault goes on in small letters, or is about a setting of the Pluto. A callsign has neither.
const TX_FAULT = /^TX: ([a-z]|\/dev|SX1255_|TX (gain|LO (is|powerdown)) )/;
const isFault = t => ((FAULTS.some(f => t.startsWith(f)) || TX_FAULT.test(t)) && !NO_FAULTS.some(f => t.startsWith(f)) &&
  !t.includes(', listening on ') && t !== 'recording: finished') ||
  (t.startsWith('reflector: ') && t.includes(' refused the link: '));

function link(url, label) {
  const a = el('a', '', label);
  a.href = DOCS + url;
  a.target = '_blank';
  a.rel = 'noreferrer';
  return a;
}
// A row of `show` with the sentence and the link of a state.
const tip = name => [TRY[name][2], 'sub', 'docs/troubleshooting.md#' + TRY[name][0], TRY[name][1]];

// Text only ever goes in as text nodes, never as markup.
function el(tag, cls, ...kids) {
  const e = tag === 'svg' || tag === 'rect'
    ? document.createElementNS('http://www.w3.org/2000/svg', tag)
    : document.createElement(tag);
  if (cls) e.setAttribute('class', cls);
  e.append(...kids.filter(k => k != null && k !== ''));
  return e;
}

// Fills an element, if `key` differs from what it was filled for.
function put(id, key, make) {
  key = JSON.stringify(key);
  if (shown[id] === key) return;
  shown[id] = key;
  $(id).replaceChildren(...make());
}

// Shows rows of [text, class, link, its name] as paragraphs.
const show = (id, rows) => put(id, rows, () => rows.map(([text, cls, url, label]) =>
  el('p', cls || 'sub', text, url && ' ', url && link(url, label))));

const time = ms => new Date(ms).toLocaleTimeString();
// With the date, if it is not today.
function when(ms) {
  const d = new Date(ms);
  return (d.toDateString() === new Date().toDateString() ? '' : d.toLocaleDateString() + ' ') + time(ms);
}
const at = t => when(boot + t);
const num = (v, unit, digits = 0) => v == null ? 'unknown' : v.toFixed(digits) + '\u00a0' + unit;
const plural = (n, word) => n + ' ' + word + (n === 1 ? '' : 's');
const mhz = hz => (hz / 1e6).toFixed(4) + '\u00a0MHz';

function span(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return s + ' s';
  const m = Math.floor(s / 60);
  if (m < 60) return m + ' min ' + s % 60 + ' s';
  return Math.floor(m / 60) + ' h ' + m % 60 + ' min';
}

const route = x => ' → ' + (x.dst || 'unknown');
const fate = x => (x.fate || '').replace(/^[,:] */, '');
const percent = x => (x.frames ? 100 * (x.lost || 0) / x.frames : 0).toFixed(1) + '\u00a0%';
const lostOf = (x, net) => (x.lost || 0) + ' of ' + plural(x.frames || 0, 'frame') + (net ? ' missing' : ' lost');
// A frequency in Hz, with its sign if it is an offset.
function hz(v, signed) {
  if (v == null) return 'not measured';
  const n = Math.round(v);
  return (signed && n ? (n < 0 ? '−' : '+') : '') + Math.abs(n) + '\u00a0Hz';
}

const POINTS = ['north', 'northeast', 'east', 'southeast', 'south', 'southwest', 'west', 'northwest'];

// Where a station says it is.
function place(p) {
  const side = (v, plus, minus) => Math.abs(v).toFixed(4) + '°\u00a0' + (v < 0 ? minus : plus);
  return ['Position ' + side(p.latitude, 'N', 'S') + ', ' + side(p.longitude, 'E', 'W'),
    p.altitude_m != null && 'altitude ' + num(p.altitude_m, 'm'),
    p.speed_kmh > 0 && num(p.speed_kmh, 'km/h') + ' ' + POINTS[Math.round((p.bearing || 0) / 45) % 8],
  ].filter(Boolean).join(' · ');
}

// The channel access number and the kind of stream, if they are not the usual ones.
const unusual = x => [x.can ? 'CAN ' + x.can : '', x.packet || x.kind === 'voice' ? '' : x.kind || ''];

// A text may run in either direction, whatever is around it.
const said = text => el('p', 'msg', el('bdi', '', text));

// What a station sends next to its voice.
const extras = x => [x.text && said(x.text), x.position && el('p', 'sub', place(x.position))].filter(Boolean);

// A scale from `lo` to `hi` with a mark at the value. `fill` draws a bar from
// the left instead, and no tick in the middle.
function meter(name, text, value, lo, hi, ends, fill) {
  const svg = el('svg');
  svg.setAttribute('viewBox', '0 0 200 12');
  svg.setAttribute('preserveAspectRatio', 'none');
  svg.setAttribute('aria-hidden', 'true');
  const rect = (cls, x, y, w, h) => {
    const r = el('rect', cls);
    for (const [k, v] of [['x', x], ['y', y], ['width', w], ['height', h]]) r.setAttribute(k, v);
    svg.append(r);
  };
  rect('track', 0, 5, 200, 2);
  if (!fill) rect('nom', 99.5, 0, 1, 12);
  if (value != null) {
    const x = 200 * Math.min(1, Math.max(0, (value - lo) / (hi - lo)));
    if (fill) rect('at', 0, 2, x, 8);
    else rect('at', Math.min(196, Math.max(0, x - 2)), 0, 4, 12);
  }
  return el('div', 'meter', el('p', 'k', name), el('p', 'v', text), svg,
    el('p', 'ends', ...ends.map(t => el('span', '', t))));
}

function talkNodes(d) {
  const out = [];
  for (const [x, net] of [[d.rf, false], [d.net, true]]) {
    if (!x) continue;
    const meters = [meter(lostOf(x, net), percent(x), x.frames ? 100 * (x.lost || 0) / x.frames : 0,
      0, 10, ['0', '10\u00a0% or more'], true)];
    if (!net) {
      meters.push(
        meter('Carrier offset', hz(x.offset_hz, true), x.offset_hz, -1000, 1000, ['−1 kHz', '0', '+1 kHz']),
        meter('Deviation', hz(x.deviation_hz), x.deviation_hz, 1800, 3000, ['1800', 'nominal 2400', '3000']));
    }
    out.push(el('div', net ? 'talk net' : 'talk rf',
      el('div', '',
        el('p', 'tag', net ? 'Talking, from the reflector'
          : x.packet ? 'Sending a packet, heard on the radio' : 'Talking, heard on the radio'),
        el('p', 'cs', x.src || 'unknown', el('span', '', route(x))),
        el('p', 'to', ['for ' + span(d.uptime_ms - x.start_ms), ...unusual(x), fate(x)].filter(Boolean).join(' · ')),
        ...extras(x)),
      el('div', 'meters', ...meters)));
  }
  if (out.length) return out;
  const last = d.heard[0];
  return [el('div', 'talk idle', el('div', '',
    el('p', 'cs', 'Nobody is talking'),
    el('p', 'to', (d.radio.state === 'up'
      ? 'Listening on ' + mhz(d.radio.frequency_hz) + '.'
      : 'The radio is down, so nothing is heard on ' + mhz(d.radio.frequency_hz) + '.') +
      (last ? ' Last heard: ' + (last.src || 'unknown') + ' at ' + at(last.start_ms) + '.' : ''))))];
}

const LINK = {
  linking: 'Linking…',
  linked: 'Linked',
  unanswered: 'No answer from the reflector',
  lost: 'Link lost',
  rejected: 'Link refused by the reflector',
};

function linkRows(l, now) {
  if (!l) return [['No reflector', 'big off'], ['None is configured: the hotspot only listens to the radio.']];
  const rows = [
    [LINK[l.state] || l.state, l.state === 'linked' ? 'big' : 'big warn'],
    [l.target + ', module ' + l.module + (l.listen_only ? ', listen only' : '')],
  ];
  if (TRY[l.state]) rows.push(tip(l.state));
  if (l.state === 'rejected') {
    rows.push([l.next_try_ms > now ? 'Next try at ' + at(l.next_try_ms) : 'Trying again now']);
  }
  if (l.since_ms != null) rows.push(['Since ' + at(l.since_ms)]);
  const d = l.dropped || {};
  if (d.invalid || d.frames || d.overflow) {
    rows.push([`Dropped: ${d.invalid} invalid packets, ${d.frames} frames, ${d.overflow} overflowed`]);
  }
  return rows;
}

function radioRows(r) {
  const up = r.state === 'up';
  const rows = [[up ? 'Radio up' : r.state === 'down' ? 'Radio DOWN' : 'Radio: ' + (r.state || 'unknown'), up ? 'big' : 'big warn']];
  if (r.detail) rows.push([r.detail]);
  // Not in the first moments, before the radio was tried.
  if (r.state === 'down' && r.detail !== 'not connected yet') rows.push(tip('radio'));
  rows.push([r.overruns ? plural(r.overruns, 'receive overrun') + ' since start' : 'No receive overruns']);
  return rows;
}

const onAir = t => t.on_air && t.mode !== 'file';

// What the transmit guard of a board complains about, if it has one.
const guardRows = t => t.guard ? [['The board\'s transmit guard: ' + t.guard + '.'], tip('guard')] : [];

function txRows(t) {
  return [...stateRows(t), ...guardRows(t)];
}

function stateRows(t) {
  const who = t.who ? ': ' + t.who : '';
  const from = t.since_ms != null ? [['Since ' + at(t.since_ms)]] : [];
  if (t.mode === 'file') {
    return [['Transmitter off', 'big off'], [t.on_air
      ? 'Writing a transmission to a file' + who + '. Nothing goes on the air.'
      : 'Set to write to a file instead of the radio.'], ...from];
  }
  if (t.on_air) return [['On the air' + who, 'big on'], ...from];
  if (t.refused) {
    return [['Transmitting refused', 'big warn'], ['This stops only sending, not receiving.'],
      ...(t.guard ? [] : [['Most often the hotspot checks again by itself. With an SX1255 board this is normal ' +
        'for about 11 seconds after a start.'], tip('refused')])];
  }
  if (t.resting) {
    return [['Transmitter resting', 'big warn'],
      ['It was on the air for 10 of the last 15 minutes, which is the limit.'],
      ['It can send again after 6 minutes at most. This stops only sending.'], tip('resting')];
  }
  if (t.mode === 'off') {
    return [['Transmitter off', 'big off'], ['The hotspot only receives, because it was started without --transmit.'],
      ['', 'sub', 'README.md#transmitting', 'Read this before you transmit'],
      ['Then first set enabled = true under [transmit] in hotspot.toml, if it is not.'],
      ['After that, add --transmit where the hotspot is started. On a Pluto that is the end of its line in /mnt/jffs2/autorun.sh.']];
  }
  return [['Not on the air', 'big'], ['Transmitter enabled, waiting.']];
}

// The band over everything else. Without news it says what was, not what is.
function air() {
  const t = data && data.tx;
  const on = !!t && onAir(t);
  $('air').hidden = !on;
  if (!on) return put('air', '', () => []);
  const rows = [failed ? 'WAS ON THE AIR' : 'ON THE AIR', [
    t.who && 'sending ' + t.who,
    t.since_ms != null && 'since ' + at(t.since_ms),
    stalled ? 'when it stopped responding' : failed ? 'when contact was lost' : t.since_ms != null && span(data.uptime_ms - t.since_ms),
  ].filter(Boolean).join(' · ')];
  put('air', rows, () => [el('b', '', rows[0]), rows[1]]);
}

// What came with it, and what became of it.
function noteNodes(x) {
  const p = x.packet;
  const facts = (...first) => [...first, ...unusual(x), fate(x)].filter(Boolean).join(' · ');
  if (!p) return [...extras(x), facts() && el('p', x.text || x.position ? 'sub' : '', facts())].filter(Boolean);
  const what = p.text != null ? 'Text message' : p.kind ? 'Packet: ' + p.kind : 'Packet';
  const size = p.bytes == null ? '' : plural(p.bytes, 'byte');
  return [
    p.text != null && said(p.text || '(empty)'),
    ...extras(x),
    el('p', 'sub', facts(what, size)),
  ].filter(Boolean);
}

const COLUMNS = ['Time', 'Station', 'Heard', 'Length', 'Lost', 'Offset', 'Deviation', 'Note'];

// A table that stays one for screen readers when the phone layout unstacks it.
function heardNodes(list) {
  const kept = el('p', 'sub', 'The last 20 since the hotspot started, ' + when(boot) +
    '. Times are by this computer’s clock.');
  if (!list.length) return [kept, el('p', 'sub', 'Nobody heard yet')];
  const as = (role, e) => (e.setAttribute('role', role), e);
  const cell = (i, cls, ...kids) => {
    const td = as('cell', el('td', cls, ...kids));
    td.dataset.l = COLUMNS[i];
    return td;
  };
  const rows = list.map(x => {
    const net = x.origin === 'net';
    const none = () => {
      const s = el('span', '', '—');
      s.setAttribute('aria-label', 'not measured');
      return s;
    };
    // It comes in one piece, so there is nothing to measure.
    const whole = net && x.packet;
    return as('row', el('tr', '',
      cell(0, 'tm', at(x.start_ms)),
      cell(1, 'st', (x.src || 'unknown') + route(x)),
      cell(2, 'via', el('span', net ? 'net' : '', net ? 'Reflector' : 'Radio')),
      cell(3, whole ? 'n na' : 'n lab', whole ? none() : x.packet ? num(x.duration_ms / 1000, 's', 1) : span(x.duration_ms)),
      whole ? cell(4, 'n na', none())
        : cell(4, 'n lab', percent(x), el('small', '', ' ' + (x.lost || 0) + ' of ' + (x.frames || 0))),
      cell(5, net ? 'n na' : 'n lab', net ? none() : hz(x.offset_hz, true)),
      cell(6, net ? 'n na' : 'n lab', net ? none() : hz(x.deviation_hz)),
      cell(7, 'note', ...noteNodes(x))));
  });
  const head = as('row', el('tr', '', ...COLUMNS.map((c, i) =>
    as('columnheader', el('th', i > 2 && i < 7 ? 'n' : '', c)))));
  return [kept, as('table', el('table', '',
    as('rowgroup', el('thead', '', head)), as('rowgroup', el('tbody', '', ...rows))))];
}

function loadText(l) {
  return 'CPU, all cores: hotspot ' + num(l.cpu_percent, '%') +
    ', whole system ' + num(l.system_percent, '%') +
    ' · load average ' + (l.load1 == null ? 'unknown' : l.load1.toFixed(2)) +
    ' · free memory ' + num(l.mem_free_kb == null ? null : l.mem_free_kb / 1024, 'MB');
}

function addLog(log) {
  const list = $('log');
  if (!since) list.replaceChildren();
  list.querySelector('.none')?.remove();
  for (const line of log.lines) {
    if (line.n < since) continue;
    list.prepend(el('li', isFault(line.text) ? 'bad' : '', at(line.t_ms) + '  ' + line.text));
  }
  while (list.children.length > 100) list.lastChild.remove();
  const n = list.children.length;
  if (!n) list.append(el('li', 'none', 'Nothing logged yet.'));
  $('lines').textContent = n ? plural(n, 'line') + ', newest first' : 'empty';
  since = log.next;
}

function render(d) {
  const now = Date.now();
  // The hotspot has no clock: it counts from its start, we add our own time.
  const start = now - d.uptime_ms;
  // A restart: its count went back, or fell far behind ours.
  const again = data && (d.uptime_ms < data.uptime_ms || d.log.next < since ||
    d.uptime_ms - data.uptime_ms < performance.now() - seen - 10000);
  if (again || !boot || Math.abs(start - boot) > 2000) boot = start;
  seen = performance.now();

  const talk = talkNodes(d), heard = heardNodes(d.heard);
  const rows = [linkRows(d.link, d.uptime_ms), radioRows(d.radio), txRows(d.tx)];
  let about = 'Version ' + d.version + ' · running ' + span(d.uptime_ms);
  if (d.reports_dropped) about += ' · ' + d.reports_dropped + ' reports missed, figures may be off';
  if (again) restarted = now;
  if (restarted) about += ' · restarted, noticed at ' + time(restarted);
  // Nothing above changed the page: an answer that cannot be shown leaves it whole.
  data = d;
  $('main').hidden = false;
  $('call').textContent = d.callsign;
  $('freq').textContent = mhz(d.radio.frequency_hz);
  $('about').textContent = about;
  put('talk', [d.rf, d.net, d.uptime_ms, d.radio.state, d.heard[0], boot], () => talk);
  show('link', rows[0]);
  show('radio', rows[1]);
  show('tx', rows[2]);
  put('heard', [d.heard, boot, new Date().toDateString()], () => heard);
  $('load').textContent = loadText(d.load);
  if (again) {
    // Ask for the new log from its beginning next time.
    since = 0;
    $('log').replaceChildren();
  } else {
    addLog(d.log);
  }
}

// Read out by screen readers, so only changes of state, without any counting.
function announce() {
  const d = data;
  const text = failed || !d ? failed : [
    'Link: ' + (d.link ? LINK[d.link.state] || d.link.state : 'none'),
    d.rf ? d.rf.src + (d.rf.packet ? ' sending a packet' : ' talking') + ' on the radio' : '',
    d.net ? d.net.src + ' talking from the reflector' : '',
    'Radio ' + d.radio.state,
    onAir(d.tx) ? 'Transmitter on the air' : d.tx.refused ? 'Transmitting refused' : d.tx.resting ? 'Transmitter resting' : 'Transmitter off the air',
  ].filter(Boolean).join('. ');
  if ($('say').textContent !== text) $('say').textContent = text;
}

// The log and the present state as text, for a bug report.
function report() {
  const box = id => [...$(id).children].map(p => p.firstChild?.textContent.trim()).filter(Boolean).join('\n');
  return ['M17 hotspot report, ' + new Date().toLocaleString(), $('call').textContent + ' ' + $('freq').textContent,
    $('about').textContent, $('news').textContent, 'Reflector:', box('link'), 'Radio:', box('radio'),
    'Transmitter:', box('tx'), 'Log, newest first:',
    ...[...$('log').children].map(li => (li.className === 'bad' ? '▲ ' : '') + li.textContent),
  ].filter(Boolean).join('\n');
}

// Without https the new way to copy is missing, so the old one comes first. The text is shown too.
async function copy() {
  const area = $('copy');
  area.value = report();
  area.hidden = false;
  area.focus();
  area.select();
  let done = 'Copied.';
  if (!document.execCommand('copy')) {
    try {
      await navigator.clipboard.writeText(area.value);
    } catch {
      done = 'Selected. Copy it with Ctrl+C, or hold your finger on it.';
    }
  }
  $('copied').textContent = done;
}

function banner() {
  let text = '';
  if (failed) {
    text = failed + ' No news for ' + span(Date.now() - (lastOk || started)) + '.';
    if (lastOk) text += ' What is shown below is from ' + time(lastOk) + '.';
  } else if (!data) {
    text = 'Connecting…';
  }
  $('alert').hidden = !text;
  $('news').textContent = text;
  const why = failed && advice;
  put('fix', why, () => why ? [TRY[why][2] + ' ', link('docs/troubleshooting.md#' + TRY[why][0], TRY[why][1])] : []);
  document.body.classList.toggle('stale', !!failed);
  air();
  // A hidden page does not ask, so it cannot tell.
  document.title = (document.hidden ? 'Paused · ' : '') + (data ? (onAir(data.tx) && !failed && !document.hidden ? 'ON AIR · ' : '') + data.callsign + ' · ' : '') + 'M17 hotspot';
}

async function poll() {
  clearTimeout(timer);
  if (busy || document.hidden) return;
  busy = true;
  // Kept until the end, so that the banner stays as it is while this asks.
  let wait = 1000, hint = '', stuck = false;
  // On a new day the log is asked for anew, so that yesterday's lines get their date.
  const today = new Date().toDateString();
  if (day !== today) [day, since] = [today, 0];
  try {
    const r = await fetch('api/status?since=' + since, { cache: 'no-store', signal: AbortSignal.timeout(5000) });
    if (r.status === 401) {
      // Asking often with a wrong password would lock out a right one.
      wait = 10000;
      failed = 'The hotspot wants the password: reload this page.';
      hint = 'password';
    } else if (r.status === 429) {
      wait = 10000;
      failed = 'Too many wrong passwords were tried. Waiting.';
      hint = 'tries';
    } else if (!r.ok) {
      failed = 'The hotspot answered with error ' + r.status + '.';
      hint = 'answer';
    } else {
      const d = await r.json();
      // The page is served apart from the main loop, which does the work.
      const age = d.loop_age_ms || 0;
      if (d.v !== 1) {
        failed = 'The hotspot’s answer has a version this page does not know.';
        hint = 'answer';
      } else {
        try {
          // While it stands still, what was shown last stays.
          if (age <= 2000 || !data) render(d);
        } catch {
          throw new SyntaxError();
        }
        stuck = age > 2000;
        lastOk = Date.now() - (stuck ? age : 0);
        failed = stuck ? 'The hotspot is not responding.' : '';
        if (stuck) hint = 'stalled';
      }
    }
  } catch (e) {
    failed = e.name === 'TypeError' || e.name === 'TimeoutError'
      ? 'No contact with the hotspot.'
      : 'The hotspot sent an answer this page does not understand.';
    hint = 'answer';
    if (e.name === 'TypeError' || e.name === 'TimeoutError') hint = 'contact';
  }
  busy = false;
  [advice, stalled] = [hint, stuck];
  banner();
  announce();
  if (!document.hidden) timer = setTimeout(poll, wait);
}

document.addEventListener('visibilitychange', () => { banner(); poll(); });
setInterval(() => { if (failed) banner(); }, 1000);
$('report').addEventListener('click', copy);
poll();
