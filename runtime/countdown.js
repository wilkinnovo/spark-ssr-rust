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

// Local presentation of an absolute instant, including SVG labels and tooltips.
const localTimes = '[data-spark-local-time],[data-spark-local-title]';
const pad = value => String(value).padStart(2, '0');
function localLabel(raw, style) {
  if (!raw) return;
  const ms = /^\d{1,15}$/.test(raw) ? Number(raw)
    : /^\d{4}-\d{2}-\d{2}T.+(?:Z|[+-]\d{2}:\d{2})$/.test(raw)
      ? Date.parse(raw) : NaN;
  if (!Number.isSafeInteger(ms) || ms <= 0) return;
  const d = new Date(ms);
  if (!Number.isFinite(d.getTime())) return;
  const month = pad(d.getMonth()+1), day = pad(d.getDate());
  const date = month + '/' + day;
  const hour = pad(d.getHours()), minute = pad(d.getMinutes());
  const second = pad(d.getSeconds());
  const suffix = d.getHours() < 12 ? ' AM' : ' PM';
  const clock = pad(d.getHours()%12 || 12) + ':' + minute;
  const clock24 = hour + ':' + minute;
  switch (style) {
    case 'date': return date;
    case 'clock': return clock + suffix;
    case 'clock24': return clock24;
    case 'clock-seconds': return clock24 + ':' + second;
    case 'clock-seconds-12': return clock + ':' + second + suffix;
    case 'seconds': return date + ' ' + clock + ':' + second + suffix;
    case 'numeric': return d.getFullYear() + '-' + month + '-' + day + ' ' + clock24;
    case 'numeric-seconds': return d.getFullYear() + '-' + month + '-' + day + ' ' + clock24 + ':' + second;
    case 'date-year': return date + '/' + d.getFullYear() + ' ' + clock + suffix;
    case 'date-year-seconds': return date + '/' + d.getFullYear() + ' ' + clock + ':' + second + suffix;
    case 'short24': return date + ' ' + clock24;
    default: return date + ' ' + clock + suffix;
  }
}
function syncTimes() {
  for (const node of document.querySelectorAll(localTimes)) {
    const style = node.getAttribute('data-spark-local-format');
    const prefix = node.getAttribute('data-spark-local-prefix') || '';
    const suffix = node.getAttribute('data-spark-local-suffix') || '';
    const text = localLabel(node.getAttribute('data-spark-local-time'), style);
    if (text && node.textContent !== prefix + text + suffix)
      node.textContent = prefix + text + suffix;
    const title = localLabel(node.getAttribute('data-spark-local-title'), style);
    if (title && node.getAttribute('title') !== prefix + title + suffix)
      node.setAttribute('title', prefix + title + suffix);
  }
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
  syncTimes();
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
