// Set the theme before first paint, using Spark HTML's theme preference.
const preference = matchMedia('(prefers-color-scheme: dark)');
let mode = 'system';

try {
  mode = localStorage.getItem('theme-mode') || 'system';
} catch {}

function applyTheme() {
  const dark = mode === 'dark' || (mode === 'system' && preference.matches);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  document.querySelectorAll('[data-theme-toggle]').forEach(button => {
    button.setAttribute('aria-label', dark ? 'Switch to light theme' : 'Switch to dark theme');
  });
}

applyTheme();
preference.addEventListener('change', applyTheme);
document.addEventListener('DOMContentLoaded', () => {
  applyTheme();
  document.querySelectorAll('[data-theme-toggle]').forEach(button => {
    button.addEventListener('click', () => {
      mode = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      try {
        localStorage.setItem('theme-mode', mode);
      } catch {}
      applyTheme();
    });
  });
  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    const menu = document.querySelector('.mobile-menu[open]');
    if (menu) {
      menu.open = false;
      menu.querySelector('summary').focus();
    }
  });
});
