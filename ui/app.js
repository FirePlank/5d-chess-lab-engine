// The window: shows the app's state (from the Rust side's `state` events) and sends the
// user's changes back as commands.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (s) => document.querySelector(s);
let snap = null;
let dismissed = new Set();
let busyAction = null;

function fmtNum(n) {
  if (!n) return '-';
  if (n >= 1e9) return (n / 1e9).toFixed(1) + ' G';
  if (n >= 1e6) return (n / 1e6).toFixed(1) + ' M';
  if (n >= 1e3) return Math.round(n / 1e3) + ' k';
  return String(n);
}
function fmtBytes(n) {
  if (n >= 1 << 20) return (n / (1 << 20)).toFixed(1) + ' MB';
  return Math.round(n / 1024) + ' KB';
}
function fmtMem(mb) { return mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`; }

function toast(text) {
  const t = $('#toast');
  t.textContent = text;
  t.classList.remove('hidden');
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add('hidden'), 2600);
}

async function run(cmd, args) {
  try {
    const r = await invoke(cmd, args);
    if (r && r.config) render(r);
    return r;
  } catch (e) {
    toast(String(e));
    return null;
  }
}

/** The headline, its detail and the dot's colour for the current state. */
function headline(st) {
  if (st.download) {
    const pct = st.download.total ? Math.floor((st.download.done / st.download.total) * 100) : 0;
    return ['busy', `Downloading ${st.download.label}`, `${pct}% of ${fmtBytes(st.download.total)}`];
  }
  if (st.engine === 'missing') {
    return st.engineError
      ? ['bad', 'Could not download Kairos', st.engineError + ' Trying again in a moment.']
      : ['busy', 'Getting Kairos', 'Looking up the latest release'];
  }
  if (st.engine === 'failed') return ['bad', 'The engine is not running', st.engineError || ''];
  if (st.relay === 'offline') return ['bad', 'Offline', (st.relayError || 'No connection') + '. Trying again.'];
  if (st.relay === 'connecting' || st.engine === 'starting') return ['', 'Connecting', 'Reaching 5D Chess Lab'];
  if (st.engine === 'searching') {
    const s = st.search || {};
    if (s.game) return ['busy', 'Playing a game', 'Kairos is thinking about its move'];
    return ['busy', 'Analysing', s.depth ? `Depth ${s.depth} · ${fmtNum(s.nps)} nodes/s` : 'Starting the search'];
  }
  if (st.pages > 0) {
    return ['good', 'Connected', `The analysis board is open in ${st.pages === 1 ? 'one tab' : `${st.pages} tabs`}`];
  }
  return ['good', 'Ready', 'Click Connect, or open the analysis board where you connected before'];
}

function renderBars(s) {
  const st = s.status;
  const bars = [];
  if (st.appUpdate && !dismissed.has('app:' + st.appUpdate)) {
    bars.push({ key: 'app:' + st.appUpdate, text: `Version ${st.appUpdate} of this app is available.`, action: 'Update and restart', cmd: 'update_app' });
  }
  if (st.engineUpdate && !s.config.enginePath && !dismissed.has('engine:' + st.engineUpdate)) {
    bars.push({ key: 'engine:' + st.engineUpdate, text: `Kairos ${st.engineUpdate} is available.`, action: 'Update engine', cmd: 'update_engine' });
  }
  if (st.updateError && !st.download && !dismissed.has('err:' + st.updateError) && st.engine !== 'missing') {
    bars.push({ key: 'err:' + st.updateError, cls: 'warn', text: st.updateError });
  }
  const box = $('#bars');
  box.replaceChildren(...bars.map((b) => {
    const row = document.createElement('div');
    row.className = 'bar' + (b.cls ? ' ' + b.cls : '');
    const text = document.createElement('span');
    text.textContent = b.text;
    row.append(text);
    if (b.cmd) {
      const btn = document.createElement('button');
      btn.className = 'btn primary';
      btn.textContent = busyAction === b.cmd ? 'Updating…' : b.action;
      btn.disabled = !!busyAction || !!st.download;
      btn.onclick = async () => {
        busyAction = b.cmd;
        renderBars(snap);
        await run(b.cmd);
        busyAction = null;
        if (snap) renderBars(snap);
      };
      row.append(btn);
    }
    const x = document.createElement('button');
    x.className = 'x';
    x.title = 'Dismiss';
    x.textContent = '×';
    x.onclick = () => { dismissed.add(b.key); renderBars(snap); };
    row.append(x);
    return row;
  }));
}

function render(s) {
  snap = s;
  const st = s.status;
  $('#app-version').textContent = `Version ${s.appVersion}`;
  const [cls, head, detail] = headline(st);
  $('#dot').className = 'dot' + (cls ? ' ' + cls : '');
  $('#headline').textContent = head;
  $('#detail').textContent = detail;
  const prog = $('#progress');
  prog.classList.toggle('hidden', !st.download);
  $('#retry').classList.toggle('hidden', !(st.engine === 'missing' && st.engineError && !st.download));
  if (st.download) $('#progress-bar').style.width = `${st.download.total ? (st.download.done / st.download.total) * 100 : 0}%`;
  renderBars(s);

  // The search.
  const live = st.engine === 'searching' && st.search;
  $('#live').classList.toggle('hidden', !live);
  if (live) {
    const v = st.search;
    $('#s-depth').textContent = v.depth || '-';
    $('#s-nps').textContent = v.nps ? fmtNum(v.nps) + '/s' : '-';
    $('#s-nodes').textContent = fmtNum(v.nodes);
    $('#s-lines').textContent = v.multipv || 1;
    // In a game against Kairos its line would give the game away: only the effort shows.
    $('#live-title').textContent = v.game ? 'Thinking' : 'Analysing';
    $('#s-pv').textContent = v.game ? '' : v.pv || '';
    $('#s-pv').title = v.game ? '' : v.pv || '';
    $('#s-pv').classList.toggle('hidden', !!v.game);
  }

  // The engine and its limits.
  $('#engine-name').textContent = st.engineName || 'Kairos';
  const build = $('#engine-build');
  build.textContent = st.engineBuild || '';
  build.classList.toggle('custom', st.engineBuild === 'custom');
  build.title = st.engineBuild === 'AVX2' ? 'The fast build for processors with AVX2'
    : st.engineBuild === 'compatible' ? 'The build for processors without AVX2' : '';
  const threads = $('#threads');
  threads.max = String(s.cores);
  if (document.activeElement !== threads) threads.value = String(s.config.maxThreads);
  $('#threads-v').textContent = threads.value;
  const hash = $('#hash');
  if (!hash.options.length || hash.dataset.limit !== String(s.maxHashLimit)) {
    hash.replaceChildren();
    for (let mb = 64; mb <= s.maxHashLimit; mb *= 2) hash.append(new Option(fmtMem(mb), String(mb)));
    hash.dataset.limit = String(s.maxHashLimit);
  }
  if (document.activeElement !== hash) hash.value = String(s.config.maxHash);
  const name = $('#name');
  if (document.activeElement !== name) name.value = s.config.name;

  $('#autostart').checked = !!s.autostart;
  const custom = !!s.config.enginePath;
  $('#custom-text').textContent = custom ? s.config.enginePath : 'Run your own 5DUCI engine instead of the downloaded Kairos.';
  $('#use-kairos').classList.toggle('hidden', !custom);
}

$('#connect').onclick = () => run('connect');
$('#retry').onclick = async () => {
  $('#retry').disabled = true;
  await run('check_updates');
  $('#retry').disabled = false;
};
$('#copy').onclick = async () => {
  if (!snap) return;
  try {
    await navigator.clipboard.writeText(snap.connectUrl);
    toast('Link copied. It works like a password: share it only with yourself.');
  } catch (e) {
    toast('Could not copy the link');
  }
};
$('#threads').oninput = () => { $('#threads-v').textContent = $('#threads').value; };
$('#threads').onchange = () => run('set_settings', { maxThreads: Number($('#threads').value) });
$('#hash').onchange = () => run('set_settings', { maxHash: Number($('#hash').value) });
$('#name').onchange = () => run('set_settings', { name: $('#name').value });
$('#name').onkeydown = (e) => { if (e.key === 'Enter') e.target.blur(); };
$('#autostart').onchange = () => run('set_autostart', { on: $('#autostart').checked });
$('#choose').onclick = () => run('choose_engine');
$('#use-kairos').onclick = () => run('use_kairos');
$('#check').onclick = async () => {
  $('#check').disabled = true;
  await run('check_updates');
  $('#check').disabled = false;
  const st = snap && snap.status;
  if (st && !st.appUpdate && !st.engineUpdate && !st.updateError) toast('Everything is up to date');
};
$('#new-id').onclick = async () => {
  const r = await run('new_id');
  if (r) toast('Disconnected. Click Connect to use this engine in a browser again.');
};
for (const b of document.querySelectorAll('footer .link')) b.onclick = () => run('open_url', { url: b.dataset.url });

listen('state', (e) => render(e.payload));
run('snapshot');
