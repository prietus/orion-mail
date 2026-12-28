// Lays the page's text out in terminal cells of `cw` by `ch` CSS pixels, makes
// it transparent (the screenshot is only what lies behind) and returns it.
(cw, ch) => {
  const BLANK = /^[\s\u200b-\u200f\u034f\u00ad\ufeff]*$/;
  const TINY = 4; // px: text to hide, not to read
  const set = (e, style) => { for (const k in style) e.style.setProperty(k, style[k], 'important'); };
  const seen = e => e.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  const add = (tag, text, style) => {
    const e = document.createElement(tag);
    e.textContent = text;
    set(e, style);
    return e;
  };

  // List markers and the text of missing images have no text nodes: add them.
  const number = (li, type) => {
    const list = li.closest('ol');
    let n = list ? list.start : 1;
    for (const l of li.parentElement.children) {
      if (l.value) n = l.value;
      if (l === li) break;
      if (l.tagName === 'LI') n++;
    }
    const letter = n > 0 && n <= 26 && /(lower|upper)-(alpha|latin)/.exec(type);
    return letter ? String.fromCharCode((letter[1] === 'lower' ? 96 : 64) + n) : n;
  };
  for (const li of document.querySelectorAll('li')) {
    const s = getComputedStyle(li), type = s.listStyleType;
    if (s.display !== 'list-item' || type === 'none' || !seen(li) || BLANK.test(li.textContent)) continue;
    const sign = { disc: '•', circle: '◦', square: '▪' }[type] ?? number(li, type) + '.';
    const outside = s.listStylePosition === 'outside' ? { position: 'absolute', transform: 'translateX(-100%)' } : {};
    set(li, { 'list-style': 'none' });
    li.prepend(add('span', sign + ' ', { 'white-space': 'pre', ...outside }));
  }
  for (const img of document.querySelectorAll('img')) {
    if (img.naturalWidth || !seen(img)) continue;
    if (BLANK.test(img.alt)) {
      set(img, { visibility: 'hidden' }); // the browser's icon for it says nothing
      continue;
    }
    const s = getComputedStyle(img), box = img.getBoundingClientRect();
    const sized = img.hasAttribute('width') || img.style.width;
    img.replaceWith(add('span', img.alt, {
      color: s.color, margin: s.margin, 'background-color': s.backgroundColor, 'text-align': s.textAlign,
      ...(sized ? {
        display: s.display === 'block' ? 'block' : 'inline-block', overflow: 'hidden', 'box-sizing': 'border-box',
        width: box.width + 'px', height: Math.max(box.height, ch) + 'px', 'vertical-align': s.verticalAlign,
      } : {}),
    }));
  }

  // Read every style before changing any.
  const canvas = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
  const rgba = color => {
    canvas.clearRect(0, 0, 1, 1);
    canvas.fillStyle = color;
    canvas.fillRect(0, 0, 1, 1);
    return [...canvas.getImageData(0, 0, 1, 1).data];
  };
  const decorated = e => {
    let lines = '';
    for (; e; e = e.parentElement) {
      const s = getComputedStyle(e);
      lines += s.textDecorationLine + ' ';
      if (s.display.startsWith('inline-') || s.float !== 'none' || s.position === 'absolute') break;
    }
    return lines;
  };
  // Small labels get their background from the cells, not from the picture.
  const label = (e, s) => {
    const back = rgba(s.backgroundColor);
    const small = !e.children.length && /^inline(-block)?$/.test(s.display) && e.getClientRects()[0]?.height < 1.5 * ch;
    return small && back[3] === 255 && s.backgroundImage === 'none' && s.overflow === 'visible' ? back.slice(0, 3) : null;
  };
  const cells = px => Math.round(parseFloat(px) / cw) * cw + 'px';
  const texts = [], styles = new Map();
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const node = walker.currentNode, e = node.parentElement;
    if (BLANK.test(node.data) || e instanceof SVGElement || e.tagName === 'TEXTAREA' || !seen(e)) continue;
    const s = getComputedStyle(e), color = rgba(s.webkitTextFillColor);
    if (parseFloat(s.fontSize) < TINY || color[3] < 25) continue;
    const lines = decorated(e), back = label(e, s);
    texts.push({
      node, transform: s.textTransform,
      label: back && { padded: parseFloat(s.paddingLeft) > 0, left: cells(s.marginLeft), right: cells(s.marginRight) },
      style: {
        color: color.slice(0, 3), back, bold: s.fontWeight >= 600, italic: s.fontStyle !== 'normal',
        underline: lines.includes('underline'), strike: lines.includes('line-through'),
      },
    });
    for (let up = e; up && up !== document.documentElement && !styles.has(up); up = up.parentElement) {
      const s = getComputedStyle(up);
      styles.set(up, {
        size: parseFloat(s.fontSize), line: parseFloat(s.lineHeight), space: s.whiteSpace, align: s.textAlign, vertical: s.verticalAlign,
      });
    }
  }

  // One character, one cell.
  const probe = add('span', '0'.repeat(10), { font: '100px monospace', position: 'absolute', 'letter-spacing': 0, 'text-rendering': 'geometricPrecision' });
  document.body.append(probe);
  const size = cw / (probe.getBoundingClientRect().width / 1000);
  probe.remove();
  document.head.append(add('style', '*::before, *::after { -webkit-text-fill-color: currentcolor !important }', {}));
  const row = Math.ceil(ch * 64) / 64; // the browser rounds down to 1/64 px
  for (const [e, s] of styles) {
    if (s.size < TINY) continue;
    // Lines much taller than their text give buttons their height: kept.
    const rows = s.line > 2 * s.size ? Math.max(1, Math.round(s.line / ch)) : 1;
    set(e, {
      font: `${size}px/${row * rows}px monospace`, 'text-rendering': 'geometricPrecision', 'letter-spacing': 0, 'word-spacing': 0,
      'text-transform': 'none', 'text-decoration': 'none', 'text-shadow': 'none', '-webkit-text-stroke-width': 0,
      '-webkit-text-fill-color': 'transparent', 'overflow-wrap': 'break-word',
      ...(s.space === 'pre' ? { 'white-space': 'pre-wrap' } : {}),
      ...(s.align === 'justify' ? { 'text-align': 'start' } : {}),
      ...(/^(super|sub)$/.test(s.vertical) ? { 'vertical-align': 'baseline' } : {}),
    });
  }
  for (const { node, transform, label } of texts) {
    if (label) {
      set(node.parentElement, {
        background: 'none', border: 0, 'border-radius': 0, 'box-shadow': 'none', padding: 0,
        'margin-left': label.left, 'margin-right': label.right,
      });
      if (label.padded) node.data = `\u00a0${node.data.trim()}\u00a0`;
    }
    if (transform === 'uppercase') node.data = node.data.toUpperCase();
    if (transform === 'lowercase') node.data = node.data.toLowerCase();
    if (transform === 'capitalize') node.data = node.data.replace(/(?<![\p{L}\p{N}'’])\p{L}/gu, c => c.toUpperCase());
  }
  if (document.documentElement.scrollWidth > innerWidth) {
    for (const [e, s] of styles) set(e, { 'overflow-wrap': 'anywhere', ...(s.space === 'nowrap' ? { 'white-space': 'normal' } : {}) });
  }

  // What the ancestors that hide their overflow let through.
  const clips = new Map();
  const clip = e => {
    if (!e || e === document.body) return [0, 0, innerWidth, innerHeight];
    if (!clips.has(e)) {
      let [l, t, r, b] = clip(e.parentElement);
      if (getComputedStyle(e).overflow !== 'visible') {
        const box = e.getBoundingClientRect();
        [l, t, r, b] = [Math.max(l, box.left), Math.max(t, box.top), Math.min(r, box.right), Math.min(b, box.bottom)];
      }
      clips.set(e, [l, t, r, b]);
    }
    return clips.get(e);
  };
  const graphemes = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
  const range = document.createRange(), runs = [];
  for (const { node, style } of texts) {
    const [l, t, r, b] = clip(node.parentElement);
    let run = null;
    for (const { segment, index } of graphemes.segment(node.data)) {
      range.setStart(node, index);
      range.setEnd(node, index + segment.length);
      const box = range.getClientRects()[0];
      if (!box || !box.width) continue;
      const x = (box.left + box.right) / 2, y = (box.top + box.bottom) / 2;
      if (x < l || x > r || y < t || y > b) continue;
      const text = /^\s+$/.test(segment) ? ' '.repeat(Math.round(box.width / cw)) : segment === '\u00ad' ? '-' : segment;
      const at = Math.floor(y / ch);
      if (!run || run.row !== at || Math.abs(box.left - run.end) > cw / 2) {
        run = { row: at, col: Math.max(0, Math.floor(box.left / cw + 0.51)), text: '', ...style };
        runs.push(run);
      }
      run.text += text;
      run.end = box.right;
    }
  }
  return runs;
}
