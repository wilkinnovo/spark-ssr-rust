// Framework-owned absolute countdowns. No requests or application JS.
const selector = 'time[data-spark-countdown]';
let timer;
const localFormat = new Intl.DateTimeFormat(undefined, {
  month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit',
});

function stop() {
  clearTimeout(timer);
  timer = undefined;
}

function format(seconds, units) {
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  const remainder = seconds % 60;
  if (units) {
    return hours + 'h ' + String(minutes).padStart(2, '0') + 'm '
      + String(remainder).padStart(2, '0') + 's';
  }
  return [hours, minutes, remainder]
    .map(value => String(value).padStart(2, '0'))
    .join(':');
}

function syncLocal() {
  for (const node of document.querySelectorAll('time[data-spark-countdown-local]')) {
    const raw = node.getAttribute('data-spark-countdown-local');
    if (!/^\d{1,15}$/.test(raw || '')) continue;
    const deadline = Number(raw);
    if (!Number.isSafeInteger(deadline) || deadline <= 0) continue;
    const label = localFormat.format(deadline);
    if (node.textContent !== label) node.textContent = label;
  }
}

function sync() {
  syncLocal();
  update();
}

function update() {
  stop();
  const now = Date.now();
  let next = Infinity;

  for (const node of document.querySelectorAll(selector)) {
    const raw = node.getAttribute('data-spark-countdown');
    if (!/^\d{1,15}$/.test(raw || '')) continue;
    const deadline = Number(raw);
    if (!Number.isSafeInteger(deadline) || deadline <= 0) continue;

    const remaining = Math.max(0, Math.ceil((deadline - now) / 1000));
    const state = remaining ? 'running' : 'expired';
    const units = node.dataset.sparkCountdownFormat === 'units';
    const label = remaining ? format(remaining, units) : 'Expired';
    if (node.textContent !== label) node.textContent = label;
    if (node.dataset.sparkCountdownState !== state) {
      node.dataset.sparkCountdownState = state;
    }

    if (remaining) {
      // Recalculate from the timestamp rather than decrementing a counter.
      const boundary = deadline - now - (remaining - 1) * 1000;
      next = Math.min(next, Math.max(16, boundary + 4));
    }
  }

  if (Number.isFinite(next) && !document.hidden) {
    timer = setTimeout(update, next);
  }
}

window.addEventListener('spark:navigation', sync);
window.addEventListener('spark:live', sync);
window.addEventListener('pageshow', sync);
window.addEventListener('pagehide', stop);
document.addEventListener('visibilitychange', sync);
sync();
