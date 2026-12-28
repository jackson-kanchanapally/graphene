# Comparing screens with their Figma design

`match_design` compares the screen with its Figma design and names every place it differs: texts, missing or extra
texts, alignment, margins, sizes of buttons and fields, gaps, order, colours, and on the web the font size, weight and
family, corners and borders. It needs no AI, no paid plan and no token.

graphene sees the design through its own small Figma plugin: select the screens in Figma (a whole section or page at
once), run the plugin, and graphene keeps every frame. A step then finds by itself which frame the screen is:

```yaml
name: Home looks as designed
steps:
  - launch
  - tap: "Shop"
  - match_design
```

```text
    3. Verify the screen matches its design (from Figma)
       ≠ differs in 3 places from the design "Home" in Shop (the closest of 24 frames)
…
Findings

Home looks as designed
  GF-001  low       app      Differs in 3 places from the design "Home" in Shop
                             - Text: app "Our products", design "Our range"
                             - Font weight of "Corner Shop": app 700, design 400
                             - Height of "Add to cart": app 48 pt, design 40 pt
```

The frame is named with the section it is in ("Home" in Shop), as designs often name frames alike. The differences
are listed at the end of the run, each as what differs, then the app's value and the design's. They become one issue
(category `design`, severity low), with a picture of the screen and a fix prompt. The test still passes (`PASSED_WITH_ISSUES`, exit code 0). With
`strict: true` the step fails instead (exit code 1), and the issue is of severity medium; no second issue is made for
the failed step.

In a plain-English test:

```sh
graphene test "open the app, tap 'Shop', check the screen matches the design"
```

## Sending the design from Figma (free, every plan)

Once:

1. Install the [Figma desktop app](https://www.figma.com/downloads/) (free) and sign in.
2. In the app's project folder run `graphene figma`. It writes graphene's plugin to `~/.graphene/figma-plugin/` and
   prints where.
3. In Figma, open any design file, then **Plugins → Development → Import plugin from manifest…**, and choose
   `~/.graphene/figma-plugin/manifest.json` (in the file dialog, **⌘⇧.** shows hidden folders and **⌘⇧G** takes a path).

Then, whenever the design changes:

1. Run `graphene figma` in the app's project folder, if it is not running.
2. In Figma, select the screens: a section, several frames, or nothing for the whole page.
3. Run **Plugins → Development → graphene**. It says how many frames graphene saved.

graphene keeps them in `.graphene/figma/<section or page>.json`, one file per name; sending again replaces it. To
share them with the team: `git add -f .graphene/figma`.

The plugin runs inside your own Figma, so it costs nothing and Figma sets no limit on it. It only reads, and sends
only to graphene on this computer (`localhost:7357`, the one address its manifest allows), which takes nothing from
any other web page. If Figma will not run plugins in a file you can only view, use **Duplicate to your drafts** (free)
and run it there.

**How the frame is chosen.** Each step compares the screen with every frame kept, and takes the one most alike in its
texts: most of the frame's texts on the screen, and of the screen's in the frame. Of a light and a dark frame with the
same texts it takes the one for the device's mode. Of frames alike in text, it takes the one in a section named like
the test's feature (a "Returns" section for a test of the feature "Easy Returns": the same screen is often drawn in several
features), then the one it differs from least.
The run names the frame it chose. A frame is the screen only when a third or more of its texts are on the screen, and
a third or more of the screen's texts are in it: a card or a sheet of another screen that shares two of its words is
not it. Only texts with a letter or a digit count: a `*` or `•` of a masked number is on too many screens to tell them
apart. When none is the screen, the step fails with "the screen does not look like the design", names the closest
frame with both counts, and is not called a bug of the app.

To compare with one frame only, give it: a link to it, or a file.

## A frame exported as SVG (free, every plan)

Without the plugin, a frame can be exported: select it, and in the right panel under **Export** add **SVG**. In its
settings (**…**) turn **Outline text** off, so that texts stay texts, and **Include "id" attribute** on, so that layers
keep their names. Save it in the project and give its path:

```yaml
  - match_design: designs/home.svg
```

An SVG is one frame, so each screen needs its own export, again when the design changes: the plugin is less work. An
SVG also lacks how a text of one line is aligned in its box, and a text's width, which graphene reckons from its
letters. A design file saved by the plugin, or Figma's answer saved as JSON, can be given the same way
(`designs/shop.json`); with several frames in it, the closest is chosen.

## Reading Figma directly (optional)

