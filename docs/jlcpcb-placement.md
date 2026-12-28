# The placement file for JLCPCB

`export_pcb` and *Export Gerbers…* write `<name>-CPL.csv` (Designator, Mid X, Mid Y, Layer,
Rotation) for JLCPCB's assembly service. **rCAD can't upload to JLCPCB, so nothing here has been
tried with a file from rCAD.** Look at every bottom-side and polarised part in JLCPCB's placement
preview before you order. The export lists them, in a window or as `placement_check` in the agent's
result.

<img alt="The window after an export, listing the placements to check" src="screenshots/jlcpcb-placement-check.png" width="700">

## What JLCPCB says

[Its help page](https://jlcpcb.com/help/article/pick-place-file-for-pcb-assembly) asks for the
"X/Y coordinate of the component centroid" in mm and the rotation in degrees: "Positive values are
counter clockwise". It says nothing about the bottom side, or how each package lies at 0°.

## Bottom side

rCAD's angle `r` for a bottom part describes it seen from the top: the footprint is mirrored left to
right, then turned counter-clockwise by `r`. That is also where its pads are in the Gerbers. JLCPCB
turns a part counter-clockwise as seen from the side it is on. Seen from below, a counter-clockwise
turn from above goes clockwise, so the file has

    top:    rotation = r + correction
    bottom: rotation = -r + correction      (mod 360)

KiCad stores a bottom part differently: mirrored top to bottom, so its angle is `K = r + 180`. The
`180 - K` in KiCad tools is therefore the same `-r`.

Pin 1 of a SOIC-8, from the middle of the part and seen from the top, as in rCAD's Gerbers. In
JLCPCB's drawing pin 1 is bottom left at 0°, and the correction is 270.

| `r` | top: pin 1 (mm) | top: file | bottom: pin 1 (mm) | bottom: file | bottom before this change |
|---|---|---|---|---|---|
| 0 | −2.700, 1.905 | 270 | 2.700, 1.905 | 270 | 0 |
| 90 | −1.905, −2.700 | 0 | −1.905, 2.700 | 180 | 90 |
| 180 | 2.700, −1.905 | 90 | −2.700, −1.905 | 90 | 180 |
| 270 | 1.905, 2.700 | 180 | 1.905, −2.700 | 0 | 270 |

The test `placed_parts_land_on_the_gerber_pads` places JLCPCB's drawing by each of these lines and
finds pins 1 and 2 on the pads in the copper Gerber.

Sources (read 28 December 2026):

| Source | Bottom rule | Kind of evidence |
|---|---|---|
| [ryucad #999](https://github.com/Seiraiyu/ryucad/issues/999) | `-placed + c` | JLCPCB's preview, 0/90/180/270 on both sides: LED, SOT-23-5, SOIC-8 |
| [kicad-jlcpcb-tools](https://github.com/Bouni/kicad-jlcpcb-tools) | `180 - K + c` | JLCPCB's preview, five bottom parts at K = 0 and 90 |
| [Fabrication Toolkit](https://github.com/bennymeg/Fabrication-Toolkit) | `180 - K + c` | [JLCPCB's KiCad guide](https://jlcpcb.com/help/article/how-to-generate-the-bom-and-centroid-file-from-kicad) recommends this plugin |
| [KiBot](https://github.com/INTI-CMNB/KiBot), [KiKit](https://github.com/yaqwsx/KiKit) | `180 - K + c` | their code; KiBot's author checked it at JLCPCB |
| [LibrePCB](https://github.com/LibrePCB/LibrePCB) | `-r` | its code (a general placement file, not JLCPCB's) |
| [kicad-jlcpcb-tools #636](https://github.com/Bouni/kicad-jlcpcb-tools/issues/636) | `K - 180 + c`, so `r + c` | **against**: two people say JLCPCB's engineers asked for this sign after the order, though the preview then looked wrong. One says the boards came out right |

The last one is open. Both rules give the same result at 0° and 180°; at 90° and 270° they are half a
turn apart. So choose "Confirm Parts Placement" when you order a board with parts on the bottom, and
check the picture JLCPCB's engineers send as well as the preview.

## Corrections per package

JLCPCB draws many packages turned against rCAD's footprints. rCAD corrects a package only where the
published tables agree, a placement in JLCPCB's preview bears them out, and the footprint is rCAD's
own or from KiCad's library:

| Package | Pin 1 in JLCPCB's drawing at 0° | Correction, rCAD's footprint | KiCad's |
|---|---|---|---|
| SOIC, TSSOP, HTSSOP | bottom left | 270 | 270 |
| SOT-223 (3 pins and tab) | bottom right | 270 | 180 |

rCAD's SOT-23 and SOT-223 are drawn a quarter turn from KiCad's, so KiCad's numbers don't fit them.

The rest is written as drawn and listed, with a hint where there is one:

- **SOT-23, SOT-23-6, QFN:** published tables disagree.
- **SOT-23-5, LEDs, diodes, electrolytic and tantalum capacitors:** JLCPCB's drawings differ from part
  to part. The tables turn every electrolytic by 180, but in the preview three of four needed 0.
- **DFN, LQFP, TQFP, SSOP, MSOP:** in the tables, but with no preview result to back them.
- **Connectors, through-hole parts, modules and imported footprints:** nothing is known.

The tables compared are those of
[JLCKicadTools](https://github.com/matthewlai/JLCKicadTools/blob/master/jlc_kicad_tools/cpl_rotations_db.csv)
(GPL-3.0), Fabrication Toolkit (Apache-2.0) and KiBot (AGPL-3.0). They partly come from one another.
None of them is copied into rCAD: it has its own short list of which corner pin 1 is in.

## Correcting a part

Give the part one of these fields (part properties, or `fields` in `pcb_edit`). They stay out of the
BOM.

- `JLCPCB Rotation Offset` (or `JLCRotOffset`): degrees added to the rotation, counter-clockwise seen
  from the part's own side, the same on both sides of the board. It **replaces** the built-in
  correction, so `0` turns that off. If the preview shows a part a quarter turn clockwise of where it
  should be, add 90 to the correction the export lists for it.
- `JLCPCB Position Offset` (or `JLCPosOffset`): `x,y` in mm, along the axes of the unturned footprint.

The names are KiBot's. The Fabrication Toolkit's `FT Rotation Offset` is not read, because the Toolkit
adds it to its own table instead of replacing it.

## Mid X and Mid Y

The position is the middle of the box around the soldered pads, as in kicad-jlcpcb-tools and the
Fabrication Toolkit. For rCAD's own footprints that is the origin. Many imported connectors have their
origin on pin 1; those parts are listed. For a few packages, such as the TO-252, JLCPCB's drawing has
its origin elsewhere (0.7 mm away), which the position field can correct.

## Boards exported before this change

Export again and use the new file; the Gerbers are the same. In the placement file:

- Bottom parts at 90° or 270° turn by 180°, and at other angles `r` becomes `360 - r`. At 0° and 180°
  nothing changes.
- SOIC, TSSOP and SOT-223 parts turn by a further 270° on both sides.
- Parts whose footprint has its origin away from the middle of the pads move there.
- Top-side parts of every other kind stay as they were.

If you corrected an old file by hand, don't do it again on the new one.
