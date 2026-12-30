// What is on a web page, as a list of elements like those of a phone's screen. Evaluated in each frame by web.rs.
// Returns rows of [text, id, desc, class, x1, y1, x2, y2, flags, depth, checked, joins] in CSS pixels of the frame.
(() => {
  const KEY = '__graphene';
  if (!window[KEY]) Object.defineProperty(window, KEY, { value: {}, enumerable: false, configurable: true });
  const G = window[KEY];
  const CLICK = 1, OFF = 2, EDIT = 4, SCROLL = 8, FOCUS = 16, SELECTED = 32, PASSWORD = 64, IN_SCROLL = 128;
  const MAX = 4000;
  // How far to the left of the window an element is put that something lies over (COVERED in web.rs).
  const ASIDE = 100000;
  // What can be seen of the page. A phone may show only a part of the window (the "visual viewport"), or shrink the page:
  // positions are counted from the corner of that part.
  const view = () => {
    const v = window === window.top && window.visualViewport;
    return v ? { w: Math.round(v.width), h: Math.round(v.height), x: v.offsetLeft, y: v.offsetTop, scale: v.scale }
      : { w: window.innerWidth, h: window.innerHeight, x: 0, y: 0, scale: 1 };
  };
  // Notes when the page last changed, scrolled or drew something new (for `atRest`), here and in the parts of it that
  // are documents of their own: frames of this site and web components.
  G.roots = [];
  const watch = (root) => {
    G.roots.push(root);
    if (!G.watcher) {
      G.changed = () => { G.moved = performance.now(); };
      G.watcher = new MutationObserver(G.changed);
      G.watched = new WeakSet();
    }
    if (G.watched.has(root)) return;
    G.watched.add(root);
    G.watcher.observe(root, { subtree: true, childList: true, attributes: true, characterData: true });
    root.addEventListener('scroll', G.changed, { capture: true, passive: true });
    G.changed();
  };
  watch(document);
  const V = view(), W = V.w, H = V.h;
  const out = [], nodes = [];
  const clean = (s) => (s || '').replace(/[\s\u00a0]+/g, ' ').trim().slice(0, 2000);
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK', 'TITLE', 'SOURCE', 'TRACK', 'DATALIST']);
  const ROLES = {
    button: 'Button', link: 'Link', checkbox: 'CheckBox', radio: 'RadioButton', switch: 'Switch', tab: 'Tab', menuitem: 'MenuItem',
    menuitemcheckbox: 'CheckBox', menuitemradio: 'RadioButton', option: 'Option', combobox: 'ComboBox', textbox: 'TextField',
    searchbox: 'TextField', slider: 'Slider', spinbutton: 'TextField', treeitem: 'MenuItem',
  };
  // Filled in with the browser's own picker, and only with a value of their kind.
  const PICKED = new Set(['date', 'time', 'datetime-local', 'month', 'week', 'color']);
  // Ids that a framework makes up, which are other ones the next time.
  const made = (id) => /^(:r|«r|radix-|headlessui-|react-aria|mui-|ember\d|ext-|__|cdk-|mat-)|[0-9a-f]{8,}|\d{4,}/i.test(id);

  const kids = (el) => {
    if (el.shadowRoot) return el.shadowRoot.childNodes;
    if (el.tagName === 'SLOT') {
      const given = el.assignedNodes({ flatten: true });
      if (given.length) return given;
    }
    return el.childNodes;
  };
  const parentOf = (n) => n.assignedSlot || n.parentElement || (n.getRootNode && n.getRootNode().host) || null;
  const holds = (a, b) => { for (let n = b; n; n = parentOf(n)) if (n === a) return true; return false; };
  // The text of an element, what web components draw included.
  const textOf = (el) => {
    const own = typeof el.innerText === 'string' ? el.innerText : el.textContent;
    if (clean(own) || !(el.shadowRoot || el.querySelector('slot,*'))) return clean(own);
    const parts = [];
    const visit = (n) => {
      if (n.nodeType === 3) return void parts.push(n.data);
      if (n.nodeType !== 1 || SKIP.has(n.tagName)) return;
      for (const c of kids(n)) visit(c);
    };
    if (el.shadowRoot || [...el.querySelectorAll('*')].some((c) => c.shadowRoot)) visit(el);
    return clean(parts.join(' '));
  };
  const byIds = (el, attr) => {
    const root = el.getRootNode();
    return clean((el.getAttribute(attr) || '').split(/\s+/).map((i) => i && root.getElementById && root.getElementById(i)).filter(Boolean)
      .map((n) => n.textContent).join(' '));
  };
  const pictureName = (el) => {
    for (const p of el.querySelectorAll('img[alt],svg,[aria-label],[title]')) {
      const t = clean(p.getAttribute('aria-label') || p.getAttribute('alt') || p.getAttribute('title') || (p.tagName === 'svg' && p.querySelector('title') || {}).textContent);
      if (t) return t;
    }
    return '';
  };
  const nameOf = (el) => {
    const labels = el.labels && el.labels.length ? clean([...el.labels].map((l) => {
      // (A label around its field: without the options and the text of the field itself.)
      const c = l.cloneNode(true);
      c.querySelectorAll('select,textarea,script,style').forEach((x) => x.remove());
      return c.textContent;
    }).join(' ')) : '';
    return byIds(el, 'aria-labelledby') || clean(el.getAttribute('aria-label')) || labels;
  };
  const idOf = (el) => {
    for (const a of ['data-testid', 'data-test-id', 'data-test', 'data-cy', 'data-qa']) if (el.getAttribute(a)) return el.getAttribute(a);
    if (el.id && typeof el.id === 'string' && !made(el.id)) return el.id;
    return (el.matches('input,select,textarea,button') && el.getAttribute('name')) || '';
  };
  const kindOf = (el, cs, under) => {
    const role = (el.getAttribute('role') || '').trim().split(/\s+/)[0].toLowerCase();
    if (el.tagName === 'INPUT') {
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'hidden') return null;
      if (t === 'checkbox') return role === 'switch' ? 'Switch' : 'CheckBox';
      if (t === 'radio') return 'RadioButton';
      if (t === 'range') return 'Slider';
      if (['button', 'submit', 'reset', 'image', 'file'].includes(t)) return 'Button';
      if (PICKED.has(t)) return 'PickerField';
      return 'TextField';
    }
    if (el.tagName === 'TEXTAREA') return 'TextField';
    if (el.tagName === 'SELECT') return 'ComboBox';
    if (el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable)) return 'TextField';
    if (ROLES[role]) return ROLES[role];
    if (el.tagName === 'BUTTON' || el.tagName === 'SUMMARY') return 'Button';
    if (el.tagName === 'A' && el.hasAttribute('href')) return 'Link';
    if (el.tagName === 'LABEL' || el.tagName === 'HTML' || el.tagName === 'BODY') return null;
    if (el.hasAttribute('onclick') || (cs.cursor === 'pointer' && !under) || (el.tabIndex >= 0 && el.hasAttribute('tabindex') && cs.cursor === 'pointer')) return 'View';
    return null;
  };

  const cut = (r, c) => ({ x1: Math.max(r.x1, c.x1), y1: Math.max(r.y1, c.y1), x2: Math.min(r.x2, c.x2), y2: Math.min(r.y2, c.y2) });
  const empty = (r) => r.x2 - r.x1 < 1 || r.y2 - r.y1 < 1;
  const inView = (r) => r.x2 > 0 && r.y2 > 0 && r.x1 < W && r.y1 < H;
  // Where an element goes that is scrolled out of a box in the middle of the page: beyond the edge of the page itself,
  // in the direction it is in.
  const beyond = (r, c) => {
    let dx = 0, dy = 0;
    if (r.y1 >= c.y2 - 1) dy = Math.max(0, H - c.y2 + 1); else if (r.y2 <= c.y1 + 1) dy = -Math.max(0, c.y1 + 1);
    else if (r.x1 >= c.x2 - 1) dx = Math.max(0, W - c.x2 + 1); else dx = -Math.max(0, c.x1 + 1);
    return { x1: r.x1 + dx, y1: r.y1 + dy, x2: r.x2 + dx, y2: r.y2 + dy };
  };
  const active = (() => { let a = document.activeElement; while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement; return a; })();

  // What is on top at a point of the document `doc`, looking into web components.
  const topAt = (doc, x, y) => {
    let hit = doc.elementFromPoint(x, y);
    while (hit && hit.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  };
  // Is it behind something that lies over the page: a dialog with its backdrop, a fixed header? (Not what is only
  // stacked within the page, like a link stretched over its card.)
  const behind = (el, r, s) => {
    const c = cut(r, { x1: 0, y1: 0, x2: W, y2: H });
    if (empty(c)) return false;
    const hit = topAt(s.doc, (c.x1 + c.x2) / 2 - s.dx, (c.y1 + c.y2) / 2 - s.dy);
    if (!hit || holds(el, hit) || holds(hit, el)) return false;
    for (let n = hit; n; n = parentOf(n)) {
      if (holds(n, el)) return false;
      const p = getComputedStyle(n).position;
      if (p === 'fixed' || p === 'sticky' || n.tagName === 'DIALOG' || n.getAttribute('aria-modal') === 'true') return true;
    }
    return false;
  };

  // How deep the innermost element is that holds both what is listed next and what was listed before it.
  let joins = 0;
  const add = (el, node, cls, text, desc, raw, s, flags, checked) => {
    if (out.length >= MAX) return false;
    let r = cut(raw, s.clip);
    if (empty(r)) {
      // Out of a box that scrolls: it can be brought into view. Out of any other box: nobody can see it.
      if (!s.scroll || empty(raw)) return false;
      r = inView(raw) ? beyond(raw, s.clip) : raw;
    } else if (inView(r) && behind(el, r, s)) {
      r = { x1: r.x1 - ASIDE, y1: r.y1, x2: r.x2 - ASIDE, y2: r.y2 };
    }
    out.push([text, cls === 'web.BrokenImage' ? el.currentSrc.replace(/^\w+:\/\/[^/]*/, '').split(/[?#]/)[0] : node === el ? idOf(el) : '', desc, cls, Math.round(r.x1), Math.round(r.y1), Math.round(r.x2), Math.round(r.y2),
      flags | (s.inner ? IN_SCROLL : 0), s.depth, checked === undefined ? null : checked, Math.min(joins, s.depth)]);
    joins = Infinity;
    nodes.push(node);
    return true;
  };
  const rectOf = (n, s) => {
    const r = n.getBoundingClientRect();
    return { x1: r.left + s.dx, y1: r.top + s.dy, x2: r.right + s.dx, y2: r.bottom + s.dy };
  };
  // Is everything in it part of a line of text?
  const oneLine = (el) => {
    const all = el.querySelectorAll('*');
    if (all.length > 40 || el.shadowRoot) return false;
    for (const c of all) if (SKIP.has(c.tagName) || c.shadowRoot || !/^(inline|contents|none)/.test(getComputedStyle(c).display)) return false;
    return true;
  };

  const walk = (el, s) => {
    if (out.length >= MAX || SKIP.has(el.tagName)) return;
    const cs = getComputedStyle(el);
    if (cs.display === 'none') return;
    if (el.shadowRoot) watch(el.shadowRoot);
    let raw = rectOf(el, s);
    const field = el.matches('input');
    const hidden = cs.visibility !== 'visible' || (cs.opacity === '0' && !field);
    if (cs.opacity === '0' && !field) return;
    if (cs.position === 'fixed') s = { ...s, clip: { x1: -V.x, y1: -V.y, x2: Math.max(W, window.innerWidth - V.x), y2: Math.max(H, window.innerHeight - V.y) },
      scroll: window.innerHeight > H + 1 || window.innerWidth > W + 1, inner: true };

    if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
      let doc = null;
      try { doc = el.contentDocument; } catch (e) { /* another site's page: web.rs asks that one itself */ }
      if (doc && doc.documentElement && !empty(raw) && !hidden) {
        watch(doc);
        const dx = raw.x1 + el.clientLeft, dy = raw.y1 + el.clientTop;
        const clip = cut(raw, s.clip);
        joins = Math.min(joins, s.depth);
        if (!empty(clip)) walk(doc.documentElement, { ...s, doc, dx, dy, clip, scroll: true, inner: true, depth: s.depth + 1 });
      }
      return;
    }

    const kind = hidden ? null : kindOf(el, cs, s.pointer);
    const size = { w: raw.x2 - raw.x1, h: raw.y2 - raw.y1 };
    let shown = '';
    if (kind) {
      let flags = CLICK, text = '', desc = nameOf(el), checked;
      if (el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true') flags |= OFF;
      if (el === active) flags |= FOCUS;
      if (['aria-selected', 'aria-current'].some((a) => el.hasAttribute(a) && el.getAttribute(a) !== 'false')) flags |= SELECTED;
      if (kind === 'CheckBox' || kind === 'RadioButton' || kind === 'Switch') {
        checked = field ? el.checked : el.getAttribute('aria-checked') === 'true';
      } else if (el.hasAttribute('aria-pressed')) {
        checked = el.getAttribute('aria-pressed') === 'true';
      }
      if (kind === 'TextField' || kind === 'PickerField') {
        const value = 'value' in el && el.tagName !== 'LI' ? String(el.value) : el.innerText;
        const hint = clean(el.getAttribute('placeholder'));
        if (!(el.readOnly || flags & OFF)) flags |= EDIT;
        if (el.type === 'password') { flags |= PASSWORD; text = '•'.repeat(value.length); } else text = clean(value);
        if (!desc) desc = hint || clean(el.getAttribute('title')) || clean(el.getAttribute('name'));
        else if (!text) text = hint;
      } else if (kind === 'ComboBox' && el.tagName === 'SELECT') {
        text = clean([...el.selectedOptions].map((o) => o.label || o.text).join(', '));
      } else if (field && kind === 'Button') {
        text = el.type === 'file' ? desc || 'Choose file' : clean(el.value || el.alt || (el.type === 'submit' ? 'Submit' : el.type === 'reset' ? 'Reset' : ''));
      } else if (field) {
        text = '';
      } else {
        text = textOf(el);
        if (!text && !desc) desc = pictureName(el) || clean(el.getAttribute('title'));
      }
      // A check box drawn by its label, and itself made invisible.
      if (field && el.labels && el.labels.length && (cs.opacity === '0' || size.w < 4 || size.h < 4 || cs.clipPath !== 'none' || /rect\(0/.test(cs.clip))) {
        raw = rectOf(el.labels[0], s);
      }
      if (size.w < 1 || size.h < 1) {
        // (A link whose picture floats out of it.)
        const inner = [...el.children].map((c) => rectOf(c, s)).find((r) => !empty(r));
        if (inner) raw = inner;
      }
      // A whole block that only shows a hand, with buttons of its own in it, is no button.
      const box = kind === 'View' && (el.querySelector('a[href],button,input,select,textarea') || text.length > 200);
      if (!box && add(el, el, 'web.' + kind, text, desc === text ? '' : desc, raw, s, flags, checked)) shown = text;
      if (kind === 'TextField' || kind === 'Slider' || field || el.tagName === 'SELECT') return;
    } else if (!hidden && /^(IMG|svg|CANVAS|VIDEO|PICTURE)$/i.test(el.tagName) && el.tagName !== 'PICTURE') {
      const svg = el.tagName.toLowerCase() === 'svg';
      const name = clean(el.getAttribute('aria-label') || el.getAttribute('alt') || (svg && el.querySelector('title') || {}).textContent);
      const broken = el.tagName === 'IMG' && el.complete && el.naturalWidth === 0 && el.currentSrc && !/^data:/.test(el.currentSrc);
      if (name !== s.within && (name || broken || (size.w >= 24 && size.h >= 24))) {
        add(el, el, broken ? 'web.BrokenImage' : 'web.Image', '', name || (broken ? el.currentSrc.split(/[?#]/)[0].split('/').pop() : ''), raw, s, 0);
      }
      return;
    } else if (!hidden && el.getAttribute('role') === 'progressbar' || el.tagName === 'PROGRESS') {
      const known = el.hasAttribute('aria-valuenow') || el.hasAttribute('value');
      add(el, el, known ? 'web.ProgressBar' : 'Spinner', '', nameOf(el), raw, s, 0);
      if (!known) return;
    } else if (!hidden && cs.animationName !== 'none' && cs.animationIterationCount === 'infinite' && size.w < 160
      && /spin|load/i.test(cs.animationName + ' ' + (el.getAttribute('class') || '')) && !textOf(el)) {
      add(el, el, 'Spinner', '', '', raw, s, 0);
      return;
    }

    // What it cuts off, and whether that can be scrolled to.
    let inner = { ...s, depth: s.depth + 1, pointer: s.pointer || kind !== null || cs.cursor === 'pointer', within: shown || s.within };
    const root = el.tagName === 'HTML' || el.tagName === 'BODY';
    if (!root && (cs.overflowX !== 'visible' || cs.overflowY !== 'visible')) {
      const scrolls = (/auto|scroll/.test(cs.overflowY) && el.scrollHeight > el.clientHeight + 1)
        || (/auto|scroll/.test(cs.overflowX) && el.scrollWidth > el.clientWidth + 1);
      if (scrolls && !hidden) add(el, el, 'web.ScrollView', '', '', raw, s, SCROLL);
      inner = { ...inner, clip: cut(inner.clip, raw), scroll: scrolls || s.scroll, inner: scrolls || s.inner };
    }

    const heading = /^H[1-6]$/.test(el.tagName) || el.getAttribute('role') === 'heading';
    const direct = [...kids(el)].some((n) => n.nodeType === 3 && n.data.trim());
    const line = !hidden && (direct || el.childElementCount > 1 || heading) && oneLine(el);
    if (line) {
      // A line of text, with the links and bold words in it.
      const text = textOf(el);
      const loose = direct || heading || [...el.children].filter((c) => !c.matches('a,button,input,select,textarea,[role]') && clean(c.innerText)).length > 1;
      if (text && text !== s.within && text !== shown && loose) {
        let box = raw;
        if (!kind) {
          const range = el.ownerDocument.createRange();
          range.selectNodeContents(el);
          const t = rectOf(range, s);
          if (!empty(t)) box = t;
        }
        add(el, el, heading ? 'web.Heading' : 'web.Text', text, '', box, inner, 0);
        inner = { ...inner, within: text };
      }
      if (direct) {
        for (const c of el.querySelectorAll('a[href],button,input,select,textarea,[role],[onclick],img,svg')) {
          if (!c.parentElement.closest('a[href],button') || c.parentElement.closest('a[href],button') === el) { joins = Math.min(joins, s.depth); walk(c, inner); }
        }
        return;
      }
    }
    for (const n of kids(el)) {
      joins = Math.min(joins, s.depth);
      if (n.nodeType === 1) walk(n, inner);
      else if (n.nodeType === 3 && !hidden && n.data.trim() && !line) {
        const text = clean(n.data);
        if (text === inner.within) continue;
        const range = el.ownerDocument.createRange();
        range.selectNodeContents(n);
        add(el, n, heading ? 'web.Heading' : 'web.Text', text, '', rectOf(range, s), inner, 0);
      }
    }
  };

  const page = document.scrollingElement || document.documentElement;
  const tall = page.scrollHeight > H + 1 || page.scrollWidth > W + 1;
  const start = { doc: document, dx: -V.x, dy: -V.y, clip: { x1: -1e7, y1: -1e7, x2: 1e7, y2: 1e7 }, scroll: tall, inner: false, pointer: false, within: '', depth: 0 };
  // The page itself: how far it goes beyond the window, and what of it fits in (phones shrink a page that is too wide).
  if (window === window.top) {
    const x = -Math.round(window.scrollX + V.x), y = -Math.round(window.scrollY + V.y);
    out.push([`${W} ${H} ${V.scale} ${V.x} ${V.y}`, '', '', 'web.Page', x, y, x + Math.max(page.scrollWidth, W), y + Math.max(page.scrollHeight, H), 0, 0, null]);
    nodes.push(document.documentElement);
  }
  if (document.documentElement) walk(document.documentElement, start);

  // The list of a drop-down that has been opened. Browsers draw it outside the page, where nothing can see it.
  if (G.select && (!G.select.isConnected || G.select.disabled)) G.select = null;
  G.options = [];
  if (G.select) {
    const options = [...G.select.options].filter((o) => !o.hidden);
    const r = rectOf(G.select, { dx: G.at[0], dy: G.at[1] }), rows = Math.max(1, Math.floor((H - 8) / 24));
    const down = H - r.y2 >= options.length * 24, columns = Math.max(1, Math.ceil(options.length / rows));
    const w = columns === 1 ? Math.max(40, r.x2 - r.x1) : W / columns;
    const top = columns > 1 ? 4 : down ? r.y2 : Math.max(0, Math.min(r.y2, H - options.length * 24));
    options.forEach((o, i) => {
      const x = (columns === 1 ? r.x1 : 0) + Math.floor(i / rows) * w, y = top + (i % rows) * 24;
      const b = [Math.round(x), Math.round(y), Math.round(x + w), Math.round(y + 24)];
      const off = o.disabled || (o.parentElement.tagName === 'OPTGROUP' && o.parentElement.disabled);
      out.push([clean(o.label || o.text), '', '', 'web.Option', ...b, CLICK | (off ? OFF : 0) | (o.selected ? SELECTED : 0), 99, null]);
      nodes.push(o);
      G.options.push([o, b]);
    });
  }

  G.nodes = nodes;
  // Is the page done with what it was doing? Only when it is sure: false also stands for "can't tell".
  G.atRest = () => {
    const now = performance.now();
    if (document.readyState !== 'complete' || now - G.moved < 100) return false;
    // (Scripts still take over the buttons of a page that has just been loaded.)
    const load = performance.getEntriesByType('navigation')[0];
    if (load && (!load.loadEventEnd || now - load.loadEventEnd < 500)) return false;
    // What goes on for ever (a pulsing dot) or follows the scrolling is no transition, and a change of colour moves nothing.
    const moves = (a) => (a.playState === 'running' || a.pending) && a.timeline && !('source' in a.timeline) && a.effect
      && a.effect.getComputedTiming().endTime !== Infinity && !/color|shadow|fill|stroke|outline|decoration/.test(a.transitionProperty || '');
    return !G.roots.some((r) => r.getAnimations().some(moves));
  };
  // Bring an element into view and say where it is now, and what lies over it. `away`: the frame this page is in is out
  // of view, which only the page around it can tell.
  G.reveal = (i, away) => {
    const n = nodes[i];
    if (!n || !n.isConnected) return null;
    const el = n.nodeType === 1 ? n : n.parentElement;
    if (el.tagName === 'OPTION') return null;
    const aim = el.matches('input') && el.labels && el.labels.length && el.getBoundingClientRect().width < 4 ? el.labels[0] : el;
    const win = el.ownerDocument.defaultView;
    const area = () => {
      if (win !== window) return { x1: 0, y1: 0, x2: win.innerWidth, y2: win.innerHeight };
      const v = view();
      return { x1: v.x, y1: v.y, x2: v.x + v.w, y2: v.y + v.h };
    };
    const box = () => { if (n.nodeType === 3) { const g = el.ownerDocument.createRange(); g.selectNodeContents(n); return g.getBoundingClientRect(); } return aim.getBoundingClientRect(); };
    // Where the corner of the element's own page is in the window.
    const corner = () => {
      let dx = -view().x, dy = -view().y;
      for (let w = win; w !== window && w.frameElement; w = w.parent) {
        const f = w.frameElement.getBoundingClientRect();
        dx += f.left + w.frameElement.clientLeft; dy += f.top + w.frameElement.clientTop;
      }
      return [dx, dy];
    };
    const named = (hit) => {
      const layer = (() => { for (let p = hit; p; p = parentOf(p)) if (/fixed|sticky/.test(getComputedStyle(p).position) || p.tagName === 'DIALOG') return p; return hit; })();
      return clean(layer.getAttribute('aria-label') || textOf(layer) || layer.id || layer.tagName.toLowerCase()).slice(0, 60);
    };
    const over = () => {
      const r = box(), a = area();
      const x = (Math.max(r.left, a.x1) + Math.min(r.right, a.x2)) / 2, y = (Math.max(r.top, a.y1) + Math.min(r.bottom, a.y2)) / 2;
      const hit = topAt(el.ownerDocument, x, y);
      if (hit && !holds(aim, hit) && !holds(hit, aim) && !(hit.closest('label') && hit.closest('label').control === el)) return named(hit);
      // In a frame: does something on the page around it lie over it?
      if (win === window) return '';
      const [dx, dy] = corner();
      const top = topAt(document, x + dx + view().x, y + dy + view().y);
      return top && !/^I?FRAME$/.test(top.tagName) ? named(top) : '';
    };
    const framed = () => {
      if (win === window) return !away;
      const r = box(), [dx, dy] = corner(), v = view(), y = (r.top + r.bottom) / 2 + dy, x = (r.left + r.right) / 2 + dx;
      return x >= 0 && y >= 0 && x <= v.w && y <= v.h;
    };
    let r = box(), moved = false;
    const whole = () => { const r = box(), a = area(); return r.top >= a.y1 - 1 && r.left >= a.x1 - 1 && r.bottom <= a.y2 + 1 && r.right <= a.x2 + 1; };
    const seen = () => { for (let p = parentOf(aim); p && p.tagName !== 'BODY'; p = parentOf(p)) {
      if (getComputedStyle(p).overflowY === 'visible' && getComputedStyle(p).overflowX === 'visible') continue;
      const b = p.getBoundingClientRect(), m = box();
      if ((m.top + m.bottom) / 2 < b.top || (m.top + m.bottom) / 2 > b.bottom || (m.left + m.right) / 2 < b.left || (m.left + m.right) / 2 > b.right) return false;
    } return true; };
    if (!whole() && r.height <= area().y2 - area().y1 || !seen() || !framed() || over()) {
      const before = corner();
      aim.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
      const now = box();
      const after = corner();
      moved = !!away || Math.abs(now.top + after[1] - r.top - before[1]) > 1 || Math.abs(now.left + after[0] - r.left - before[0]) > 1;
      r = now;
    }
    const [dx, dy] = corner();
    return { moved, over: over(), box: [r.left + dx, r.top + dy, r.right + dx, r.bottom + dy].map(Math.round) };
  };
  // What lies over a frame of another site at a point.
  G.overFrame = (x, y) => {
    const hit = topAt(document, x + view().x, y + view().y);
    return !hit || /^I?FRAME$/.test(hit.tagName) ? '' : clean(textOf(hit) || hit.id || hit.tagName.toLowerCase()).slice(0, 60);
  };
  // What is at a point, looking into the frames of this site, and where that frame is.
  const deepAt = (x, y) => {
    let doc = document, dx = -view().x, dy = -view().y;
    for (;;) {
      const el = topAt(doc, x - dx, y - dy);
      let d = null;
      try { d = el && /^I?FRAME$/.test(el.tagName) && el.contentDocument; } catch (e) { /* another site's */ }
      if (!d) return [el, dx, dy];
      const r = el.getBoundingClientRect();
      dx += r.left + el.clientLeft; dy += r.top + el.clientTop;
      doc = d;
    }
  };
  // A tap on a drop-down or on one of its options. True when that is all there is to it.
  G.tapped = (x, y) => {
    const hit = (b) => b[0] <= x && x < b[2] && b[1] <= y && y < b[3];
    const open = G.select;
    if (open) {
      const o = G.options.find(([, b]) => hit(b));
      G.select = null;
      if (o && !o[0].disabled) {
        if (open.multiple) o[0].selected = !o[0].selected; else open.value = o[0].value, o[0].selected = true;
        open.dispatchEvent(new Event('input', { bubbles: true }));
        open.dispatchEvent(new Event('change', { bubbles: true }));
      }
      if (o) return true;
    }
    let [el, dx, dy] = deepAt(x, y);
    if (el && el.tagName === 'LABEL' && el.control) el = el.control;
    if (el && el.tagName === 'SELECT' && !el.disabled && el.size <= 1) {
      el.focus();
      G.select = open === el ? null : el;
      G.at = [dx, dy];
      return true;
    }
    return false;
  };
  G.lifted = (x, y) => {
    for (let n = deepAt(x, y)[0]; n; n = parentOf(n)) if (n.draggable && n.tagName !== 'IMG' && n.tagName !== 'A') return true;
    return false;
  };
  // Can it be dragged with the mouse: a slider, something to drag and drop?
  G.draggable = (x, y) => {
    for (let n = deepAt(x, y)[0]; n; n = parentOf(n)) {
      if (n.draggable && n.tagName !== 'IMG' && n.tagName !== 'A' || n.matches('input[type=range],[role=slider]')) return true;
      if (/grab|move|resize/.test(getComputedStyle(n).cursor)) return true;
    }
    return false;
  };
  const focused = () => {
    let a = document.activeElement;
    for (;;) {
      let d = null;
      try { d = a && /^I?FRAME$/.test(a.tagName) && a.contentDocument; } catch (e) { /* another site's */ }
      const next = a && a.shadowRoot && a.shadowRoot.activeElement || d && d.activeElement;
      if (!next) return a;
      a = next;
    }
  };
  const set = (el, v) => {
    const win = el.ownerDocument.defaultView, proto = el.tagName === 'TEXTAREA' ? win.HTMLTextAreaElement : win.HTMLInputElement;
    Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(el, v);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  // Get the field with the focus ready for typing. 'done' when the text was put in: pickers have no keys to type.
  let field = null;
  G.type = (text) => {
    const a = focused();
    field = a && a.isConnected && (a.isContentEditable || /^(INPUT|TEXTAREA)$/.test(a.tagName)) ? a : null;
    if (a && a.tagName === 'IFRAME') return 'frame';
    if (!a || a === document.body) return '';
    if (a.tagName === 'INPUT' && /^(date|time|datetime-local|month|week|color|range)$/.test(a.type)) {
      set(a, text);
      return a.value ? 'done' : `"${text}" is not a value for this ${a.type} field (write it like ${{ date: '2026-12-31', time: '18:30', 'datetime-local': '2026-12-31T18:30', month: '2026-12', week: '2026-W52', color: '#ff8800', range: '50' }[a.type]})`;
    }
    try { if (a.selectionStart === a.selectionEnd && a.value) a.setSelectionRange(a.value.length, a.value.length); } catch (e) { /* e-mail and number fields */ }
    return '';
  };
  // Does anything on the page have the focus?
  G.focus = () => {
    const a = focused();
    return a && a.tagName === 'IFRAME' ? 'frame' : !!a && a !== document.body;
  };
  // Is what is being typed still going into a field? 'gone': the page took it away, 'left': it has lost the focus.
  G.typing = () => {
    const a = focused();
    if (a && a.tagName === 'IFRAME') return 'frame';
    if (!field || a && a !== document.body) return '';
    return field.isConnected ? 'left' : 'gone';
  };
  // Select what the last `n` characters of the field are. False: there is nothing to select in.
  G.erase = (n) => {
    const a = focused();
    if (a && a.tagName === 'IFRAME') return 'frame';
    if (!a) return false;
    if (a.tagName === 'INPUT' && /^(date|time|datetime-local|month|week|color)$/.test(a.type)) { set(a, ''); return false; }
    if (a.value !== undefined && a.select) {
      a.select();
      try { if (n < a.value.length) a.setSelectionRange(a.value.length - n, a.value.length); } catch (e) { /* e-mail and number fields */ }
      return a.value.length > 0;
    }
    if (a.isContentEditable) { document.execCommand('selectAll'); return true; }
    return false;
  };
  return out;
})()
