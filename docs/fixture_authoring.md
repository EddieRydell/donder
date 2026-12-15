# Fixture authoring

A fixture contains an ordered list of editable shapes: individual pixels, lines,
polylines, arcs (including full circles), and grids. Each shape has a name,
transform, pixel diameter, and pixel order. Layouts place reusable fixtures
and organize their instances into groups. Shapes are not separate effect targets.

## Drawing and editing

Choose a shape in the fixture sidebar or through Add shape in either right-click
menu. Enter a pixel count before drawing; grids use columns times rows.

- Pixel: click to place.
- Line: drag between endpoints.
- Polyline: click control points and press Enter to finish; Escape cancels.
- Arc: drag from its center to its starting point, then adjust the end handle or
  sweep angle. Circle uses a full turn without duplicating the first pixel.
- Grid: drag opposite corners; select its starting corner, rows or columns first,
  and straight or serpentine traversal.

Select a shape to edit its name, geometry, count, pixel diameter, and transform.
Numeric changes commit on blur or Enter; Escape restores the previous value.
Canvas handles edit control points and dimensions. Either endpoint of a line can
move independently while the opposite endpoint stays fixed. The origin handle of
an arc or grid moves its origin; dragging a pixel in the shape moves the whole shape.
Alt-drag or middle-drag pans, the wheel zooms, and Home fits the drawing.

Changing geometry preserves pixel count. A line or open arc includes both
endpoints when it contains two or more pixels; one pixel occupies its start.
Polylines distribute their count evenly over total path length, without inserting
extra pixels at corners. Repeated consecutive control points consume no length;
a completely collapsed polyline is invalid. Grids with one row or column occupy
that edge of the authored rectangle. Full circles omit the duplicate endpoint.

The shape list displays pixel counts and one-based output ranges. Drag rows to
reorder them, or use the earlier/later controls. List order sets output order;
Reverse pixel order reverses only the selected shape. Show pixel order displays
the selected shape's start, traversal, and numbers when space permits.

Convert to individual pixels replaces a shape in place with its current ordered
pixels. Those pixels can be edited separately; Undo restores the shape. Drawing,
handle gestures, reordering, conversion, and numeric edits use ordinary history.

## Capturing a fixture from video

**Capture** in the fixture sidebar measures a fixture's shapes from a phone
video of its pixels. It needs an E1.31 or Art-Net controller in the project.

1. Choose the controller, the fixture's first channel (counted across all the
   controller's universes) and its pixel count. Pixels are RGB, three channels
   each. The count starts at the fixture's current pixel count.
2. **Play pattern** streams the capture pattern in place of live output until
   stopped: a dark pause, every pixel lit, then each pixel blinking the bits of
   its number. One cycle lasts a few seconds and repeats.
3. Film the whole fixture from a tripod, facing it, in the dark, with the
   phone's exposure and focus locked (on iPhone, press and hold the screen),
   until the pattern has repeated twice. Any frame rate from 24 frames per
   second works, portrait or landscape, H.264 or HEVC.
4. **From video** reads the MP4 or MOV file and replaces the fixture's shapes
   in one undoable edit. The badge shows how many pixels were seen.

Capture keeps the simplest shapes that explain where the pixels lit: one grid
for the whole fixture, otherwise a line, arc, circle or polyline for each run of
neighboring pixels, split where consecutive pixels are far apart, and individual
pixels where no shape fits. Pixels the camera missed are placed between their
neighbors. A fixture with pixels keeps its center, overall size and pixel
diameter; an empty one is centered on its origin with 10 cm between neighboring
pixels. Resize or adjust the result like any drawn shapes. The video is flat, so
depth is not measured; film the fixture face on.

## Precision and arrangement

Both spatial editors share a saved Snap distance and display unit (meters,
centimeters, millimeters, inches, or feet). Snap attracts drawing points and
movement anchors to the grid, nearby existing points, and guides. Fixture drawing
uses authored control points and individual pixels as targets; layout movement
can snap a placement origin to another fixture's pixels. Ctrl/Cmd temporarily
bypasses snapping. The grid coarsens at low zoom while preserving the chosen snap
increment.

Hold Shift while drawing or moving to constrain the direction to a multiple of
45 degrees. Shift makes a new grid square. Constraints take precedence over
absolute grid coordinates when the starting anchor is off-grid. Live readouts
show length, angle, and X/Y displacement in the chosen unit. Rulers and selection
width/height use the same unit. Backspace removes the last polyline vertex before
Enter finishes it.

Drag an empty part of the canvas to select all objects fully inside the box.
Shift/Ctrl/Cmd-click a list row or canvas object to add or remove it from the
selection; Ctrl/Cmd-A selects the canvas objects. A selected layout group moves
its descendants together, without moving a separately selected descendant twice.
Arrows nudge by the snap distance, Shift-arrows by ten steps. Delete removes the
selection and Ctrl/Cmd-D duplicates it. Escape cancels an active gesture.

The sidebar provides **Align and distribute** and **Repeat selection**. Alignment
uses the outer bounds of the rendered pixels, including diameter. Distribution
makes equal horizontal or vertical gaps and requires at least three objects.
Repeat creates a row/column array: the counts include the original, horizontal
and vertical steps are offsets between copies, and positive vertical steps go
up. Each arrangement, group move, or repeat is one undoable edit. Repeated layout
fixtures own independent geometry even when the originals reference reusable
sources. Repeat is limited to 1,000 selected-object copies per operation.

