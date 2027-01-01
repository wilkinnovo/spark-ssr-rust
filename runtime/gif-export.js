// The app declares a fixed SVG card and its trace/final-result layers.
// Reveal only the supplied geometry; do not synthesize any observations.
import { GIFEncoder, quantize, applyPalette } from './gifenc.mjs';

async function raster(svg, width, height, logos, layer) {
  const clone = svg.cloneNode(true);
  if (layer === 'base') {
    clone.querySelectorAll('[data-spark-gif-trace]').forEach(node => node.remove());
  }
  if (layer !== 'final') {
    clone.querySelectorAll('[data-spark-gif-result]').forEach(node => node.remove());
  }
  const blob = new Blob([new XMLSerializer().serializeToString(clone)], {
    type: 'image/svg+xml'
  });
  const url = URL.createObjectURL(blob);
  try {
    const img = new Image();
    img.src = url;
    await img.decode();
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d', { alpha: false });
    ctx.drawImage(img, 0, 0, width, height);
    for (const logo of logos) {
      if (!logo) continue;
      const { img, x, y, w, h, circle } = logo;
      ctx.save();
      if (circle) {
        ctx.beginPath();
        ctx.ellipse(x + w/2, y + h/2, w/2, h/2, 0, 0, Math.PI*2);
        ctx.clip();
      }
      ctx.fillStyle = '#000';
      ctx.fillRect(x, y, w, h);
      ctx.drawImage(img, x, y, w, h);
      ctx.restore();
    }
    return canvas;
  } finally {
    URL.revokeObjectURL(url);
  }
}

export async function renderGif(svg, width, height, logos) {
  if (width > 1200 || height > 800 ||
      !svg.querySelector('[data-spark-gif-trace]') ||
      !svg.querySelector('[data-spark-gif-result]')) {
    throw Error('Invalid replay card');
  }
  const start = Number(svg.dataset.sparkGifStart);
  const end = Number(svg.dataset.sparkGifEnd);
  if (!Number.isFinite(start) || !Number.isFinite(end) ||
      start < 0 || start >= end || end > width) {
    throw Error('Invalid replay bounds');
  }
  const [base, trace, final] = await Promise.all(
    ['base', 'trace', 'final'].map(layer =>
      raster(svg, width, height, logos, layer))
  );
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext('2d', { alpha: false, willReadFrequently: true });
  // Use one palette for every frame so text and token colors do not flicker.
  const pixels = final.getContext('2d').getImageData(0, 0, width, height).data;
  const palette = quantize(pixels, 256);
  const gif = GIFEncoder();
  const frames = 24;
  for (let i = 0; i <= frames; i++) {
    if (i === frames) {
      ctx.drawImage(final, 0, 0);
    } else {
      ctx.drawImage(base, 0, 0);
      const cut = Math.round(start + (end - start) * i / frames);
      if (cut > 0) ctx.drawImage(trace, 0, 0, cut, height, 0, 0, cut, height);
    }
    const rgba = ctx.getImageData(0, 0, width, height).data;
    const indexed = applyPalette(rgba, palette);
    gif.writeFrame(indexed, width, height, {
      ...(i === 0 ? { palette, repeat: 0 } : {}),
      delay: i === frames ? 1800 : i === 0 ? 500 : 110
    });
    // Let the browser repaint rather than block the UI during a download.
    if (i % 4 === 0) await new Promise(resolve => setTimeout(resolve, 0));
  }
  gif.finish();
  return new Blob([gif.bytes()], { type: 'image/gif' });
}
