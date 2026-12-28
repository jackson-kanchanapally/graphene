// graphene: sends the frames you select (or all of this page's) to graphene on this computer, which compares the
// app's screens with them. Runs in your own Figma, on every plan: no token, no limits. It reads, and changes nothing.

function paints(p) {
  if (p === figma.mixed || !Array.isArray(p)) return [];
  return p
    .filter((x) => x.type === 'SOLID')
    .map((x) => ({
      type: 'SOLID',
      visible: x.visible !== false,
      opacity: x.opacity === undefined ? 1 : x.opacity,
      color: { r: x.color.r, g: x.color.g, b: x.color.b, a: 1 },
    }));
}

function number(v) {
  return typeof v === 'number' ? v : null;
}

// A layer as Figma's REST API gives it (GET /v1/files/:key/nodes), with what graphene compares.
function layer(n) {
  const b = n.absoluteBoundingBox;
  const o = {
    id: n.id,
    name: n.name,
    type: n.type,
    visible: n.visible !== false,
    opacity: 'opacity' in n ? n.opacity : 1,
    absoluteBoundingBox: b ? { x: b.x, y: b.y, width: b.width, height: b.height } : null,
  };
  if ('fills' in n) o.fills = paints(n.fills);
  if ('strokes' in n) {
    o.strokes = paints(n.strokes);
    o.strokeWeight = number(n.strokeWeight);
    if ('strokeTopWeight' in n) {
      o.individualStrokeWeights = {
        top: n.strokeTopWeight, right: n.strokeRightWeight, bottom: n.strokeBottomWeight, left: n.strokeLeftWeight,
      };
    }
  }
  if ('cornerRadius' in n) {
    if (n.cornerRadius !== figma.mixed) o.cornerRadius = n.cornerRadius;
    else o.rectangleCornerRadii = [n.topLeftRadius, n.topRightRadius, n.bottomRightRadius, n.bottomLeftRadius];
  }
  if (n.type === 'TEXT') {
    o.characters = n.characters;
    // (A text in several styles: its first one.)
    const s = n.characters.length ? n.getStyledTextSegments(['fontName', 'fontWeight', 'fontSize', 'fills'])[0] : {};
    o.style = {
      fontFamily: s.fontName ? s.fontName.family : '',
      fontWeight: s.fontWeight,
      fontSize: s.fontSize,
      textAlignHorizontal: n.textAlignHorizontal,
    };
    if (s.fills) o.fills = paints(s.fills);
  }
  if ('children' in n) o.children = n.children.map(layer);
  return o;
}

function send() {
  const picked = figma.currentPage.selection.length ? figma.currentPage.selection : figma.currentPage.children;
  const layers = picked.filter((n) => n.visible !== false).map(layer);
  const frames = (function count(list) {
    return list.reduce((k, l) => k + (['FRAME', 'COMPONENT', 'INSTANCE'].includes(l.type) ? 1 : count(l.children || [])), 0);
  })(layers);
  // One layer as it is; several as one section that holds them.
  const doc = layers.length === 1 ? layers[0] : { id: figma.currentPage.id, name: figma.currentPage.name, type: 'SECTION', children: layers };
  const name = (picked.length === 1 ? picked[0].name : figma.currentPage.name) || figma.root.name;
  const design = { name: figma.root.name, source: 'graphene figma plugin', nodes: { [doc.id]: { document: doc } } };
  figma.ui.postMessage({ type: 'design', name, frames, json: JSON.stringify(design) });
}

figma.showUI(__html__, { width: 340, height: 190, title: 'graphene' });
figma.ui.onmessage = (m) => {
  if (m.type === 'send') send();
  if (m.type === 'close') figma.closePlugin();
};
send();
