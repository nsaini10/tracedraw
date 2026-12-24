# Rulers, grids and guidelines

## Rulers

- 17 px rulers along the top and the left of the drawing window, `#F4F4F4`
  with a 1 px `#D8D8D8` border on the canvas side. The horizontal ruler runs
  over the vertical scrollbar, the vertical one down beside the bottom row.
- Numbered marks are 1, 2 or 5 times a power of ten ruler units, the
  smallest step that keeps them at least 44 px apart. Each number is
  centred over a 5 px tick; the half-way tick is 2 px; the others are 1 px.
  Ticks end one pixel above the border.
- Ticks per numbered step: the tick divisions setting (10 by default),
  reduced to its half, then 5, 4, 2 or 1 when ticks would be closer than
  3 px.
- Numbers are distances from the ruler origin without sign (200 100 0 100
  200), 10 px grey, with as many decimals as the step needs.
- The unit name ("millimeters", "pixels") sits at the right end of the
  horizontal ruler; numbers that would run into it are left out.
- The pointer position shows on both rulers as a dark dashed line (3 px
  on, 3 off).
- The corner where the rulers meet holds the origin button: a dotted
  cross with a handle. Dragging out of it moves the ruler origin to where
  it is released inside the drawing window (snapped like objects),
  showing dashed lines across the window while dragging.
- Dragging out of a ruler adds a guideline (horizontal from the top ruler,
  vertical from the left one) where it is released inside the window.
- Double-clicking a ruler or the corner opens Document Setup at Rulers.
- Right-clicking a ruler or the corner opens the rulers' menu where it
  was clicked (#1831): Ruler Setup..., Grid Setup... and Guidelines
  Setup... open Document Setup at Rulers, Grid and Guidelines, and Rulers
  (checked, Alt+Shift+R) hides the rulers, as View > Rulers does. A click
  outside closes it
  (`ui::rulers::tests::a_right_click_on_a_ruler_opens_its_menu`,
  `ui::rulers::tests::the_ruler_menu_opens_the_setup_pages_and_hides_the_rulers`).

### Origin

The origin is saved with the drawing (mm from the page's bottom-left
corner, 0, 0 by default). Rulers, the status bar's cursor coordinates,
the property bar's X and Y, the Transformations summary, the Guidelines
panel and the document grid all count from it.

### Document Setup > Rulers

Units (inches, millimeters, picas,
points, pixels, ciceros, didots, feet, yards, miles, centimeters, meters,
kilometers), Origin (horizontal, vertical), Tick divisions, Nudge (nudge
2.54 mm, super nudge 5.08 mm with Shift, micro nudge 0.254 mm with Ctrl),
Show rulers, and a button that puts the origin back at the page corner.

### Drawing scale

Document Setup > Rulers > Drawing scale makes a distance on the page
stand for a distance in the world (`drawing_scale.rs`):

The typical scales are also a list beside Units on the page bar (the
Pick tool with nothing selected) and on the Dimension tools' bar; Custom
there opens Document Setup > Rulers. The page bar had none, though the
scale is the whole drawing's (#3450,
`ui::propbar::tests::the_page_bar_shows_the_drawing_scale`).

- Typical scales: 1:1 (default), 1:2, 1:5, 1:10, 1:20, 1:25, 1:50, 1:75,
  1:100, 1:200, 1:250, 1:500, 1:1000, 1:2000, 1:2500, 1:5000, 1:10000,
  2:1, 5:1, 10:1, and 1/16, 1/8, 1/4, 1/2 and 3/4 in = 1 ft, 1 in = 1 ft,
  1 in = 10 ft, 1 in = 100 ft; "Custom" when the distances match none.
  A ratio keeps the units in use (1:100 in centimetres and metres is
  1 cm = 1 m); the inch and foot scales set inches and feet.
- Page distance and World distance, each a value and a unit. Changing a
  unit converts its value (the scale stays); the world unit becomes the
  ruler unit.
