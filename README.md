# gVue 3D Component Library

3D component models used by gVue to show components that have no 3D model of their own.

## Source

Every model in this library comes from the **KiCad libraries, version 9.0.0**:

- 3D models: https://gitlab.com/kicad/libraries/kicad-packages3D (tag `9.0.0`)
- Footprints, used only to build `index.json` (pad layout and model name of each footprint):
  https://gitlab.com/kicad/libraries/kicad-footprints (tag `9.0.0`)

Copyright of the original models stays with the KiCad library contributors.
This library is not made, endorsed or supported by the KiCad project.

## Licences

Each model carries its own licence, recorded in the `license` field of `index.json`. The licence is taken
from the header of the original model file. A file whose header states no licence is covered by the licence of
the KiCad repository it comes from (CC-BY-SA 4.0 with the KiCad library exception).

| `license` | Licence | Text |
|---|---|---|
| `CC-BY-SA-4.0` | Creative Commons Attribution-ShareAlike 4.0, with the KiCad library exception | `LICENSE-CC-BY-SA-4.0-KiCad.md`, https://creativecommons.org/licenses/by-sa/4.0/legalcode |
| `GPL-3.0-or-later` | GNU General Public License version 3 or later, with the design exception in the original file header (older "kicad StepUp" models) | `LICENSE-GPL-3.0.txt` |

`index.json` is derived from the KiCad footprints, so it is shared under CC-BY-SA 4.0.

Using these models in an electronic design is covered by the exceptions above. A design that uses them, and
the files made from that design, do not have to carry these licences.

The gVue program is a separate work. It only reads these files and is not covered by these licences.

## Changes from the originals

The models were changed as follows (the licences require changes to be stated):

1. The KiCad VRML mesh (`.wrl`) was converted to glTF binary (`.glb`). If no VRML file existed, the STEP model was
   tessellated by gVue's STEP reader. Units are converted to metres and the axes are glTF Y-up.
2. Each footprint's model placement (`offset`, `scale`, `rotate`) is applied, so a model sits in its footprint's
   coordinates.
3. Refined in Blender 5.3:
   - vertices at the same position are merged;
   - coplanar triangles are dissolved;
   - smooth shading is set by angle (30°);
   - material colours are mapped to realistic part colours (tin- and gold-plated metal, black mould).
   The geometry bounds are checked to be unchanged within 0.01 mm.

The scripts that make these changes are in `tools/`:

- `build_lib.rs`: conversion, placement and packing.
- `refine.py`: the Blender refinement.

## Source for GPL models

For each model licensed `GPL-3.0-or-later`:

- The original file is in `sources/` under the same name with its original extension.
- It is also available from the KiCad repository at the path given in `sources/SOURCES.tsv`.

Running `tools/build_lib.rs` and `tools/refine.py` on the original file reproduces the `.glb`.