Under **Guides and shortcuts**, add horizontal or vertical guides and set their
coordinates numerically. Guides are saved per fixture/layout view with workspace
preferences, follow document path moves, and are not part of authored geometry
or its undo history.

## Layout and shared fixtures

The layout sidebar contains groups and fixture instances. Each instance has a
name and position/rotation/scale. Effects target instances or whole layout groups.
The list and canvas share Add fixture and Add group actions. New fixtures get
a file named after them in the fixtures folder and open for editing. Existing
reusable fixtures can be added from the Add fixture submenu.

Right-click a fixture row to edit it, change its name and description, or
remove it. Removing
an inline fixture removes its owned shape data. Copying an inline fixture creates
independent geometry. Referenced fixture data remains available after removing
its placements, whether its declaration is in the same file or another file.
Editing a shared fixture
changes all instances referencing it. A fixture opens full size in the editor, in place
of the layout, with the breadcrumb leading back to the layout; one in another document opens in
its editor tab.

Each fixture is placed once, but a fixture or group may be a member of several
groups, such as `roofs` and `left_side` both listing `left_roof`. The hierarchy
shows such an item under every group listing it, with a ×N badge; every row is
the same item. Right-click a row and use **Add to group** to list it in another
group, or **Remove from** to take it out of the group that row is in. An item
taken out of its last group moves to the top level. Deleting a group keeps its
members; deleting a fixture removes it from every group.

The layout hierarchy supports dragging fixtures and groups. Drop onto the middle
of a group row to move inside it; the group opens while hovering. Drop near the
top or bottom of a row to reorder siblings, or onto the bottom drop area to move
to the top level. A drag moves the row out of the group it was dragged from;
hold Alt to add the item to the destination as well. Moves preserve fixture
names, geometry ownership, and canvas positions, and use normal undo/redo. A
group cannot contain itself. Member order sets the order of a group's fixtures
when an effect targets it as one strand; a fixture reached through several
members keeps its first position.

In the sequence editor, a member of several groups has a lane under each. Every
copy shows the same clips; hovering or selecting a clip highlights each copy,
and moving one moves them all. A vertical drag moves a clip from the copy it was
grabbed on. Each group occurrence folds independently. Click a lane's ×N button
to visit its next occurrence, or press `/`, Ctrl+F or Cmd+F to search
fixtures and groups, including hidden lanes. Results show their parent groups.
Choose one with the arrow keys and Enter, or press Escape to cancel. Both
ways of jumping open the destination's ancestors and leave other branches alone.

Duplicating a fixture or group copies its geometry into independently owned
values, even when the original used a reusable declaration. A duplicated group copies
each member once and lists the copies; the copy joins every group listing the
original. Copies get new names (`front_left_copy`) next to the originals. Routes
and clip targets keep addressing the originals; a copy is not patched
automatically.

## Authored format

An owned fixture places its geometry directly inside the layout item. It needs
no extra named declaration:

```text
Layout main {
  description: none,
  root: [front_left],
  items: [
    Fixture {
      name: front_left,
      description: none,
      definition: FixtureDefinition { description: none, shapes: [] },
      transform: Transform {
        position: (0m, 0m, 0m),
        rotation: (0.0, 0.0, 0.0),
        scale: (1.0, 1.0, 1.0),
      },
    },
  ],
}
```

A reference instead uses `definition: strip` (or `fixtures.strip` through an
import). The named declaration is reusable independently of where its document is
stored:

```text
FixtureDefinition strip {
  description: none,
  shapes: [
    Shape {
      name: bottom_edge,
      diameter: 0.01m,
      reverse: false,
      transform: Transform {
        position: (0m, 0m, 0m),
        rotation: (0.0, 0.0, 0.0),
        scale: (1.0, 1.0, 1.0),
      },
      geometry: Line { length: 2.0, count: 60 },
    },
  ],
}
```

The shapes list is authoritative; generated pixels are never saved alongside
it. Positions and diameters are distances in meters, exact to the micrometer
(`0.35m`); rotations are degrees and other lengths are meters as floats. Each
shape and fixture must have at most 1,000,000 pixels. Individual shapes have
positive counts, while an empty fixture is valid. Shape names are unique within
the fixture, and fixture and group names are unique within the layout, so routes
and clips reach them as `layout.fixture`. A layout's `root` and each group's
`members` name its items; every item is in `root` or some group. Grid
dimensions multiply to its count; arcs require a nonzero sweep of at most one
full turn.

## Output and ownership

Preparation expands shapes once into flat pixel buffers and resolves layout
targets to ordered member instances. Playback does not generate shapes or
resolve names, imports, or groups per frame. Pixels are ordered by shape order,
then along each shape, reversed where a shape says so.

RGB/RGBW encoding, channel order, brightness, gamma, and dithering belong to
LED routes.
Routes and group slices select pixel ranges. Changing counts or shape order
changes those ranges, so review the outputs and the layout's slices when changing
fixture wiring. Routes target fixtures; effects target whole fixtures or
groups, and a group may list slices of fixtures.

Copying a layout preserves shared fixtures and instance names, creates its own
outputs, and retargets affected sequences. Shared fixtures remain linked through
explicit local imports and can be edited at their declaration.