- Through the scale go the rulers (their unit name at the right end gets
  the scale, "millimeters (1:100)"), the cursor coordinates and object
  details on the status bar, the property bar's position, size, nudge,
  duplicate distance and corner sizes, the Transformations, Object
  Coordinates, Repeat Copies, Corners and Join Curves panels, contour
  offsets, the grid spacing, guideline positions, the ruler origin and the
  symmetry centre, and the labels of new dimension lines.
- The page bar's width and height go through the scale too, so a hall
  drawn at 1:10 shows its real size; Document Setup > Page Size and the
  Page Size dialog keep the printed size.
- Not through it, as printed: the page itself, bleed, page margins and
  columns of the guideline presets, the baseline grid, outline widths, text
  sizes, paragraph indents, tabs and columns, barcodes and QR codes, nib
  widths (eraser, artistic media) and Banner Hems and Eyelets.
- The scale is saved with the drawing (`scale_page` and `scale_world` in
  mm with the units they were given in); changing it is an undo step.
- `.cdr` files keep it, opened and saved, in every version from 7
  (`drawing_scale::tests` in `crates/cdr`; `cdr-format.md`, the drawing
  scale row).

## Document grid

- View > Grid > Document Grid shows it over the page and the desktop,
  behind objects, as 1 px `#DCDCDC` lines or `#8C8C8C` dots at the
  intersections (Document Setup > Grid > Show grid as).
- Spacing: horizontal and vertical, 10 mm by default, shown either as a
  distance ("millimeters apart") or as lines per unit. Lines pass through
  the ruler origin.
- When lines would be closer than 6 px (8 px for dots), every 2nd, 5th,
  10th, 20th... line is drawn instead.
- Snap to grid uses the same spacing and origin.

## Baseline grid

- Lines across the page like a ruled notebook: the first one "start from
  top" below the page top (12.7 mm), then every 14 pt down to the page
  bottom, in the line colour (light blue by default).
- View > Snap To > Baseline Grid snaps to them; Text > Baseline > Align to Baseline
  Grid uses the spacing, and the baselines of paragraph text then sit on
  these very lines (measured from the page top and the start offset;
  see `text-wrap.md`).

## Pixel grid

- One cell per document pixel (the document resolution), aligned with
  the page's bottom-left corner, drawn over objects in the Pixels view (or
  with pixel rulers) from 800% zoom when "Show grid at 800% or higher
  zoom" (View > Grid > Pixel Grid) is on, which it is by default.
- Colour (light grey) and opacity (100%) are document settings.
- In the Pixels view, 100% zoom is one screen pixel per document pixel,
  as the zoom box shows it; otherwise 100% is real size at 96 dpi.
- In the Pixels view the drawing is rendered at the document resolution
  and blown up without smoothing once a document pixel covers a screen
  pixel or more, so zooming in shows each pixel as a square block of one
  colour (anti-aliased edges as grey or tinted blocks), lined up with the
  pixel grid. Zoomed out further, the drawing is rendered at the screen's
  resolution as in the other views. The rendered area is capped at 8192
  pixels a side; past that the screen-resolution render is used.

## Guidelines

- Guidelines run across the window, dashed by default, in their own
  colour or the document's default guideline colour (blue). Selected
  guidelines are red.
