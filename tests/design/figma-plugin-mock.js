// Runs graphene's Figma plugin (integrations/figma-plugin/code.js) against a stand-in for Figma's plugin API, and
// prints what it would send for a page: two screens, a hidden one, and a button with one border side and two rounded
// corners. Used by tests/figma_plugin.rs.
const fs = require('fs');
const vm = require('vm');
const assert = require('assert');
const code = fs.readFileSync(process.argv[2], 'utf8');
const mixed = Symbol('mixed');
const sent = [];
const solid = (r, g, b) => [{ type: 'SOLID', visible: true, opacity: 1, color: { r, g, b } }];
const text = (id, chars, x, y) => ({
  id, name: chars, type: 'TEXT', visible: true, opacity: 1, characters: chars,
  absoluteBoundingBox: { x, y, width: 120, height: 22 }, fills: solid(0, 0, 0), strokes: [], strokeWeight: 0,
  textAlignHorizontal: 'LEFT',
  getStyledTextSegments: () => [{ fontName: { family: 'Inter', style: 'Bold' }, fontWeight: 700, fontSize: 17, fills: solid(0.1, 0.1, 0.1) }],
});
const frame = (id, name, x, kids, extra) => Object.assign({
  id, name, type: 'FRAME', visible: true, opacity: 1, absoluteBoundingBox: { x, y: 0, width: 375, height: 812 },
  fills: solid(1, 1, 1), strokes: [], strokeWeight: 0, cornerRadius: 0, children: kids,
}, extra || {});
const button = {
  id: '1:5', name: 'Button', type: 'RECTANGLE', visible: true, opacity: 1,
  absoluteBoundingBox: { x: 16, y: 700, width: 343, height: 48 }, fills: solid(0, 0.4, 1), strokes: solid(0, 0, 0),
  strokeWeight: mixed, strokeTopWeight: 1, strokeRightWeight: 0, strokeBottomWeight: 0, strokeLeftWeight: 0,
  cornerRadius: mixed, topLeftRadius: 12, topRightRadius: 12, bottomRightRadius: 0, bottomLeftRadius: 0,
};
const home = frame('1:2', 'Home', 0, [text('1:3', 'Welcome', 16, 80), text('1:4', 'Your orders', 16, 120), button]);
const dark = frame('2:2', 'Home dark', 400, [text('2:3', 'Welcome', 416, 80)], { fills: solid(0, 0, 0) });
const old = frame('3:2', 'Old', 800, [text('3:3', 'Old', 816, 80)], { visible: false });
const figma = {
  mixed, root: { name: 'Shop' }, currentPage: { id: '0:1', name: 'Screens', selection: [], children: [home, dark, old] },
  showUI() {}, ui: { postMessage: (m) => sent.push(m), onmessage: null }, closePlugin() {},
};
vm.runInNewContext(code, { figma, __html__: '' });

// Nothing selected: the page.
const page = sent[0];
assert.strictEqual(page.type, 'design');
assert.strictEqual(page.frames, 2);
const doc = JSON.parse(page.json).nodes['0:1'].document;
assert.deepStrictEqual(doc.children.map((c) => c.name), ['Home', 'Home dark']);
const b = doc.children[0].children[2];
assert.deepStrictEqual(b.individualStrokeWeights, { top: 1, right: 0, bottom: 0, left: 0 });
assert.deepStrictEqual(b.rectangleCornerRadii, [12, 12, 0, 0]);
assert.strictEqual(doc.children[0].children[0].style.fontSize, 17);
// One frame selected: that frame, as itself.
figma.currentPage.selection = [home];
figma.ui.onmessage({ type: 'send' });
assert.strictEqual(JSON.parse(sent[1].json).nodes['1:2'].document.type, 'FRAME');
process.stdout.write(JSON.stringify({ name: page.name, json: page.json }));