Instead, a step can take the link to a frame, or to a section of frames (**Copy link to selection**), and graphene
reads it from Figma itself, and again when the design changes:

```yaml
  - match_design: "https://www.figma.com/design/AbC123/My-App?node-id=12-345"
```

This needs a Figma token, and Figma allows a free plan, a View seat or a Collab seat only a few reads a month; a Dev or
Full seat (paid) many more. graphene reads Figma with a personal access token. In Figma: your avatar → **Settings** → **Security** →
**Personal access tokens** → **Generate new token**, with the scopes **File content: read-only** and
**File metadata: read-only**. Then keep it in the macOS Keychain, where graphene finds it:

```sh
security add-generic-password -U -s graphene -a FIGMA_TOKEN -w
```

Or set `FIGMA_TOKEN` in the environment, or give it to one flow (`env: { FIGMA_TOKEN: ... }`, or
`graphene run … -e FIGMA_TOKEN=...`), which comes first. The token is sent only to Figma, only in the `X-Figma-Token`
header, and never printed or saved. (`GRAPHENE_FIGMA_API` sends the requests to another address than
`https://api.figma.com`: a proxy, or a fake Figma for tests.)

## The link

In Figma, select the frame of the screen (or a section of screens, of which the closest is chosen), then **Copy link
to selection**. A link to a whole file is refused. Links to branches work too.

graphene keeps what Figma answered in `.graphene/designs/`. After 10 minutes it asks Figma whether the file changed,
and reads the frame again only if it did. When Figma cannot be reached, the saved design is used, and the run says so.

**Figma allows few reads.** The token of a View or Collab seat may read a design only a few times, after which Figma
answers "429" for days; the run says for how long, and graphene does not ask Figma again with that token until then
(the saved designs are used). A Dev or Full seat's token has many more. The scope
**File metadata: read-only** lets graphene see that a file did not change without spending a read.

## Options

```yaml
- match_design:                            # (or compare_design)
    figma: designs/home.svg               # nothing: the frames sent from Figma; or a file, or a link (or light:)
    dark: designs/home-dark.svg           # with a file or link: used when the device is in dark mode
    ignore: ["Jane Doe", "/^\\$\\d/"]     # texts that are sample data: words, or /regular expressions/
    ignore_layers: ["Keyboard", "Home indicator"]   # layers (or whole frames) that are not the app's, by name
    tolerance: 4                          # points a size or place may differ by (4 unless said)
    colour_tolerance: 8                   # how far colours may differ, as ΔE (8 unless said; 2 is the least an eye sees)
    strict: true                          # fail the step when anything differs
```

- **Sample data.** Names, prices and dates in a design are examples: put them in `ignore`, or the step reports them as
  differences. A list whose rows repeat a text of the design ("Add to cart" under each product) is understood.
- **Status bar.** Layers named like a status bar are left out by themselves.
- **The wrong screen.** When fewer than a third of the design's texts are on the screen (or, of several frames, fewer
  than a third of the screen's texts are in the closest one), the step fails with "the screen
  does not look like the design": the step is on the wrong screen, the link is to another frame, or the screen's frame
  was not sent from Figma. This is not called a bug of the app.

## What is compared

| | Web | iOS and Android |
|---|---|---|
| Texts, missing and extra texts | ✓ | ✓ |
| Alignment, margins, order, gaps | ✓ | ✓ |
| Height and width of buttons and fields | ✓ | buttons ✓; fields – (a phone gives the line of text, not the box) |
| Text and button colours, background | ✓ from the page's styles | ✓ from the screenshot |
| Corner radius and border colour of buttons and fields | ✓ (also on some sides only; not of controls the browser draws itself) | – |
| Font size, weight and family | ✓ (the design's font anywhere in the CSS list) | – |

On the web, styles are read inside shadow roots and in frames of the same site too. Not compared: icons and pictures,
shadows, line height and letter spacing, opacity, and texts the app draws as images. Phones do not tell which font a
text uses, so on iOS and Android a wrong font weight or size is not found.

Colours are compared as an eye sees them (CIE ΔE), not by their RGB numbers, so a near-white is white and a dark grey
is not black. A text in the same place twice is reported; a text repeated further down the same column is a list. A count alone
("3" on a badge) is compared; a letter alone, mostly an avatar's initial, is not.

A screen wider or taller than the design (420 pt against 375, say) is understood: margins are compared in points,
places from the top or the bottom, and a control may stretch with the screen.