- Each guideline has a colour, a style (solid, dashed, dotted, dash dot)
  and a lock, saved with the drawing in `.tdraw` files (every page's
  guidelines). `.cdr` files keep them too (#1161): the guidelines every
  page has go once on the master page's guides layer, as the other
  program's files keep theirs, and each page's others on its own guides
  layer (before version 14 on its entry for the master's guides layer);
  opening the file makes the master page's guidelines the drawing's
  master guidelines (below). The colour, style and lock of a guideline
  are not written there (they come back in the default colour, dashed
  and unlocked).
- Master guidelines (#1928): the drawing has guidelines of its own that
  every page shows, beside each page's own. The Objects docker lists
  them as "Guides (all pages)" under the Master Page and each page's own
  as "Guides" under the page. A click on either row chooses the
  guidelines edited (the row is highlighted): new guidelines, from the
  rulers, the Guidelines panel or presets, go there; only those are
  picked, moved, locked and deleted, the others are drawn as they are
  and still snapped to. When TraceDraw starts the master guidelines
  are the ones chosen, so guidelines
  dragged from the rulers are on every page; a click on a page's own
  "Guides" row makes new ones that page's only (#1775). The padlock of
  a row locks or unlocks all of its guidelines; its eye shows or hides
  that row's guidelines only, the others staying (hidden ones are not
  picked or snapped to; with guidelines off, opening an eye turns them
  on), and the drawing keeps it (`master_guides_hidden`,
  `page_guides_hidden` in `.tdraw`; `Command::SetGuidesShown`; #1775,
  `guides::tests::guidelines_are_shared_at_first_and_each_set_has_its_own_eye`).
  Each change is one undo step (`Command::SetMasterGuides`). In `.tdraw` files they are
  `master_guides`; in `.cdr` files they go on the master page's guides
  layer with the guidelines every page has (on each page's own layer
  when the pages differ in size).
  Test: `guides::tests::master_guidelines_are_set_once_for_every_page`.
- Pick tool: a click selects a guideline (Shift adds or removes); a press
  and drag moves it, snapping to the grid, the page and objects; dropping
  it outside the drawing window deletes it. The move is one undo step.
  With several guidelines selected, a drag on one of them carries the
  others that are not locked by as much (the pressed one's snapped move;
  a horizontal one only up and down, a vertical one only sideways), one
  step "Move Guidelines"; a right click during the drag leaves copies
  where it ends and the guidelines where they were ("Copy Guidelines",
  the copies selected); dropped outside the window they all go (#376).
- A guideline across an unselected object (a picture, a shape, a group)
  takes the press and the click: the pointer shows the arrows across it,
  a drag moves the guideline and a click selects it, not the object
  (pictures often fill the page behind the guidelines). Over a selected
  object the press and the click stay the selection's
  (#2640, `pick_drag_tests::a_guideline_over_a_picture_is_dragged_and_the_picture_stays`).
  The click went to the object, so the guideline could be dragged there
  but not selected (#3424,
  `guides::tests::a_click_on_a_guideline_over_an_object_selects_the_guideline`).
- Edit > Duplicate (Ctrl+D) with guidelines and no objects selected
  copies them, moved by the duplicate offset (unlocked), the copies
  selected; the Guidelines docker's Duplicate does the same, and its
  Clear deletes every guideline of the type shown, one undo step
  (`selected_guidelines_move_copy_duplicate_and_clear_together`). The
  duplicate offset is Page > Document Setup > General > Duplicate
  offset.
- Edit > Copy (Ctrl+C) and Cut (Ctrl+X) with guidelines and no objects
  selected put them on the clipboard (status "n guideline(s) copied"; Cut
  then deletes the unlocked ones); Edit > Paste (Ctrl+V) adds copies at
  the same places on the current page, unlocked and selected, one step
  "Paste Guidelines".
- The Transformations docker with guidelines and no objects selected
  works on them: its box is round the points that place them (a
  vertical one at the page's middle height, a horizontal one at its
  middle width, an angled one's point); Position moves them, Rotate
  turns them (a horizontal one turned 90 degrees becomes vertical),
  Scale, Size and Skew move them as the box changes; with copies, that
  many copies, each the one before transformed again, the last ones
  selected; locked ones stay unless copied. One undo step (#376,
  `guidelines_copy_paste_in_place_and_take_the_transformations_docker`).
- A click on the only selected guideline shows its rotation handles: a
  pivot where it was clicked and two curved arrows 70 px along it.
  Dragging an arrow turns the guideline about the pivot in whole degrees,
  or with Shift held to the pointer's own angle (#5847,
  `pick_drag_tests::shift_turns_a_guideline_to_any_angle_while_rotating`);
  0 and 180 make it horizontal, 90 and 270 vertical. The pivot (the
  pointer shows the move arrows over it) can be dragged anywhere: it
  snaps as a drawing tool's point does (to objects' nodes and other
  snap points when snapping to objects is on, the page, the grid and
  guidelines, the guideline itself included), the guideline staying
  where it is; a guideline turned about a pivot off it keeps its
  distance from the pivot. A click on the pivot keeps the handles
  (#1850, `guides::tests::a_guides_rotation_centre_drags_and_snaps_to_a_node`).
- The pivot stays with its guideline: deselected and selected again,
  alone with one click, the Transformations docker's Rotate page
  (Relative center on) still turns it about that pivot, and a second
  click brings the handles back with the pivot where it was, not where
  the guideline was clicked. A guideline never given a pivot turns
  about the docker's box. Moving the guideline by other means forgets
  it (#2335, `guides::tests::a_guideline_keeps_its_moved_centre_once_deselected`).
- Locked guidelines can be selected but not moved, rotated, nudged,
  deleted or edited: a click or double click on a locked guideline never
  shows its rotation handles, and locking one that shows them hides them;
  the Guidelines docker's Clear, colour and style leave locked ones as
  they are (the status bar says the guideline is locked when nothing
  else changed). The padlock of the Guides row in the Objects panel
  locks or unlocks every guideline of the page the same way (#1385).
- The pointer over a guideline (where no object is) shows the arrows
  across it: up and down for a horizontal one, sideways for a vertical
  one, the move arrows for a slanted one, the plain arrow for a locked
  one; a turning arrow over its rotation handles. While a guideline is
  dragged out of a ruler or moved it keeps those arrows; dragging the
  ruler origin shows the cross hair.
- Delete removes the selected guidelines that are not locked.
- With guidelines selected and no object, the arrow keys move the ones
  that are not locked by the nudge distance (Shift: super nudge, Ctrl:
  micro nudge), one undo step "Nudge Guidelines" per press; a horizontal
  guideline only follows up and down, a vertical one only sideways, and a
  press that moves none of them adds no step (#781,
  `pick_drag_tests::arrow_keys_nudge_the_selected_guidelines`).
- With the Pick tool, guidelines selected and no object, the align keys
  put the ones that are not locked on the middle of the page, as they do
  for objects (with another tool they stay its shortcuts):
  <kbd>C</kbd> moves vertical and slanted guidelines to the page's
  vertical middle line, <kbd>E</kbd> moves horizontal and slanted ones to
  its horizontal middle line, <kbd>P</kbd> centres each on the page. One
  undo step "Centre Guidelines" per press; a press that moves none adds no
  step (#5594,
  `pick_drag_tests::align_keys_centre_the_selected_guidelines_on_the_page`).
- Right-click on a guideline: Undo, Delete, Lock or Unlock, Properties
  (opens the Guidelines panel with the guideline's values). A double
  click on a guideline (where no object is) does the same: the panel
  opens with that guideline selected alone and its values in the
  fields (`App::open_guide_properties`). The second click of the
  double click was taken as a click on the guideline and went no
  further, so the guideline was only selected (#3008,
  `pick_drag_tests::a_double_click_on_a_guideline_opens_the_guidelines_panel`).
- Property bar: with guidelines selected and no object, the bar shows
  the one selected guideline's type and its x, y and angle (counted
  from the ruler origin, as the panel shows them); a value typed there
  moves it at once (`propbar::guide_bar`, `App::set_selected_guide_line`).
  With several selected it says how many. A locked guideline shows
  "locked" and does not move.
- Edit > Select All > Guidelines selects every guideline of the page;
  so does Ctrl+A while a guideline is selected (it selects the objects
  otherwise, #1753,
  `pick_drag_tests::ctrl_a_with_a_guideline_selected_selects_all_guidelines`).

### Convert to Guidelines

Object > Convert > Convert to Guidelines, also in the objects' right-click menu
under Convert Outline to Object (#3954): each selected unlocked object
becomes guidelines and is removed, one undo step ("Convert to
Guidelines"). Each straight side gives one guideline through it
(horizontal, vertical or angled; sides on one line give one); an object
with no straight side (a circle, an ellipse, a free curve) gives the
four edges of its box. A guideline already on the page is not added
again. With the master page's guidelines chosen they go there
(`App::convert_to_guides`, `guides::guide_lines_of_path`).

### Guidelines panel

Show and Snap toggles, Guideline type (horizontal, vertical, angled), the
x, y and angle fields (counted from the ruler origin), Add and Modify, the
list of the page's guidelines of that type (Ctrl+click selects several),
Delete, Lock or Unlock, and the colour and style of the selected
guidelines (the default colour when none is selected). The fields hold
the values of the one selected guideline and follow the selection
(`App::sync_guide_form`); a value typed in x, y or angle moves that
guideline as soon as it is entered (Enter or leaving the field), with no
need for Modify, which stays for a change of type and for Add's values
(`guides::tests::typed_values_move_the_selected_guideline_and_the_panel_follows_it`).

From the keyboard (#2883): after a double click on a guideline (or its
Properties) the position field (y for a horizontal guideline, x for the
others) has the focus with its value selected, so a number typed and
Enter move it; Tab goes on to the next field. Enter in a field with no
guideline selected adds one there. Alt+A is Add and Alt+M Modify while
the panel shows. In the list Shift+click selects the guidelines listed
from the one selected last to the one clicked (with Ctrl, added to the
others), and the selected guidelines are the ones highlighted on the
drawing, whose colour and style the panel sets all at once
(`pick_drag_tests::the_guidelines_panel_works_from_the_keyboard`,
`ui::layout_options::tests::shift_click_selects_the_guidelines_listed_between`).

### Document Setup > Guidelines

Show guidelines, Snap to guidelines, the default guideline colour, the
default preset guideline colour, and presets added in the preset colour:

- Presets: one inch margins, bleed area, page borders, printable area,
  three column newsletter (one inch margins and three columns 1/4 inch
  apart), basic grid (one inch squares), upper left grid (4 x 4 over the
  upper left quarter).
- User defined: margins (top, bottom, left, right), columns (number,
  distance between, set between the margins when those are on), grid
  (rows, columns, space between rows and space between columns, 0 by
  default, a guideline on each side of a space; Inside the margins lays
  it between the margin guidelines when Margins is on: a modular grid,
  `guides::tests::a_modular_grid_has_gutters_between_its_fields`), and bleed (off; top, bottom, left, right, 3 mm each):
  lines that far outside the page edges (#3916). Margins and bleed each
  have Mirror: no mirror, top to bottom (the bottom takes the top's
  value), left to right (the right takes the left's), or all four sides
  (all take the top's); the fields that follow are greyed
  (`ui::layout_options::tests::user_defined_bleed_guides_stand_outside_the_page_and_mirror`).

A preset line already present is not added twice.

## Save as Default

Tools > Save as Defaults (and the button in Options) keeps the
active drawing's grid, ruler and guideline settings, and its default
properties for new objects (see `object-styles.md`), for new drawings.

## Checks

- `ui::rulers::tests::numbered_marks_keep_their_distance`
- `ui::rulers::tests::ticks_follow_the_tick_divisions_and_thin_out`
- `ui::rulers::tests::labels_have_no_sign_and_just_enough_decimals`
- `guides::tests::dragging_a_guide_is_one_undo_step_and_leaves_other_guides_alone`
- `guides::tests::dropping_a_guide_outside_the_window_deletes_it`
- `guides::tests::locked_guides_select_but_do_not_move_or_delete`
- `guides::tests::locked_guide_shows_no_rotation_handles`
- `guides::tests::clear_colour_and_style_leave_locked_guides_alone`
- `pick_drag_tests::locked_guidelines_cannot_be_rotated_moved_nudged_or_deleted`
- `pick_drag_tests::arrow_keys_nudge_the_selected_guidelines`
- `guides::tests::second_click_rotates_a_guide_about_the_clicked_point`
- `ui::layout_options::tests::*` (form origin, presets)
- `canvas::tests::grid_lines_thin_out_and_follow_the_origin`
- `tracedraw_core` document tests: old guidelines load, appearance round
  trips, defaults for documents without grid settings.
- `drawing_scale::tests::presets_have_the_ratio_their_label_says`
- `drawing_scale::tests::the_settings_find_their_preset_and_label`
- `drawing_scale::tests::world_distances_go_through_the_scale`
